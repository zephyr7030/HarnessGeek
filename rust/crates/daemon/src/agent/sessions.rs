//! Session lifecycle, metadata, snapshots, storage usage, and screenshot expiry.

use crate::agent::images::{is_abandoned_upload, is_upload, is_upload_name};
use crate::agent::message::SESSION_BLOBS_CHANGED;
use crate::agent::records::{self, TranscriptRecord, UserSource};
use crate::agent::runner::{self, SessionState};
use crate::agent::state::{Agent, DEFAULT_AGENT, Live, lock};
use crate::agent::store::{SessionMeta, TitleOrigin, is_screenshot_blob};
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::id::UuidV4;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

/// Sessions kept open while idle; see `open`.
const LIVE_CACHE: usize = 8;
/// One page of a session snapshot.
const SNAPSHOT_PAGE: usize = 200;
/// A snapshot page's records in bytes, well inside the 4 MiB link frame.
const SNAPSHOT_PAGE_BYTES: usize = 1024 * 1024;
/// Tool output longer than this reaches the App as a preview; `session.record` reads it whole.
const APP_OUTPUT_PREVIEW: usize = 4096;

impl Agent {
    /// Every session. One that is not open is read without being kept; one that cannot be
    /// read is listed with its reason instead of failing the list.
    pub(crate) fn list(&self) -> Result<Value, ToolError> {
        let mut sessions = Vec::new();
        for (id, meta) in self.sessions.list()? {
            let open = lock(&self.live).get(id.as_str()).cloned();
            // An open session is read from memory; one that is not, from the cached summary.
            let (active, summary) = match open {
                Some(live) => {
                    let active = self.active_run(&live);
                    let summary = ListSummary::of(lock(&live.transcript).records());
                    (active, Ok(summary))
                }
                None => (None, self.sessions.derived(&id, ListSummary::of)),
            };
            let (state, updated_ms, source, error) = match summary {
                Ok(summary) => {
                    (list_state_name(active, &summary, meta.read_seq), summary.updated_ms, summary.source, None)
                }
                Err(error) => ("idle", None, None, Some(error.reason)),
            };
            let mut session = json!({
                "id": id,
                "title": meta.title,
                "agent": meta.agent,
                "model": meta.model,
                "read_seq": meta.read_seq,
                "created_ms": meta.created_ms,
                "updated_ms": updated_ms.unwrap_or(meta.created_ms),
                "state": state,
                "source": source,
            });
            if let Some(error) = error {
                session["error"] = json!(error);
            }
            sessions.push(session);
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session["updated_ms"].as_i64()));
        Ok(json!({"sessions": sessions}))
    }

    pub fn create(
        &self,
        agent: Option<String>,
        model: Option<String>,
        title: Option<String>,
    ) -> Result<UuidV4, ToolError> {
        let meta = SessionMeta {
            title_origin: if title.as_ref().is_some_and(|title| !title.is_empty()) {
                TitleOrigin::Manual
            } else {
                TitleOrigin::Default
            },
            title: title.unwrap_or_default(),
            agent: agent.unwrap_or_else(|| DEFAULT_AGENT.to_owned()),
            model,
            thinking: None,
            read_seq: Some(0),
            created_ms: runner::now_ms(),
        };
        let id = self.sessions.create(&meta)?;
        self.sessions_changed();
        Ok(id)
    }

    pub(crate) fn mark_read(&self, id: &UuidV4, seq: u64) -> Result<Value, ToolError> {
        let mut effective_seq = self.sessions.meta(id)?.read_seq.unwrap_or(0);
        let mut changed = false;
        self.sessions.change_meta(id, |meta| {
            let next = meta.read_seq.map_or(seq, |prev| prev.max(seq));
            if meta.read_seq == Some(next) {
                effective_seq = next;
                return false;
            }
            meta.read_seq = Some(next);
            effective_seq = next;
            changed = true;
            true
        })?;
        if changed {
            self.sessions_changed();
        }
        Ok(json!({"saved": true, "read_seq": effective_seq}))
    }

    pub(crate) fn configure(
        &self,
        id: &UuidV4,
        agent: Option<&str>,
        model: Option<Option<&str>>,
    ) -> Result<Value, ToolError> {
        let live = self.open(id)?;
        let run = lock(&live.run);
        if run.is_none()
            && matches!(runner::session_state(lock(&live.transcript).records()), SessionState::Waiting { .. })
        {
            return Err(ToolError::new(ErrorCode::RevisionConflict, "answer or stop the question before switching"));
        }
        self.update_meta(id, |meta| {
            if let Some(agent) = agent {
                meta.agent = agent.to_owned();
            }
            if let Some(model) = model {
                meta.model = model.map(str::to_owned);
            }
        })
    }

    fn update_meta(&self, id: &UuidV4, change: impl FnOnce(&mut SessionMeta)) -> Result<Value, ToolError> {
        self.sessions.change_meta(id, |meta| {
            change(meta);
            true
        })?;
        self.sessions_changed();
        Ok(json!({"saved": true}))
    }

    pub(crate) fn rename(&self, id: &UuidV4, title: String) -> Result<Value, ToolError> {
        self.update_meta(id, |meta| {
            meta.title = title;
            meta.title_origin = TitleOrigin::Manual;
        })
    }

    pub(crate) fn delete(&self, id: &UuidV4) -> Result<Value, ToolError> {
        let mut live = lock(&self.live);
        {
            let run = live.get(id.as_str()).map(|session| lock(&session.run));
            if run.as_ref().is_some_and(|run| run.is_some()) {
                return Err(ToolError::new(ErrorCode::RevisionConflict, "stop the run before deleting the session"));
            }
            self.sessions.delete(id)?;
        }
        live.remove(id.as_str());
        drop(live);
        self.sessions_changed();
        Ok(json!({"deleted": true}))
    }

    /// What HarnessGeek keeps on the phone, by kind (ui.md §4 运行): screenshots and attachments
    /// in the sessions, the conversations themselves, and the Runtime's own cache, which expires
    /// by itself within a day and is shown only.
    pub(crate) fn storage_usage(&self) -> Result<Value, ToolError> {
        let mut screenshots = Usage::default();
        let mut attachments = Usage::default();
        let mut conversations = Usage::default();
        for (id, _) in self.sessions.list()? {
            let blobs = self.sessions.blobs(&id);
            for (name, size) in files_in(&blobs) {
                if is_upload(&name) {
                    attachments.add(size);
                } else if is_screenshot_blob(&name) {
                    screenshots.add(size);
                }
            }
            let directory = blobs.parent().map(Path::to_path_buf).unwrap_or_default();
            conversations.files += 1;
            conversations.bytes += files_in(&directory).map(|(_, size)| size).sum::<u64>();
        }
        let cache = tree_usage(&self.base.join("tmp"));
        Ok(json!({
            "screenshots": screenshots,
            "attachments": attachments,
            "conversations": conversations,
            "runtime_cache": cache,
        }))
    }

    /// Holds the run slot through blob deletion. With no live entry, holding the map
    /// prevents a new run from opening the session.
    fn with_idle_session(&self, id: &UuidV4, action: impl FnOnce()) -> bool {
        let sessions = lock(&self.live);
        let run = sessions.get(id.as_str()).map(|session| lock(&session.run));
        if run.as_ref().is_some_and(|run| run.is_some()) {
            return false;
        }
        action();
        true
    }

    /// Runs on daemon startup and during maintenance. A queued or running turn may still
    /// be using its screenshots, so the next sweep handles that session once it is idle.
    pub fn expire_screenshots(&self) -> Result<(), ToolError> {
        let Some(cutoff) = SystemTime::now().checked_sub(self.screenshot_retention()?) else {
            return Ok(());
        };
        let mut removed = false;
        for (id, _) in self.sessions.list()? {
            self.with_idle_session(&id, || {
                if let Err(error) = self.sessions.expire_screenshots(&id, cutoff, &mut removed) {
                    eprintln!("harnessgeekd: cannot expire screenshots for {id}: {error}");
                }
            });
        }
        if removed {
            self.emit_global(SESSION_BLOBS_CHANGED, json!({}));
        }
        Ok(())
    }

    pub fn next_screenshot_expiry(&self) -> Result<Option<SystemTime>, ToolError> {
        self.sessions.next_screenshot_expiry(self.screenshot_retention()?)
    }

    fn screenshot_retention(&self) -> Result<Duration, ToolError> {
        let days = u64::from(self.config.settings()?.screenshot_retention_days);
        Ok(Duration::from_secs(days * 86_400))
    }

    /// Clears one kind from every session that is not running; a running session keeps its files.
    pub(crate) fn storage_clear(&self, kind: &str) -> Result<Value, ToolError> {
        if !matches!(kind, "screenshots" | "attachments" | "conversations") {
            return Err(ToolError::invalid("unknown storage kind"));
        }
        let mut removed = Usage::default();
        let mut skipped = 0;
        for (id, _) in self.sessions.list()? {
            if kind == "conversations" {
                let directory = self.sessions.blobs(&id);
                let size = directory.parent().map_or(Usage::default(), tree_usage).bytes;
                match self.delete(&id) {
                    Ok(_) => removed.add(size),
                    Err(error) if error.code == ErrorCode::RevisionConflict => skipped += 1,
                    Err(error) => return Err(error),
                }
                continue;
            }
            if !self.with_idle_session(&id, || {
                let blobs = self.sessions.blobs(&id);
                for (name, size) in files_in(&blobs) {
                    // An upload still under way is left to finish.
                    let matches = if kind == "attachments" {
                        is_upload_name(&name) || is_abandoned_upload(&blobs, &name)
                    } else {
                        is_screenshot_blob(&name)
                    };
                    if matches && std::fs::remove_file(blobs.join(&name)).is_ok() {
                        removed.add(size);
                    }
                }
            }) {
                skipped += 1;
            }
        }
        if kind != "conversations" && removed.files > 0 {
            self.emit_global(SESSION_BLOBS_CHANGED, json!({}));
        }
        Ok(json!({"removed": removed, "skipped_running": skipped}))
    }

    pub(crate) fn snapshot(&self, id: &UuidV4, before_seq: Option<u64>) -> Result<Value, ToolError> {
        let meta = self.sessions.meta(id)?;
        let live = self.open(id)?;
        let state = self.state_name(&live);
        let transcript = lock(&live.transcript);
        // Pages hold the records that still count, so a page read later never brings back what
        // a rewind voided; rewinds arriving as events are applied by the App.
        let records = crate::agent::store::effective(transcript.records());
        let end = before_seq.map_or(records.len(), |before| records.partition_point(|record| record.seq < before));
        // A page is bounded in bytes as well as records, so it always fits a link frame; a
        // record too large on its own comes cut, and session.record reads it whole.
        let mut page = Vec::new();
        let mut room = SNAPSHOT_PAGE_BYTES;
        let mut start = end;
        while start > 0 && page.len() < SNAPSHOT_PAGE {
            let mut view = app_view(records[start - 1]);
            let mut size = view.to_string().len() + 1;
            if size > room {
                if !page.is_empty() {
                    break;
                }
                view = shrink_record(view, room);
                size = view.to_string().len() + 1;
            }
            room = room.saturating_sub(size);
            page.push(view);
            start -= 1;
        }
        page.reverse();
        Ok(json!({
            "meta": meta,
            "seq": transcript.next_seq() - 1,
            "state": state,
            "records": page,
            "more": start > 0,
        }))
    }

    pub(crate) fn record_for_app(&self, id: &UuidV4, seq: u64) -> Result<Value, ToolError> {
        let live = self.open(id)?;
        let transcript = lock(&live.transcript);
        transcript
            .records()
            .iter()
            .find(|record| record.seq == seq)
            .map(|record| json!(record))
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "no record has that seq"))
    }

    /// `session.read`: the latest summary and up to the last 50 records before `before_seq`,
    /// the whole answer within 64 KB (architecture.md §4.7). The newest record always comes
    /// back, cut to fit when it alone is larger, so reading by seq reaches every record. With
    /// `seq`, only that record, within the same bound (a folded output names it).
    pub(crate) fn read_for_model(
        &self,
        id: &UuidV4,
        before_seq: Option<u64>,
        seq: Option<u64>,
    ) -> Result<Value, ToolError> {
        const RECORDS: usize = 50;
        const LIMIT_BYTES: usize = 65_536;
        /// A summary is cut to this much, leaving the rest for records.
        const SUMMARY_BYTES: usize = 16_384;
        let meta = self.sessions.meta(id)?;
        let live = self.open(id)?;
        let transcript = lock(&live.transcript);
        if let Some(seq) = seq {
            let record = transcript
                .records()
                .iter()
                .find(|record| record.seq == seq)
                .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "no record has that seq"))?;
            return Ok(json!({"record": shrink_record(json!(record), LIMIT_BYTES)}));
        }
        let records = crate::agent::store::effective(transcript.records());
        let summary = records.iter().rev().find_map(|record| match &record.body {
            records::RecordBody::Summary { text, .. } => Some(cut_json_text(text, SUMMARY_BYTES)),
            _ => None,
        });
        let mut answer = json!({
            "title": meta.title,
            "agent": meta.agent,
            "summary": summary,
            "records": [],
        });
        // Each record adds its JSON and a separating comma.
        let mut room = LIMIT_BYTES.saturating_sub(answer.to_string().len());
        let before = before_seq.unwrap_or(u64::MAX);
        let mut chosen = Vec::new();
        for record in records.iter().filter(|record| record.seq < before).rev().take(RECORDS) {
            let mut value = json!(record);
            let mut size = value.to_string().len() + 1;
            if size > room {
                if !chosen.is_empty() {
                    break;
                }
                value = shrink_record(value, room);
                size = value.to_string().len() + 1;
            }
            room = room.saturating_sub(size);
            chosen.push(value);
        }
        chosen.reverse();
        answer["records"] = json!(chosen);
        Ok(answer)
    }

    /// The session's live state, loading and recovering its transcript on first use. Beyond
    /// [LIVE_CACHE] open sessions, the ones nothing uses are closed again: no run, and no other
    /// holder, which keeps one writer per transcript.
    pub(crate) fn open(&self, id: &UuidV4) -> Result<Arc<Live>, ToolError> {
        let mut live = lock(&self.live);
        if let Some(session) = live.get(id.as_str()) {
            return Ok(Arc::clone(session));
        }
        if live.len() >= LIVE_CACHE {
            live.retain(|_, session| Arc::strong_count(session) > 1 || lock(&session.run).is_some());
        }
        let mut transcript = self.sessions.open_transcript(id)?;
        runner::recover(&mut transcript)?;
        let session =
            Arc::new(Live { transcript: Mutex::new(transcript), run: Mutex::new(None), running: Mutex::new(false) });
        live.insert(id.as_str().to_owned(), Arc::clone(&session));
        Ok(session)
    }

    fn active_run(&self, live: &Live) -> Option<bool> {
        let run = lock(&live.run);
        run.as_ref().map(|_| *lock(&live.running))
    }

    /// Whether the session has a run queued or running; a session that is not open has none.
    pub(crate) fn is_active(&self, id: &UuidV4) -> bool {
        let live = lock(&self.live).get(id.as_str()).cloned();
        live.is_some_and(|live| self.active_run(&live).is_some())
    }

    /// Takes the run lock before the transcript's, the order every path that starts or ends a
    /// run uses; callers must not hold the transcript.
    pub(crate) fn state_name(&self, live: &Live) -> &'static str {
        if let Some(running) = self.active_run(live) {
            return if running { "running" } else { "queued" };
        }
        match runner::session_state(lock(&live.transcript).records()) {
            SessionState::Waiting { .. } => "waiting",
            SessionState::Idle | SessionState::Interrupted { .. } => "idle",
        }
    }
}

