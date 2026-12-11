use crate::id::UuidV4;
use crate::tools::error::PublicError;
use crate::tools::payload::PublicPayload;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ProtocolVersion;
impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u32(PUBLIC_PROTOCOL_VERSION)
    }
}
impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = u32::deserialize(d)?;
        if v == PUBLIC_PROTOCOL_VERSION {
            Ok(Self)
        } else {
            Err(de::Error::custom("protocol_version must be 1"))
        }
    }
}

pub const PUBLIC_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicRequest<T = PublicPayload> {
    pub protocol_version: ProtocolVersion,
    pub request_id: UuidV4,
    pub payload: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInput {
    pub tool: String,
    pub action: String,
    pub input: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "outcome")]
pub enum PublicResponse<T> {
    #[serde(rename = "success")]
    Success {
        protocol_version: ProtocolVersion,
        request_id: UuidV4,
        result: T,
    },
    #[serde(rename = "error")]
    Error {
        protocol_version: ProtocolVersion,
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<UuidV4>,
        error: PublicError,
    },
}
impl<T> PublicResponse<T> {
    pub fn success(request_id: UuidV4, result: T) -> Self {
        Self::Success {
            protocol_version: ProtocolVersion,
            request_id,
            result,
        }
    }
    pub fn error(request_id: Option<UuidV4>, error: PublicError) -> Self {
        Self::Error {
            protocol_version: ProtocolVersion,
            request_id,
            error,
        }
    }
}
