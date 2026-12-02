//! Context compaction (agent.md §6): clearing old tool results, the fallback summary and the
//! full summary. Nothing here is stored besides `summary` records: which results are cleared
//! is replayed from the transcript, using the input size each model request reported, so it
//! is the same on every request until the next batch.

use crate::provider::{ChatRequest, Message, Part};
use crate::runner::Model;
use crate::store::effective;
use contract::{RecordBody, TranscriptRecord};

/// Thresholds of one model, from settings and the model's window (agent.md §6).
#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    pub clear_trigger: u64,
    pub keep_results: usize,
    pub clear_at_least: u64,
    /// Already the smaller of the setting and 85% of the window.
    pub summary_trigger: u64,
    pub summary_keep: u64,
}

impl Thresholds {
    pub fn new(settings: &crate::settings::Settings, context_window: u64) -> Self {
        Self {
            clear_trigger: settings.clear_trigger_tokens,
            keep_results: settings.keep_tool_results as usize,
            clear_at_least: settings.clear_at_least_tokens,
            summary_trigger: settings
                .summary_trigger_tokens
                .min(context_window / 100 * 85),
            summary_keep: settings.summary_keep_tokens,
        }
    }
}

/// A rough token count for text: about three bytes per token across English and CJK.
pub fn estimate(text: &str) -> u64 {
    (text.len() as u64).div_ceil(3)
}

fn record_tokens(record: &TranscriptRecord) -> u64 {
    match &record.body {
        RecordBody::ToolResult { output, .. } => estimate(&output.to_string()),
        body => estimate(&serde_json::to_string(body).unwrap_or_default()),
    }
}

/// The sequence number up to which tool results are cleared (0: none).
///
/// Replays the transcript: when a model request reported at least `clear_trigger` input
/// tokens, every result older than the newest `keep_results` is cleared, but only if those
/// together reach `clear_at_least` (a batch worth breaking the cache for).
pub fn cleared_through(records: &[TranscriptRecord], thresholds: &Thresholds) -> u64 {
    let records = effective(records);
    let mut watermark = 0;
    let mut results: Vec<(u64, u64)> = Vec::new();
    for record in records {
        match &record.body {
            RecordBody::ToolResult { .. } => results.push((record.seq, record_tokens(record))),
            RecordBody::Summary { last_seq, .. } => {
                watermark = watermark.max(*last_seq);
                results.retain(|(seq, _)| seq > last_seq);
            }
            RecordBody::Assistant {
                usage: Some(usage), ..
            } if usage.input_tokens >= thresholds.clear_trigger => {
                let eligible = results.len().saturating_sub(thresholds.keep_results);
                let candidates = &results[..eligible];
                let freed: u64 = candidates
                    .iter()
                    .filter(|(seq, _)| *seq > watermark)
                    .map(|(_, tokens)| tokens)
                    .sum();
                if freed >= thresholds.clear_at_least
                    && let Some((seq, _)) = candidates.last()
                {
                    watermark = *seq;
                }
            }
            _ => {}
        }
    }
    watermark
}

/// The input size of the next request: the last reported size plus what came after it.
pub fn estimated_input(records: &[TranscriptRecord], system: &str, cleared: u64) -> u64 {
    let records = effective(records);
    let latest_summary = records
        .iter()
        .rposition(|record| matches!(record.body, RecordBody::Summary { .. }));
    let last_usage = records
        .iter()
        .rposition(|record| matches!(record.body, RecordBody::Assistant { usage: Some(_), .. }));
    match last_usage {
        Some(index) if latest_summary.is_none_or(|summary| summary < index) => {
            let RecordBody::Assistant {
                usage: Some(usage), ..
            } = &records[index].body
            else {
                unreachable!()
            };
            usage.input_tokens
                + records[index..]
                    .iter()
                    .filter(|record| !is_cleared(record, cleared))
                    .map(|record| record_tokens(record))
                    .sum::<u64>()
        }
        _ => {
            estimate(system)
                + records
                    .iter()
                    .skip(latest_summary.unwrap_or(0))
                    .filter(|record| !is_cleared(record, cleared))
                    .map(|record| record_tokens(record))
                    .sum::<u64>()
        }
    }
}

fn is_cleared(record: &TranscriptRecord, cleared: u64) -> bool {
    matches!(record.body, RecordBody::ToolResult { .. }) && record.seq <= cleared
}

