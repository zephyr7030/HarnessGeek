//! Session storage (architecture.md §4.2, §5.2): `sessions/<id>/meta.json`, the append-only
//! `transcript.jsonl` and `blobs/`.

use crate::agent::records::{RecordBody, TranscriptRecord};
use crate::id::UuidV4;
use crate::error::ErrorCode;
use crate::error::ToolError;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, ErrorKind, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

#[cfg(any(unix, test))]
use std::{io::Read, time::{Duration, SystemTime}};

const META: &str = "meta.json";
const TRANSCRIPT: &str = "transcript.jsonl";
const DERIVED: &str = "summary.json";
const BLOBS: &str = "blobs";
#[cfg(any(unix, test))]
const IMAGE_CHUNK_BYTES: u64 = 512 * 1024;
#[cfg(any(unix, test))]
const SCREENSHOT_FORMATS: [(&str, &str); 3] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
];

#[cfg(any(unix, test))]
pub(crate) fn screenshot_extension(mime: &str) -> Option<&'static str> {
    SCREENSHOT_FORMATS
        .iter()
        .find_map(|&(format, extension)| (format == mime).then_some(extension))
}

#[cfg(any(unix, test))]
pub(crate) fn is_screenshot_blob(name: &str) -> bool {
    let Some((stem, extension)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 32
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && SCREENSHOT_FORMATS
            .iter()
            .any(|&(_, candidate)| extension == candidate)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleOrigin {
    #[default]
    Default,
    Manual,
    Generated,
}

impl TitleOrigin {
    fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

/// What a session keeps besides its transcript. Run state, last activity and source are
/// derived from the transcript, never stored here.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMeta {
    pub title: String,
    #[serde(default, skip_serializing_if = "TitleOrigin::is_default")]
    pub title_origin: TitleOrigin,
    pub agent: String,
    /// `provider/model` chosen for this session; absent: the agent's or the global default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Legacy session-level thinking switch (kept to deserialize old meta.json files; ignored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    /// Last transcript seq seen by the user while visible (`None` in legacy files = all read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_seq: Option<u64>,
    pub created_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct Derived<T> {
    transcript_len: u64,
    value: T,
}

pub struct SessionStore {
    base: PathBuf,
    sessions: PathBuf,
    meta_writes: Mutex<()>,
}

impl SessionStore {
    /// `base` is the data root from `domain`; `sessions/` is created under it on first use.
    pub fn new(base: &Path) -> Self {
        Self {
            base: base.to_path_buf(),
            sessions: base.join("sessions"),
            meta_writes: Mutex::default(),
        }
    }

    pub fn create(&self, meta: &SessionMeta) -> Result<UuidV4, ToolError> {
        let id = UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| ToolError::new(ErrorCode::InternalError, "session id is invalid"))?;
        let directory = self.directory(&id);
        create_directory(&self.base, &directory.join(BLOBS))?;
        write_json(&directory.join(META), meta)?;
        Ok(id)
    }

    pub fn meta(&self, id: &UuidV4) -> Result<SessionMeta, ToolError> {
        read_json(&self.directory(id).join(META))?
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "session does not exist"))
    }

    /// Serializes metadata writes so an asynchronous title cannot overwrite a rename.
    pub fn change_meta(
        &self,
        id: &UuidV4,
        change: impl FnOnce(&mut SessionMeta) -> bool,
    ) -> Result<bool, ToolError> {
        let _write = self
            .meta_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self.directory(id).join(META).is_file() {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                "session does not exist",
            ));
        }
        let mut meta = self.meta(id)?;
        if !change(&mut meta) {
            return Ok(false);
        }
        write_json(&self.directory(id).join(META), &meta)?;
        Ok(true)
    }

    pub fn set_generated_title(&self, id: &UuidV4, title: String) -> Result<bool, ToolError> {
        self.change_meta(id, |meta| {
            if meta.title_origin != TitleOrigin::Default {
                return false;
            }
            meta.title = title;
            meta.title_origin = TitleOrigin::Generated;
            true
        })
    }

    /// Every session whose metadata reads. A directory that is not a session is skipped.
    pub fn list(&self) -> Result<Vec<(UuidV4, SessionMeta)>, ToolError> {
        let entries = match fs::read_dir(&self.sessions) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error("cannot list sessions", &error)),
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| io_error("cannot list sessions", &error))?;
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| UuidV4::parse(name).ok())
            else {
                continue;
            };
            if let Ok(meta) = self.meta(&id) {
                sessions.push((id, meta));
            }
        }
        Ok(sessions)
    }

    pub fn delete(&self, id: &UuidV4) -> Result<(), ToolError> {
        let _write = self
            .meta_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        fs::remove_dir_all(self.directory(id))
            .map_err(|error| io_error("cannot delete session", &error))
    }

    pub fn open_transcript(&self, id: &UuidV4) -> Result<Transcript, ToolError> {
        let directory = self.directory(id);
        if !directory.join(META).is_file() {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                "session does not exist",
            ));
        }
        let transcript = Transcript::open(&directory.join(TRANSCRIPT))?;
        // Opening may cut a torn last line, the one way a transcript shrinks; it could then grow
        // back to a cached length with other records, so the cache goes (see `derived`).
        let _write = self
            .meta_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match fs::remove_file(directory.join(DERIVED)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(io_error("cannot drop the session summary", &error))
            }
            _ => Ok(transcript),
        }
    }

    /// A value derived from the records of a session that is not open, cached in `summary.json`
    /// with the transcript length it was read at. Records are only appended (a rewind is a record
    /// too) and opening drops the cache, so another length means the value is derived again
    /// (AGENTS §2.2).
    pub fn derived<T: Serialize + serde::de::DeserializeOwned>(
        &self,
        id: &UuidV4,
        derive: impl FnOnce(&[TranscriptRecord]) -> T,
    ) -> Result<T, ToolError> {
        let directory = self.directory(id);
        let transcript_len = || match fs::metadata(directory.join(TRANSCRIPT)) {
            Ok(metadata) => Ok(metadata.len()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
            Err(error) => Err(io_error("cannot read transcript", &error)),
        };
        // A cache that does not read is derived again and replaced, like a stale one.
        if let Ok(Some(cached)) = read_json::<Derived<T>>(&directory.join(DERIVED))
            && cached.transcript_len == transcript_len()?
        {
            return Ok(cached.value);
        }
        // Held from reading to writing, so neither an opening (which drops the cache) nor a
        // deletion can fall between them and leave a summary of other records or a stray file.
        let _write = self
            .meta_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let transcript_len = transcript_len()?;
        let value = derive(&self.read_records(id)?);
        if directory.join(META).is_file() {
            write_json(
                &directory.join(DERIVED),
                &Derived {
                    transcript_len,
                    value: &value,
                },
            )?;
        }
        Ok(value)
    }

    /// The session's records, read without opening it for writing; a torn last line is left
    /// out. For views of sessions that are not open.
    fn read_records(&self, id: &UuidV4) -> Result<Vec<TranscriptRecord>, ToolError> {
        let file = match File::open(self.directory(id).join(TRANSCRIPT)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error("cannot open transcript", &error)),
        };
        let mut records: Vec<TranscriptRecord> = Vec::new();
        let mut lines = BufReader::new(file).split(b'\n').peekable();
        while let Some(line) = lines.next() {
            let line = line.map_err(|error| io_error("cannot read transcript", &error))?;
            match serde_json::from_slice::<TranscriptRecord>(&line) {
                Ok(record) if record.seq > records.last().map_or(0, |last| last.seq) => {
                    records.push(record);
                }
                _ if lines.peek().is_none() => break,
                _ => {
                    return Err(ToolError::new(
                        ErrorCode::IoError,
                        "transcript has a corrupt record",
                    ));
                }
            }
        }
        Ok(records)
    }

    /// Only the blob is removed. The transcript still describes the observation.
    #[cfg(any(unix, test))]
    pub(crate) fn expire_screenshots(
        &self,
        id: &UuidV4,
        cutoff: SystemTime,
        removed: &mut bool,
    ) -> Result<(), ToolError> {
        self.visit_screenshots(id, |path, modified| {
            if modified <= cutoff {
                fs::remove_file(path)?;
                *removed = true;
            }
            Ok(())
        })
    }

    #[cfg(any(unix, test))]
    pub(crate) fn next_screenshot_expiry(
        &self,
        retention: Duration,
    ) -> Result<Option<SystemTime>, ToolError> {
        let mut earliest = None;
        for (id, _) in self.list()? {
            self.visit_screenshots(&id, |_, modified| {
                if let Some(due) = modified.checked_add(retention) {
                    earliest = earliest.into_iter().chain(Some(due)).min();
                }
                Ok(())
            })?;
        }
        Ok(earliest)
    }

    #[cfg(any(unix, test))]
    fn visit_screenshots(
        &self,
        id: &UuidV4,
        mut visit: impl FnMut(&Path, SystemTime) -> std::io::Result<()>,
    ) -> Result<(), ToolError> {
        let entries = match fs::read_dir(self.blobs(id)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error("cannot list screenshot blobs", &error)),
        };
        for entry in entries {
            let entry = entry.map_err(|error| io_error("cannot list screenshot blobs", &error))?;
            if !entry.file_name().to_str().is_some_and(is_screenshot_blob) {
                continue;
            }
            let checked = (|| {
                let metadata = entry.metadata()?;
                if metadata.is_file() {
                    visit(&entry.path(), metadata.modified()?)?;
                }
                Ok::<_, std::io::Error>(())
            })();
            if let Err(error) = checked
                && error.kind() != ErrorKind::NotFound
            {
                return Err(io_error("cannot process screenshot blob", &error));
            }
        }
        Ok(())
    }

    /// Reads a chunk of an image whose name was validated by the caller against the transcript.
    #[cfg(any(unix, test))]
    pub(crate) fn read_image(
        &self,
        id: &UuidV4,
        name: &str,
        offset: u64,
    ) -> Result<(u64, Vec<u8>), ToolError> {
        let path = self.blobs(id).join(name);
        let readable = |error: std::io::Error| {
            if error.kind() == ErrorKind::NotFound {
                ToolError::new(ErrorCode::NotFound, "the image has been cleared")
            } else {
                io_error("cannot read image blob", &error)
            }
        };
        if !fs::symlink_metadata(&path).map_err(readable)?.is_file() {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                "the image is not a regular file",
            ));
        }
        let mut file = File::open(&path).map_err(readable)?;
        let total_bytes = file.metadata().map_err(readable)?.len();
        if total_bytes == 0 {
            return Err(ToolError::new(ErrorCode::IoError, "the image is empty"));
        }
        if offset >= total_bytes {
            return Err(ToolError::invalid("offset is outside the image"));
        }
        file.seek(SeekFrom::Start(offset)).map_err(readable)?;
        let size = (total_bytes - offset).min(IMAGE_CHUNK_BYTES) as usize;
        let mut data = vec![0; size];
        file.read_exact(&mut data).map_err(readable)?;
        Ok((total_bytes, data))
    }

    pub fn blobs(&self, id: &UuidV4) -> PathBuf {
        self.directory(id).join(BLOBS)
    }

    fn directory(&self, id: &UuidV4) -> PathBuf {
        self.sessions.join(id.as_str())
    }
}

