use serde::{Deserialize, Serialize};

fn d30s() -> u64 {
    30_000
}

fn d64k() -> u64 {
    65_536
}

string_enum!(RunAs{App=>"app",Shell=>"shell",Root=>"root"});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum CommandCall {
    #[serde(rename = "run")]
    Run(CommandRunInput),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRunInput {
    /// The shell command, at most 32768 bytes of UTF-8. Every process it starts stays in its
    /// process group (setsid and setpgid fail with EPERM) and is stopped when the command exits,
    /// times out or is cancelled, background (`&`, `nohup`) ones included: nothing it starts
    /// outlives it.
    pub command: String,
    /// Required execution identity. Choose app, shell or root according to the current capabilities; the result reports requested_run_as and actual_run_as.
    pub run_as: RunAs,
    /// An absolute working directory, at most 4096 bytes of UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Text written to the command's standard input, at most 65536 bytes of UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// The deadline in milliseconds, 30000 unless set: at most 150000 for app and shell and
    /// 3600000 for root. At the deadline the command and every process it started are stopped.
    #[serde(default = "d30s")]
    pub timeout_ms: u64,
    /// Maximum bytes collected per stream. Inspect stdout_truncated and stderr_truncated, and read the output files when paths are present.
    #[serde(default = "d64k")]
    pub max_output_bytes: u64,
    /// Return a task_id immediately. Poll task_control.get for the terminal state, then inspect result.state and result.exit_code.
    #[serde(default)]
    pub as_task: bool,
}
