
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

string_enum!(ErrorCode {
    InvalidArgument=>"INVALID_ARGUMENT", NotFound=>"NOT_FOUND", AlreadyExists=>"ALREADY_EXISTS", PermissionDenied=>"PERMISSION_DENIED",
    CapabilityUnavailable=>"CAPABILITY_UNAVAILABLE", Unsupported=>"UNSUPPORTED", StaleAuthority=>"STALE_AUTHORITY", StaleReference=>"STALE_REFERENCE",
    RevisionConflict=>"REVISION_CONFLICT", Timeout=>"TIMEOUT", Cancelled=>"CANCELLED", IoError=>"IO_ERROR", ProtocolIncompatible=>"PROTOCOL_INCOMPATIBLE",
    ResourceLimit=>"RESOURCE_LIMIT", InternalError=>"INTERNAL_ERROR", NotEmpty=>"NOT_EMPTY",
    RunAsUnavailable=>"RUN_AS_UNAVAILABLE", ExecutionFailed=>"EXECUTION_FAILED", CancelFailed=>"CANCEL_FAILED", CaptureFailed=>"CAPTURE_FAILED", HostTransitionPending=>"HOST_TRANSITION_PENDING"
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ErrorDetailScalar {
    Null,
    Boolean(bool),
    Signed(i64),
    Unsigned(u64),
    String(String),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ErrorDetailValue {
    Null,
    Boolean(bool),
    Signed(i64),
    Unsigned(u64),
    String(String),
    Array(Vec<ErrorDetailScalar>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicError {
    pub code: ErrorCode,
    pub operation: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<BTreeMap<String, ErrorDetailValue>>,
}

impl PublicError {
    pub fn new(code: ErrorCode, operation: impl Into<String>) -> Self {
        Self {
            code,
            operation: operation.into(),
            retryable: false,
            message: None,
            capability: None,
            details: None,
        }
    }

    pub fn invalid_argument(operation: String, field: String, reason: String) -> Self {
        Self {
            details: Some(BTreeMap::from([
                ("field".to_owned(), ErrorDetailValue::String(field)),
                ("reason".to_owned(), ErrorDetailValue::String(reason)),
            ])),
            ..Self::new(ErrorCode::InvalidArgument, operation)
        }
    }
}


#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolError {
    pub code: ErrorCode,
    pub reason: &'static str,
    /// The operating-system error number behind this failure, when one was observed.
    pub os_error: Option<i32>,
    /// The step the peer that reported this failure names, when the failure crossed a process.
    pub peer_reason: Option<String>,
}

impl ToolError {
    pub const fn new(code: ErrorCode, reason: &'static str) -> Self {
        Self {
            code,
            reason,
            os_error: None,
            peer_reason: None,
        }
    }

    pub const fn invalid(reason: &'static str) -> Self {
        Self::new(ErrorCode::InvalidArgument, reason)
    }

    /// An operating-system failure met at the step [reason] names. Exhausted descriptors,
    /// memory or storage are a resource limit at whatever step they surface.
    pub fn os(code: ErrorCode, reason: &'static str, error: &std::io::Error) -> Self {
        let os_error = error.raw_os_error();
        Self {
            code: if cfg!(any(target_os = "linux", target_os = "android"))
                && os_error.is_some_and(linux_resource_exhausted)
            {
                ErrorCode::ResourceLimit
            } else {
                code
            },
            reason,
            os_error,
            peer_reason: None,
        }
    }
}

/// ENOMEM, ENFILE, EMFILE, ENOSPC and EDQUOT, by Linux number; another platform's errno
/// is never read through them.
const fn linux_resource_exhausted(errno: i32) -> bool {
    matches!(errno, 12 | 23 | 24 | 28 | 122)
}

impl fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.reason)
    }
}

impl std::error::Error for ToolError {}

#[cfg(test)]
mod tests {
    use super::ToolError;
    use super::ErrorCode;

    #[test]
    fn os_failures_keep_their_step_and_errno() {
        let error = ToolError::os(
            ErrorCode::ExecutionFailed,
            "cannot launch",
            &std::io::Error::from_raw_os_error(2),
        );
        assert_eq!(error.code, ErrorCode::ExecutionFailed);
        assert_eq!(error.reason, "cannot launch");
        assert_eq!(error.os_error, Some(2));
        let synthetic = ToolError::os(ErrorCode::IoError, "x", &std::io::Error::other("x"));
        assert_eq!(synthetic, ToolError::new(ErrorCode::IoError, "x"));
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn exhausted_descriptors_or_storage_are_a_resource_limit() {
        for errno in [12, 23, 24, 28, 122] {
            let error = ToolError::os(
                ErrorCode::IoError,
                "x",
                &std::io::Error::from_raw_os_error(errno),
            );
            assert_eq!(error.code, ErrorCode::ResourceLimit);
            assert_eq!(error.os_error, Some(errno));
        }
    }
}