/// What the session list shows of a session, derived from its records alone; for a session that
/// is not open it is cached beside the transcript (`SessionStore::derived`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ListSummary {
    updated_ms: Option<i64>,
    source: Option<UserSource>,
    waiting: bool,
    last_end: Option<(u64, records::TurnEndStatus)>,
}

impl ListSummary {
    pub(crate) fn of(records: &[TranscriptRecord]) -> Self {
        Self {
            updated_ms: records.last().map(|record| record.at_ms),
            source: session_source(records),
            waiting: matches!(runner::session_state(records), SessionState::Waiting { .. }),
            last_end: crate::agent::store::effective(records).into_iter().rev().find_map(|record| match &record.body {
                records::RecordBody::TurnEnd { status, .. } => Some((record.seq, *status)),
                _ => None,
            }),
        }
    }
}

/// Status shown for a session in `sessions.list` (architecture.md §6, ui.md §3).
/// Legacy `meta.json` files without `read_seq` treat everything recorded so far as read.
pub(crate) fn list_state_name(active: Option<bool>, summary: &ListSummary, read_seq: Option<u64>) -> &'static str {
    if let Some(running) = active {
        return if running { "running" } else { "queued" };
    }
    if summary.waiting {
        return "waiting";
    }
    let Some(read_seq) = read_seq else {
        return "idle";
    };
    match summary.last_end {
        Some((seq, records::TurnEndStatus::Failed)) if seq > read_seq => "failed",
        Some((seq, records::TurnEndStatus::Completed)) if seq > read_seq => "completed",
        _ => "idle",
    }
}