/// One open transcript: every record in memory, appends go straight to the file.
pub struct Transcript {
    file: File,
    records: Vec<TranscriptRecord>,
    /// The file's length after the last complete record.
    length: u64,
    /// A failed append left bytes after `length` that could not be cut yet.
    torn: bool,
}

impl Transcript {
    /// Loads the file. A torn last line (no newline or not a record) is cut off so the next
    /// append starts on a line of its own; a bad line before it is corruption.
    pub fn open(path: &Path) -> Result<Self, ToolError> {
        let mut options = OpenOptions::new();
        // Not append mode: a torn tail must be truncatable. Writes stay at the end because this
        // transcript is the file's only writer.
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(path)
            .map_err(|error| io_error("cannot open transcript", &error))?;
        let mut records: Vec<TranscriptRecord> = Vec::new();
        let mut good_length = 0_u64;
        let mut reader = BufReader::new(&file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader
                .read_until(b'\n', &mut line)
                .map_err(|error| io_error("cannot read transcript", &error))?;
            if read == 0 {
                break;
            }
            let complete = line.last() == Some(&b'\n');
            let parsed = serde_json::from_slice::<TranscriptRecord>(&line)
                .ok()
                .filter(|record| record.seq > records.last().map_or(0, |last| last.seq));
            match parsed {
                Some(record) if complete => {
                    records.push(record);
                    good_length += read as u64;
                }
                _ => {
                    // Only the last line may be torn.
                    let mut rest = Vec::new();
                    reader
                        .read_until(b'\n', &mut rest)
                        .map_err(|error| io_error("cannot read transcript", &error))?;
                    if !rest.is_empty() {
                        return Err(ToolError::new(
                            ErrorCode::IoError,
                            "transcript has a corrupt record",
                        ));
                    }
                    break;
                }
            }
        }
        drop(reader);
        let length = file
            .seek(SeekFrom::End(0))
            .map_err(|error| io_error("cannot read transcript", &error))?;
        if length != good_length {
            file.set_len(good_length)
                .and_then(|()| file.sync_all())
                .and_then(|()| file.seek(SeekFrom::End(0)).map(drop))
                .map_err(|error| io_error("cannot cut a torn transcript line", &error))?;
        }
        Ok(Self {
            file,
            records,
            length: good_length,
            torn: false,
        })
    }