/// Where a fallback summary ends: the last record before a kept tail of about `keep` tokens.
/// The tail starts at a user or assistant record, never between a call and its result.
pub fn fallback_boundary(records: &[TranscriptRecord], keep: u64) -> Option<(u64, u64)> {
    let records = effective(records);
    let start = records
        .iter()
        .rposition(|record| matches!(record.body, RecordBody::Summary { .. }))
        .map_or(0, |index| index + 1);
    let records = &records[start..];
    let first = records.first()?.seq;
    let mut tail = 0;
    let mut cut = None;
    for (index, record) in records.iter().enumerate().rev() {
        tail += record_tokens(record);
        let opens = matches!(
            record.body,
            RecordBody::User { .. } | RecordBody::Assistant { complete: true, .. }
        ) && !matches!(
            record.body,
            RecordBody::User {
                source: contract::UserSource::Answer,
                ..
            }
        );
        if opens && index > 0 {
            cut = Some(index);
            if tail >= keep {
                break;
            }
        }
    }
    let cut = cut?;
    Some((first, records[cut - 1].seq))
}

const SUMMARY_PROMPT: &str = "\
Summarize the conversation below so that it can continue from your summary alone. Use these \
sections: User goals; Decisions made; Files changed (full paths); Current state; Key facts \
(package names, paths, signing keys, commands that worked); Errors met and how they were \
handled. Keep every fact needed to continue, drop the rest. Write in the user's language.";

/// The records in `first..=last` as plain text for a summary request.
pub fn render(records: &[TranscriptRecord], first: u64, last: u64) -> String {
    const RESULT_LIMIT: usize = 2_000;
    let mut text = String::new();
    for record in effective(records)
        .into_iter()
        .filter(|record| (first..=last).contains(&record.seq))
    {
        let line = match &record.body {
            RecordBody::User { text, .. } => format!("User: {text}"),
            RecordBody::Assistant {
                text,
                complete: true,
                ..
            } if !text.is_empty() => format!("Assistant: {text}"),
            RecordBody::ToolCall {
                tool, arguments, ..
            } => format!("Tool call {tool}: {arguments}"),
            RecordBody::ToolResult { output, .. } => {
                let output = crate::context::output_text(output);
                let mut end = output.len().min(RESULT_LIMIT);
                while !output.is_char_boundary(end) {
                    end -= 1;
                }
                format!("Tool result: {}", &output[..end])
            }
            RecordBody::Summary { text, .. } => format!("Earlier summary:\n{text}"),
            _ => continue,
        };
        text.push_str(&line);
        text.push_str("\n\n");
    }
    text
}

/// A summary of `text`, split into parts that fit `part_tokens` and merged when it is longer.
pub async fn summarize(
    model: &dyn Model,
    session_id: &str,
    text: &str,
    part_tokens: u64,
) -> Result<String, String> {
    let parts = split(text, part_tokens);
    let mut summaries = Vec::new();
    for part in &parts {
        summaries.push(ask(model, session_id, part).await?);
    }
    if summaries.len() == 1 {
        return Ok(summaries.remove(0));
    }
    ask(model, session_id, &summaries.join("\n\n---\n\n")).await
}

/// Retries of a summary request, made only when the service surely never ran it.
const ASK_RETRY_LIMIT: u32 = 3;
const ASK_RETRY_WAIT_CAP: std::time::Duration = std::time::Duration::from_secs(60);

async fn ask(model: &dyn Model, session_id: &str, text: &str) -> Result<String, String> {
    let messages = [Message::User(vec![Part::Text(text.to_owned())])];
    let mut ignore = |_: crate::provider::StreamEvent<'_>| {};
    let mut attempt = 0;
    let completion = loop {
        let result = model
            .complete(
                ChatRequest {
                    session_id,
                    system: SUMMARY_PROMPT,
                    messages: &messages,
                    tools: &[],
                    thinking: false,
                },
                &mut ignore,
            )
            .await;
        match result {
            Ok(completion) => break completion,
            Err(error) if error.never_ran && attempt < ASK_RETRY_LIMIT => {
                let wait = error
                    .retry_after
                    .unwrap_or(std::time::Duration::from_secs(2 << attempt))
                    .min(ASK_RETRY_WAIT_CAP);
                attempt += 1;
                tokio::time::sleep(wait).await;
            }
            Err(error) => return Err(format!("the summary request failed: {}", error.message)),
        }
    };
    if completion.text.trim().is_empty() {
        return Err("the summary came back empty".into());
    }
    Ok(completion.text)
}