/// A record as snapshots and events carry it: a diff keeps only its line counts and a long
/// tool output becomes a preview; the App reads the whole record by seq when it opens one
/// (architecture.md §4.6, §6).
pub(crate) fn app_view(record: &TranscriptRecord) -> Value {
    let mut view = json!(record);
    let body = &mut view["body"];
    if body["kind"] == "diff"
        && let Some(change) = body["change"].as_object_mut()
    {
        change.remove("diff");
    }
    if body["kind"] == "tool_result" {
        let output = body["output"].to_string();
        if output.len() > APP_OUTPUT_PREVIEW {
            let end = output
                .char_indices()
                .map(|(index, _)| index)
                .take_while(|index| *index <= APP_OUTPUT_PREVIEW)
                .last()
                .unwrap_or(0);
            body["output"] = json!(&output[..end]);
            body["output_truncated"] = json!(true);
        }
    }
    view
}

/// `text` cut to at most `limit` bytes at a character boundary, marked when cut.
fn cut_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[cut at {end} of {} bytes]", &text[..end], text.len())
}

/// `text` cut to take at most `limit` bytes once written as a JSON string: a quote, a newline or
/// a control character takes more there than its own bytes, so a raw cut alone can overrun.
fn cut_json_text(text: &str, limit: usize) -> String {
    let written = |text: &str| serde_json::to_string(text).map_or(usize::MAX, |json| json.len());
    let mut keep = limit;
    let mut cut = cut_text(text, keep);
    while written(&cut) > limit && keep > 0 {
        keep = keep.saturating_sub((written(&cut) - limit).max(1));
        cut = cut_text(text, keep);
    }
    cut
}

