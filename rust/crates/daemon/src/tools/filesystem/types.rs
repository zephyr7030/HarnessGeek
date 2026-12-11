use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

fn d1() -> u32 {
    1
}

fn d120s() -> u64 {
    120_000
}

fn d200() -> u32 {
    200
}

fn d64k() -> u64 {
    65_536
}

string_enum!(FileTargetType{Path=>"path",ContentUri=>"content_uri"});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileTarget {
    #[serde(rename = "type")]
    pub target_type: FileTargetType,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct True;
impl Serialize for True {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}
impl<'de> Deserialize<'de> for True {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(de::Error::custom("value must be true"))
        }
    }
}

string_enum!(FileType{File=>"file",Directory=>"directory",Symlink=>"symlink",Other=>"other"});
string_enum!(DataEncoding{Utf8=>"utf8",Base64=>"base64"});
#[allow(clippy::derivable_impls)]
impl Default for DataEncoding {
    fn default() -> Self {
        Self::Utf8
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum FilesystemCall {
    #[serde(rename = "inspect")]
    Inspect(FilesystemInspectInput),
    #[serde(rename = "read")]
    Read(FilesystemReadInput),
    #[serde(rename = "write")]
    Write(FilesystemWriteInput),
    #[serde(rename = "manage")]
    Manage(FilesystemManageInput),
    #[serde(rename = "download")]
    Download(FilesystemDownloadInput),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemInspectInput {
    pub target: FileTarget,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default = "d1")]
    pub max_depth: u32,
    #[serde(default = "d200")]
    pub max_entries: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub entry_type: FileType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemInspectResult {
    pub target: FileTarget,
    #[serde(rename = "type")]
    pub target_type: FileType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<Vec<FileEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemReadInput {
    pub target: FileTarget,
    /// Byte offset in the source. Use next_offset from the previous page to continue.
    #[serde(default)]
    pub offset: u64,
    /// Maximum source bytes returned in this page.
    #[serde(default = "d64k")]
    pub max_bytes: u64,
    /// UTF-8 pages start and end at character boundaries. Use base64 for binary files.
    #[serde(default)]
    pub encoding: DataEncoding,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemReadResult {
    pub data: String,
    pub returned_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_size: Option<u64>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "mode")]
pub enum FilesystemWriteInput {
    #[serde(rename = "create")]
    Create {
        target: FileTarget,
        content: String,
        #[serde(default)]
        encoding: DataEncoding,
    },
    #[serde(rename = "replace")]
    Replace {
        target: FileTarget,
        content: String,
        #[serde(default)]
        encoding: DataEncoding,
    },
    #[serde(rename = "edit")]
    Edit {
        target: FileTarget,
        replacements: Vec<Replacement>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub old: String,
    pub new: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemWriteResult {
    pub bytes_written: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum FilesystemManageInput {
    #[serde(rename = "mkdir")]
    Mkdir {
        target: FileTarget,
        #[serde(default)]
        parents: bool,
    },
    #[serde(rename = "copy")]
    Copy {
        source: FileTarget,
        destination: FileTarget,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        overwrite: bool,
    },
    #[serde(rename = "move")]
    Move {
        source: FileTarget,
        destination: FileTarget,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        overwrite: bool,
    },
    #[serde(rename = "delete")]
    Delete {
        target: FileTarget,
        #[serde(default)]
        recursive: bool,
    },
}
string_enum!(ManageOperation{Mkdir=>"mkdir",Copy=>"copy",Move=>"move",Delete=>"delete"});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemManageResult {
    pub operation: ManageOperation,
    pub completed: True,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<FileTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<FileTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<FileTarget>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemDownloadInput {
    pub url: String,
    pub destination: FileTarget,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default = "d120s")]
    pub timeout_ms: u64,
}