    pub fn records(&self) -> &[TranscriptRecord] {
        &self.records
    }

    pub fn next_seq(&self) -> u64 {
        self.records.last().map_or(1, |last| last.seq + 1)
    }

    /// Appends one record durably and returns it.
    pub fn append(
        &mut self,
        at_ms: i64,
        model: Option<String>,
        body: RecordBody,
    ) -> Result<&TranscriptRecord, ToolError> {
        let record = TranscriptRecord {
            seq: self.next_seq(),
            at_ms,
            model,
            body,
        };
        if self.torn {
            self.cut_torn_tail()
                .map_err(|error| io_error("cannot cut a torn transcript line", &error))?;
        }
        let mut line = serde_json::to_vec(&record).map_err(|_| {
            ToolError::new(ErrorCode::InternalError, "record serialization failed")
        })?;
        line.push(b'\n');
        if let Err(error) = self
            .file
            .write_all(&line)
            .and_then(|()| self.file.sync_data())
        {
            // Whatever part of the line reached the file is cut, so the next record starts on
            // a line of its own; if that fails too, the next append cuts it first.
            self.torn = self.cut_torn_tail().is_err();
            return Err(io_error("cannot append to transcript", &error));
        }
        self.length += line.len() as u64;
        self.records.push(record);
        Ok(self.records.last().expect("just pushed"))
    }

