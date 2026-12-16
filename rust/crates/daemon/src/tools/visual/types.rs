use crate::id::UuidV4;
/// A node's bounds as observations give them; the agent reads them through the tool, not the platform.
pub use crate::platform::visual_types::NodeBounds;
use crate::platform::visual_types::Region;
use serde::{Deserialize, Deserializer, Serialize, de};

fn d300() -> u64 {
    300
}

fn d500() -> u32 {
    500
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", content = "input")]
pub enum VisualCall {
    #[serde(rename = "observe")]
    Observe(VisualObserveInput),
    #[serde(rename = "view")]
    View(VisualViewInput),
    #[serde(rename = "interact")]
    Interact(VisualInteractInput),
    #[serde(rename = "return_to_chat")]
    ReturnToChat(VisualReturnToChatInput),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualReturnToChatInput {}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualObserveInput {
    /// Request a screenshot: true always, false never; omitted, one comes only when the nodes show
    /// little readable text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_image: Option<bool>,
    /// Request UI hierarchy nodes. Set false for screenshot-only control.
    #[serde(default = "yes")]
    pub include_nodes: bool,
    /// Maximum number of returned UI nodes when include_nodes is true.
    #[serde(default = "d500")]
    pub max_nodes: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
pub enum VisualSource {
    Path { path: String },
    ContentUri { content_uri: String },
    ImageRef { image_ref: String },
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VisualViewInput {
    #[serde(flatten)]
    pub source: VisualSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<Region>,
}

impl<'de> Deserialize<'de> for VisualViewInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            path: Option<String>,
            content_uri: Option<String>,
            image_ref: Option<String>,
            region: Option<Region>,
        }

        let wire = Wire::deserialize(deserializer)?;
        let source = match (wire.path, wire.content_uri, wire.image_ref) {
            (Some(path), None, None) => VisualSource::Path { path },
            (None, Some(content_uri), None) => VisualSource::ContentUri { content_uri },
            (None, None, Some(image_ref)) => VisualSource::ImageRef { image_ref },
            _ => {
                return Err(de::Error::custom("visual.view requires exactly one of path, content_uri, or image_ref"));
            }
        };
        Ok(Self { source, region: wire.region })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "operation")]
pub enum VisualInteractInput {
    #[serde(rename = "tap")]
    Tap {
        /// Identifier from the observation the target was chosen from. Use a fresh observation if the reference is stale.
        observation_id: UuidV4,
        /// The node's number in that observation; its bounds' center is used. Give node, or x and y.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<u32>,
        /// Horizontal coordinate in native display pixels: 0 <= x < display.width.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<u32>,
        /// Vertical coordinate in native display pixels: 0 <= y < display.height.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<u32>,
        /// The screen lease of an agent turn or automation run, which then holds the screen.
        #[serde(skip_serializing_if = "Option::is_none")]
        lease_id: Option<UuidV4>,
    },
    #[serde(rename = "long_press")]
    LongPress {
        /// Identifier from the observation the target was chosen from. Use a fresh observation if the reference is stale.
        observation_id: UuidV4,
        /// The node's number in that observation; its bounds' center is used. Give node, or x and y.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<u32>,
        /// Horizontal coordinate in native display pixels: 0 <= x < display.width.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<u32>,
        /// Vertical coordinate in native display pixels: 0 <= y < display.height.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<u32>,
        /// The screen lease of an agent turn or automation run, which then holds the screen.
        #[serde(skip_serializing_if = "Option::is_none")]
        lease_id: Option<UuidV4>,
    },
    #[serde(rename = "swipe")]
    Swipe {
        /// Identifier from the observation used to choose the swipe coordinates.
        observation_id: UuidV4,
        /// Horizontal coordinate in native display pixels.
        from_x: u32,
        /// Vertical coordinate in native display pixels.
        from_y: u32,
        /// Horizontal coordinate in native display pixels.
        to_x: u32,
        /// Vertical coordinate in native display pixels.
        to_y: u32,
        #[serde(default = "d300")]
        duration_ms: u64,
        /// The screen lease of an agent turn or automation run, which then holds the screen.
        #[serde(skip_serializing_if = "Option::is_none")]
        lease_id: Option<UuidV4>,
    },
    #[serde(rename = "text")]
    Text {
        /// Text to enter.
        text: String,
        /// Observation the focused editor was chosen from; give it. Input is refused when the foreground app is no longer the observed one.
        #[serde(skip_serializing_if = "Option::is_none")]
        observation_id: Option<UuidV4>,
        /// The screen lease of an agent turn or automation run, which then holds the screen.
        #[serde(skip_serializing_if = "Option::is_none")]
        lease_id: Option<UuidV4>,
    },
    #[serde(rename = "key")]
    Key {
        /// Android key code; 4 is Back and 224 is Wake Up.
        key_code: i32,
        #[serde(default)]
        meta_state: i32,
        /// Observation the key is meant for; give it, except for Wake Up (224). Input is refused when the foreground app is no longer the observed one.
        #[serde(skip_serializing_if = "Option::is_none")]
        observation_id: Option<UuidV4>,
        /// The screen lease of an agent turn or automation run, which then holds the screen.
        #[serde(skip_serializing_if = "Option::is_none")]
        lease_id: Option<UuidV4>,
    },
}

impl VisualInteractInput {
    /// The lease the caller presented with this interaction.
    pub fn lease_id(&self) -> Option<&UuidV4> {
        match self {
            Self::Tap { lease_id, .. }
            | Self::LongPress { lease_id, .. }
            | Self::Swipe { lease_id, .. }
            | Self::Text { lease_id, .. }
            | Self::Key { lease_id, .. } => lease_id.as_ref(),
        }
    }
}
