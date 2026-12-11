use crate::error::ErrorCode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