    fn cut_torn_tail(&mut self) -> std::io::Result<()> {
        self.file.set_len(self.length)?;
        self.file.seek(SeekFrom::Start(self.length))?;
        self.torn = false;
        Ok(())
    }
}

/// The records that still count: each `rewind` voids the records after its target.
pub fn effective(records: &[TranscriptRecord]) -> Vec<&TranscriptRecord> {
    let mut kept: Vec<&TranscriptRecord> = Vec::new();
    for record in records {
        if let RecordBody::Rewind { to_seq } = record.body {
            kept.retain(|earlier| earlier.seq <= to_seq);
        } else {
            kept.push(record);
        }
    }
    kept
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, ToolError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(file_error("cannot read storage file", path, &error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ToolError::new(ErrorCode::IoError, "canonical JSON is corrupt"))
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), ToolError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| ToolError::new(ErrorCode::InternalError, "JSON serialization failed"))?;
    write_bytes(path, &bytes)
}

pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), ToolError> {
    common::atomic_write(path, bytes).map_err(|error| file_error("cannot write storage file", path, &error))
}

pub(crate) fn create_directory(root: &Path, directory: &Path) -> Result<(), ToolError> {
    common::create_private_directory(root, directory)
        .map_err(|error| file_error("cannot create storage directory", directory, &error))
}