fn split(text: &str, part_tokens: u64) -> Vec<String> {
    let limit = (part_tokens * 3).max(3_000) as usize;
    let mut parts = vec![String::new()];
    for block in text.split_inclusive("\n\n") {
        let current = parts.last_mut().expect("parts is never empty");
        if !current.is_empty() && current.len() + block.len() > limit {
            parts.push(String::new());
        }
        parts
            .last_mut()
            .expect("parts is never empty")
            .push_str(block);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{ToolOutcome, Usage, UserSource};
    use serde_json::json;

    fn records(bodies: Vec<RecordBody>) -> Vec<TranscriptRecord> {
        bodies
            .into_iter()
            .enumerate()
            .map(|(index, body)| TranscriptRecord {
                seq: index as u64 + 1,
                at_ms: 0,
                model: None,
                body,
            })
            .collect()
    }

    fn assistant(input_tokens: u64) -> RecordBody {
        RecordBody::Assistant {
            thinking: vec![],
            text: String::new(),
            complete: true,
            thinking_ms: None,
            usage: Some(Usage {
                input_tokens,
                output_tokens: 1,
                cache_read_tokens: 0,
            }),
        }
    }

    fn result(bytes: usize) -> RecordBody {
        RecordBody::ToolResult {
            call_id: "c".into(),
            outcome: ToolOutcome::Ok,
            output: json!("x".repeat(bytes)),
            images: vec![],
        }
    }

    fn user(text: &str) -> RecordBody {
        RecordBody::User {
            text: text.into(),
            attachments: vec![],
            source: UserSource::User,
            answers_call: None,
        }
    }

    const THRESHOLDS: Thresholds = Thresholds {
        clear_trigger: 100,
        keep_results: 1,
        clear_at_least: 20,
        summary_trigger: 1_000,
        summary_keep: 10,
    };

    #[test]
    fn results_are_cleared_in_batches_once_the_trigger_is_reached() {
        // Below the trigger nothing is cleared.
        let quiet = records(vec![
            user("a"),
            assistant(50),
            result(300),
            assistant(60),
            result(300),
        ]);
        assert_eq!(cleared_through(&quiet, &THRESHOLDS), 0);
        // A request at the trigger clears all but the newest result.
        let busy = records(vec![
            user("a"),
            assistant(50),
            result(300),
            assistant(150),
            result(300),
            assistant(200),
        ]);
        assert_eq!(cleared_through(&busy, &THRESHOLDS), 3);
        // A batch smaller than clear_at_least is not worth it.
        let small = records(vec![
            user("a"),
            assistant(50),
            result(3),
            assistant(150),
            result(3),
            assistant(200),
        ]);
        assert_eq!(cleared_through(&small, &THRESHOLDS), 0);
        // The watermark holds between batches.
        let mut longer = busy.clone();
        longer.extend(
            records(vec![result(300), assistant(80)])
                .into_iter()
                .map(|mut record| {
                    record.seq += 6;
                    record
                }),
        );
        assert_eq!(cleared_through(&longer, &THRESHOLDS), 3);
    }

    #[test]
    fn the_estimate_starts_from_the_last_reported_usage() {
        let transcript = records(vec![user("a"), assistant(500), result(300)]);
        assert_eq!(
            estimated_input(&transcript, "", 0),
            500 + estimate(&json!("x".repeat(300)).to_string())
                + estimate(&serde_json::to_string(&assistant(500)).unwrap())
        );
        assert!(estimated_input(&transcript, "", 3) < estimated_input(&transcript, "", 0));
    }

    #[test]
    fn the_fallback_boundary_keeps_a_tail_that_starts_cleanly() {
        let transcript = records(vec![
            user("old question"),
            assistant(10),
            result(300),
            user("newer"),
            assistant(10),
            RecordBody::ToolCall {
                call_id: "c".into(),
                tool: "command".into(),
                arguments: json!({}),
            },
            result(60),
        ]);
        let (first, last) = fallback_boundary(&transcript, 10).unwrap();
        assert_eq!(first, 1);
        // The tail opens at the assistant record 5, never at the call or the result.
        assert_eq!(last, 4);
        assert!(render(&transcript, first, last).contains("User: old question"));
    }

    #[test]
    fn long_text_is_split_on_paragraphs() {
        let text = "a".repeat(2_000) + "\n\n" + &"b".repeat(2_000) + "\n\n";
        assert_eq!(split(&text, 1_000).len(), 2);
        assert_eq!(split(&text, 100_000).len(), 1);
    }
}
