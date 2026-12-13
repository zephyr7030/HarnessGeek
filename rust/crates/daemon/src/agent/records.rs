//! One line of a session's `transcript.jsonl` (architecture.md §4.2). The file is append-only;
//! the App reads the same records through the link.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptRecord {
    /// Strictly increasing within one transcript, from 1.
    pub seq: u64,
    /// Unix epoch milliseconds.
    pub at_ms: i64,
    /// `provider/model` of the model that produced the record; absent when no model did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub body: RecordBody,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordBody {
    User {
        text: String,
        /// File names under the session's `blobs/`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
        source: UserSource,
        /// The `ask_user` call this record answers; present exactly when `source` is `answer`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers_call: Option<String>,
        /// Run configuration captured when this record opened a turn; absent on interjections,
        /// answers, and transcripts written before D15.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<TurnRunConfig>,
    },
    Assistant {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        thinking: Vec<ThinkingBlock>,
        text: String,
        /// False when the stream failed midway: shown, but never sent to a model.
        complete: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    ToolCall {
        call_id: String,
        tool: String,
        /// The arguments object, or the model's raw text when it was not valid JSON.
        arguments: Value,
    },
    ToolResult {
        call_id: String,
        outcome: ToolOutcome,
        output: Value,
        /// Screenshot file names under the session's `blobs/`; they expire, the record stays.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    Diff {
        call_id: String,
        path: String,
        change: FileChange,
    },
    Summary {
        text: String,
        first_seq: u64,
        last_seq: u64,
    },
    /// Records after `to_seq` (up to this one) no longer count; they stay in the file.
    Rewind {
        to_seq: u64,
    },
    TurnEnd {
        status: TurnEndStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The class of a model failure, which the App names in its own words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnRunConfig {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserSource {
    User,
    Interjection,
    Answer,
    Automation,
    Session,
    /// Written by the runner when a reply hit the output limit: asks the model to go on.
    Continuation,
}

/// Provider-native reasoning, returned to the same provider verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThinkingBlock {
    /// DeepSeek `reasoning_content` (no signature) or an Anthropic `thinking` block.
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// An Anthropic `redacted_thinking` block.
    Redacted { data: String },
    /// A Gemini thought signature on a text part (`call_id` absent) or on the function call
    /// `call_id`, sent back on that same part. A text part's signature names where in the
    /// reply's text that part ends (`text_end`, bytes); absent, it ends with the text.
    Signature {
        signature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_end: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// All input tokens of the request, cached or not.
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    Ok,
    Error,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileChange {
    Text {
        diff: String,
        added: u32,
        removed: u32,
    },
    NotGenerated {
        reason: String,
    },
    /// A move, copy or delete, which has no diff.
    Operation {
        operation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEndStatus {
    Completed,
    Stopped,
    Failed,
    Interrupted,
}