fn file_error(reason: &'static str, path: &Path, error: &std::io::Error) -> ToolError {
    let mut failure = io_error(reason, error);
    failure.peer_reason = Some(path.display().to_string());
    failure
}

fn io_error(reason: &'static str, error: &std::io::Error) -> ToolError {
    ToolError::os(ErrorCode::IoError, reason, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::records::{TurnEndStatus, UserSource};

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "harnessgeek-store-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn user(text: &str) -> RecordBody {
        RecordBody::User {
            text: text.into(),
            attachments: vec![],
            source: UserSource::User,
            answers_call: None,
            config: None,
        }
    }

    #[test]
    fn a_generated_title_cannot_replace_a_manual_rename() {
        let base = scratch("title");
        let store = SessionStore::new(&base);
        let meta: SessionMeta = serde_json::from_value(serde_json::json!({
            "title": "first message", "agent": "geek", "created_ms": 1
        }))
        .unwrap();
        assert_eq!(meta.title_origin, TitleOrigin::Default);
        let id = store.create(&meta).unwrap();
        assert!(store.set_generated_title(&id, "Automatic".into()).unwrap());
        assert_eq!(store.meta(&id).unwrap().title, "Automatic");
        store
            .change_meta(&id, |meta| {
                meta.title = "User title".into();
                meta.title_origin = TitleOrigin::Manual;
                true
            })
            .unwrap();
        assert!(
            !store
                .set_generated_title(&id, "Late result".into())
                .unwrap()
        );
        assert_eq!(store.meta(&id).unwrap().title, "User title");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_derived_value_is_reused_until_the_transcript_grows() {
        let base = scratch("derived");
        let store = SessionStore::new(&base);
        let meta: SessionMeta = serde_json::from_value(serde_json::json!({
            "title": "t", "agent": "geek", "created_ms": 1
        }))
        .unwrap();
        let id = store.create(&meta).unwrap();
        let mut transcript = store.open_transcript(&id).unwrap();
        transcript.append(10, None, user("one")).unwrap();
        let derivations = std::cell::Cell::new(0);
        let count = |records: &[TranscriptRecord]| {
            derivations.set(derivations.get() + 1);
            records.len()
        };
        assert_eq!(store.derived(&id, count).unwrap(), 1);
        assert_eq!(store.derived(&id, count).unwrap(), 1);
        assert_eq!(derivations.get(), 1);
        transcript.append(20, None, user("two")).unwrap();
        assert_eq!(store.derived(&id, count).unwrap(), 2);
        assert_eq!(derivations.get(), 2);
        // A cache that does not read is derived again.
        fs::write(store.directory(&id).join(DERIVED), b"not json").unwrap();
        assert_eq!(store.derived(&id, count).unwrap(), 2);
        assert_eq!(derivations.get(), 3);
        // Opening for writing can cut a torn line, so it drops the cache.
        drop(transcript);
        let transcript = store.open_transcript(&id).unwrap();
        assert!(!store.directory(&id).join(DERIVED).exists());
        drop(transcript);
        store.delete(&id).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn sessions_round_trip_and_list() {
        let base = scratch("sessions");
        let store = SessionStore::new(&base);
        assert!(store.list().unwrap().is_empty());
        let meta = SessionMeta {
            title_origin: TitleOrigin::Default,
            title: "t".into(),
            agent: "geek".into(),
            model: Some("deepseek/deepseek-flash".into()),
            thinking: None,
            read_seq: Some(0),
            created_ms: 1,
        };
        let id = store.create(&meta).unwrap();
        assert!(store.blobs(&id).is_dir());
        fs::create_dir_all(base.join("sessions/not-a-session")).unwrap();
        assert_eq!(store.list().unwrap(), vec![(id.clone(), meta.clone())]);
        let renamed = SessionMeta {
            title: "renamed".into(),
            ..meta
        };
        store
            .change_meta(&id, |meta| {
                *meta = renamed.clone();
                true
            })
            .unwrap();
        assert_eq!(store.meta(&id).unwrap(), renamed);
        let mut transcript = store.open_transcript(&id).unwrap();
        assert_eq!(transcript.append(5, None, user("hi")).unwrap().seq, 1);
        store.delete(&id).unwrap();
        assert!(store.list().unwrap().is_empty());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn transcript_appends_reload_and_cut_a_torn_tail() {
        let base = scratch("transcript");
        let path = base.join(TRANSCRIPT);
        let mut transcript = Transcript::open(&path).unwrap();
        transcript.append(1, None, user("a")).unwrap();
        transcript
            .append(
                2,
                Some("p/m".into()),
                RecordBody::TurnEnd {
                    status: TurnEndStatus::Completed,
                    error: None,
                    cause: None,
                },
            )
            .unwrap();
        drop(transcript);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"seq\":3,\"at_ms\":3,\"bo").unwrap();
        drop(file);
        let mut transcript = Transcript::open(&path).unwrap();
        assert_eq!(transcript.records().len(), 2);
        assert_eq!(transcript.records()[1].model.as_deref(), Some("p/m"));
        assert_eq!(transcript.append(4, None, user("b")).unwrap().seq, 3);
        drop(transcript);
        let reloaded = Transcript::open(&path).unwrap();
        assert_eq!(reloaded.records().len(), 3);
        assert_eq!(reloaded.next_seq(), 4);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_append_after_a_torn_write_starts_on_its_own_line() {
        let base = scratch("torn");
        let path = base.join(TRANSCRIPT);
        let mut transcript = Transcript::open(&path).unwrap();
        transcript.append(1, None, user("a")).unwrap();
        // What a write that failed midway leaves: part of a line after the last record.
        transcript.file.write_all(b"{\"seq\":2,\"at").unwrap();
        transcript.torn = true;
        assert_eq!(transcript.append(2, None, user("b")).unwrap().seq, 2);
        transcript.append(3, None, user("c")).unwrap();
        drop(transcript);
        let reloaded = Transcript::open(&path).unwrap();
        let seqs: Vec<u64> = reloaded.records().iter().map(|record| record.seq).collect();
        assert_eq!(seqs, [1, 2, 3]);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_corrupt_middle_record_is_an_error() {
        let base = scratch("corrupt");
        let path = base.join(TRANSCRIPT);
        let mut transcript = Transcript::open(&path).unwrap();
        transcript.append(1, None, user("a")).unwrap();
        drop(transcript);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"garbage\n").unwrap();
        drop(file);
        let mut transcript = Transcript::open(&path).unwrap();
        transcript.append(2, None, user("b")).unwrap();
        drop(transcript);
        // "garbage" was the torn tail at the first reopen and was cut, so this file is clean.
        assert_eq!(Transcript::open(&path).unwrap().records().len(), 2);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(
            b"garbage\n{\"seq\":9,\"at_ms\":9,\"body\":{\"kind\":\"rewind\",\"to_seq\":1}}\n",
        )
        .unwrap();
        drop(file);
        assert_eq!(
            Transcript::open(&path).err().unwrap().reason,
            "transcript has a corrupt record"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rewinds_void_later_records() {
        let record = |seq, body| TranscriptRecord {
            seq,
            at_ms: 0,
            model: None,
            body,
        };
        let records = [
            record(1, user("a")),
            record(2, user("b")),
            record(3, RecordBody::Rewind { to_seq: 1 }),
            record(4, user("c")),
        ];
        let seqs: Vec<u64> = effective(&records)
            .iter()
            .map(|record| record.seq)
            .collect();
        assert_eq!(seqs, [1, 4]);
    }

    #[test]
    fn b3_missing_session_meta_returns_not_found_and_list_skips_incomplete_dirs() {
        let base = scratch("missing-meta");
        let store = SessionStore::new(&base);
        let missing_id = UuidV4::parse("00000000-0000-4000-8000-000000000099".to_owned()).unwrap();
        fs::create_dir_all(base.join("sessions").join(missing_id.as_str())).unwrap();

        let err = store.meta(&missing_id).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(store.list().unwrap().is_empty());

        fs::remove_dir_all(base).unwrap();
    }
}