/// A record cut to about `room` bytes of JSON: its longest text (a tool output, a message) is
/// shortened and the record marked `cut`.
fn shrink_record(mut record: Value, room: usize) -> Value {
    if record.to_string().len() <= room {
        return record;
    }
    if let Some(diff) = record.pointer("/body/change/diff").and_then(Value::as_str).map(str::to_owned) {
        let over = record.to_string().len().saturating_sub(room);
        let budget = serde_json::to_string(&diff).map_or(0, |s| s.len()).saturating_sub(over + 64);
        record["body"]["change"]["diff"] = json!(cut_json_text(&diff, budget));
        record["cut"] = json!(true);
        if record.to_string().len() <= room {
            return record;
        }
    }
    for key in ["output", "text", "arguments"] {
        let Some(field) = record["body"].get(key) else {
            continue;
        };
        let text = match field {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let over = record.to_string().len().saturating_sub(room);
        let current_len = serde_json::to_string(field).map_or(text.len(), |s| s.len());
        let budget = current_len.saturating_sub(over + 64);
        record["body"][key] = json!(cut_json_text(&text, budget));
        record["cut"] = json!(true);
        if record.to_string().len() <= room {
            return record;
        }
    }
    if let Some(blocks) = record["body"].get_mut("thinking").and_then(Value::as_array_mut) {
        let mut changed = false;
        for block in blocks.iter_mut() {
            if let Some(text) = block.get("text").and_then(Value::as_str).map(str::to_owned)
                && text.len() > 256
            {
                block["text"] = json!(cut_json_text(&text, 256));
                changed = true;
            }
        }
        if changed {
            record["cut"] = json!(true);
        }
    }
    record
}

/// Effective list source of a session: an automation (or session-created) conversation becomes a
/// normal user conversation once the user sends a message, interjection, or answer (ui.md §3).
fn session_source(records: &[TranscriptRecord]) -> Option<UserSource> {
    let effective = crate::agent::store::effective(records);
    if effective.iter().any(|record| {
        matches!(
            &record.body,
            records::RecordBody::User { source: UserSource::User | UserSource::Interjection | UserSource::Answer, .. }
        )
    }) {
        return Some(UserSource::User);
    }
    effective.iter().find_map(|record| match &record.body {
        records::RecordBody::User { source, .. } => Some(*source),
        _ => None,
    })
}

/// The first line of a message, cut to [TITLE_CHARS] characters.
pub(crate) fn default_title(text: &str) -> String {
    const TITLE_CHARS: usize = 40;
    let line = text.trim().lines().next().unwrap_or_default().trim();
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    title
}

/// Bytes and file count of one kind of stored file.
#[derive(Default, serde::Serialize)]
struct Usage {
    bytes: u64,
    files: u64,
}

impl Usage {
    fn add(&mut self, size: u64) {
        self.bytes += size;
        self.files += 1;
    }
}

/// The regular files directly in `directory`, with their sizes; none when it is missing.
fn files_in(directory: &Path) -> impl Iterator<Item = (String, u64)> {
    std::fs::read_dir(directory).into_iter().flatten().flatten().filter_map(|entry| {
        let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
        Some((entry.file_name().to_string_lossy().into_owned(), metadata.len()))
    })
}

/// Everything under `directory`, recursively.
fn tree_usage(directory: &Path) -> Usage {
    let mut usage = Usage::default();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() => pending.push(entry.path()),
                Ok(metadata) => usage.add(metadata.len()),
                Err(_) => {}
            }
        }
    }
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_record_is_cut_to_fit_not_dropped() {
        let record = json!({"seq": 7, "at_ms": 0, "body": {
            "kind": "tool_result", "call_id": "c", "outcome": "ok", "output": "é".repeat(50_000),
        }});
        let cut = shrink_record(record, 10_000);
        assert!(cut.to_string().len() <= 10_000);
        assert_eq!(cut["seq"], 7);
        assert_eq!(cut["cut"], true);
        assert!(cut["body"]["output"].as_str().unwrap().contains("[cut at"));
        assert_eq!(cut_text("short", 100), "short");
        // A record that fits is left whole (session.read with seq read one cut by 64 bytes).
        let small = json!({"seq": 1, "body": {"kind": "user", "text": "hello"}});
        assert_eq!(shrink_record(small.clone(), 10_000), small);
    }

    #[test]
    fn a_summary_is_cut_to_its_written_size() {
        // A control character takes six bytes once escaped, a quote or a newline two.
        let summary = "\u{1}\"\n".repeat(20_000);
        let cut = cut_json_text(&summary, 16_384);
        assert!(serde_json::to_string(&cut).unwrap().len() <= 16_384);
        assert!(cut.contains("[cut at"));
        assert_eq!(cut_json_text("plain", 100), "plain");
    }

    #[test]
    fn list_state_derives_five_statuses_and_clears_when_marked_read() {
        let rec = |seq: u64, body: records::RecordBody| TranscriptRecord { seq, at_ms: 0, model: None, body };
        let end = |seq: u64, status: records::TurnEndStatus| {
            rec(seq, records::RecordBody::TurnEnd { status, error: None, cause: None })
        };
        let completed = vec![
            rec(1, runner::user_record("hi".into(), UserSource::Automation)),
            end(2, records::TurnEndStatus::Completed),
        ];
        // Active run / queued always wins over transcript state.
        assert_eq!(list_state_name(Some(true), &ListSummary::of(&completed), Some(2)), "running");
        assert_eq!(list_state_name(Some(false), &ListSummary::of(&completed), Some(2)), "queued");
        // Completed unread vs read.
        assert_eq!(list_state_name(None, &ListSummary::of(&completed), Some(0)), "completed");
        assert_eq!(list_state_name(None, &ListSummary::of(&completed), Some(2)), "idle");
        // Legacy meta (`read_seq == None`) treats everything as read.
        assert_eq!(list_state_name(None, &ListSummary::of(&completed), None), "idle");

        // Pure automation stays `automation`; user takeover (message/interjection) promotes it to `user`.
        assert_eq!(ListSummary::of(&completed).source, Some(UserSource::Automation));
        let mut taken_over = completed.clone();
        taken_over.push(rec(3, runner::user_record("follow up".into(), UserSource::User)));
        assert_eq!(ListSummary::of(&taken_over).source, Some(UserSource::User));
        let mut interjected = completed.clone();
        interjected.push(rec(3, runner::user_record("wait".into(), UserSource::Interjection)));
        assert_eq!(ListSummary::of(&interjected).source, Some(UserSource::User));
        // Rewinding the user takeover restores `automation`.
        taken_over.push(rec(4, records::RecordBody::Rewind { to_seq: 2 }));
        assert_eq!(ListSummary::of(&taken_over).source, Some(UserSource::Automation));

        // Waiting for answer.
        let waiting = vec![
            rec(1, runner::user_record("hi".into(), UserSource::User)),
            rec(
                2,
                records::RecordBody::Assistant {
                    thinking: vec![],
                    text: String::new(),
                    complete: true,
                    thinking_ms: None,
                    usage: None,
                },
            ),
            rec(
                3,
                records::RecordBody::ToolCall {
                    call_id: "q1".into(),
                    tool: "ask_user".into(),
                    arguments: json!({"action": "ask", "input": {"question": "Ok?"}}),
                },
            ),
        ];
        assert_eq!(list_state_name(None, &ListSummary::of(&waiting), Some(0)), "waiting");
        assert_eq!(list_state_name(None, &ListSummary::of(&waiting), None), "waiting");

        // Failed unread vs read.
        let failed =
            vec![rec(1, runner::user_record("hi".into(), UserSource::User)), end(2, records::TurnEndStatus::Failed)];
        assert_eq!(list_state_name(None, &ListSummary::of(&failed), Some(0)), "failed");
        assert_eq!(list_state_name(None, &ListSummary::of(&failed), Some(2)), "idle");

        // Stopped / interrupted are idle (no light).
        let stopped =
            vec![rec(1, runner::user_record("hi".into(), UserSource::User)), end(2, records::TurnEndStatus::Stopped)];
        assert_eq!(list_state_name(None, &ListSummary::of(&stopped), Some(0)), "idle");
    }
}
