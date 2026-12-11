use crate::tools::android_types::AndroidCall;
use crate::tools::automation_types::AutomationCall;
use crate::tools::command_types::CommandCall;
use crate::tools::context_types::ContextCall;
use crate::tools::filesystem_types::FilesystemCall;
use crate::tools::network_types::NetworkCall;
use crate::tools::task_types::TaskControlCall;
use crate::tools::visual_types::VisualCall;
use serde::{Deserialize, Deserializer, Serialize, de};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "tool")]
pub enum PublicPayload {
    #[serde(rename = "context")]
    Context {
        #[serde(flatten)]
        call: ContextCall,
    },
    #[serde(rename = "filesystem")]
    Filesystem {
        #[serde(flatten)]
        call: FilesystemCall,
    },
    #[serde(rename = "command")]
    Command {
        #[serde(flatten)]
        call: CommandCall,
    },
    #[serde(rename = "network")]
    Network {
        #[serde(flatten)]
        call: NetworkCall,
    },
    #[serde(rename = "visual")]
    Visual {
        #[serde(flatten)]
        call: VisualCall,
    },
    #[serde(rename = "android")]
    Android {
        #[serde(flatten)]
        call: AndroidCall,
    },
    #[serde(rename = "automation")]
    Automation {
        #[serde(flatten)]
        call: AutomationCall,
    },
    #[serde(rename = "task_control")]
    TaskControl {
        #[serde(flatten)]
        call: TaskControlCall,
    },
}

impl<'de> Deserialize<'de> for PublicPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| de::Error::custom("payload must be an object"))?;
        if object.len() != 3
            || !object.contains_key("tool")
            || !object.contains_key("action")
            || !object.contains_key("input")
        {
            return Err(de::Error::custom(
                "payload must contain exactly tool, action, and input",
            ));
        }
        let tool = object.remove("tool").expect("checked for tool above");
        let tool = tool
            .as_str()
            .ok_or_else(|| de::Error::custom("tool must be a string"))?;
        Self::decode(tool, &value).map_err(de::Error::custom)
    }
}

impl PublicPayload {
    pub(crate) fn decode(tool: &str, call: &serde_json::Value) -> Result<Self, serde_json::Error> {
        macro_rules! decode {
            ($type:ty, $variant:ident) => {
                <$type>::deserialize(call).map(|call| Self::$variant { call })
            };
        }
        match tool {
            "context" => decode!(ContextCall, Context),
            "filesystem" => decode!(FilesystemCall, Filesystem),
            "command" => decode!(CommandCall, Command),
            "network" => decode!(NetworkCall, Network),
            "visual" => decode!(VisualCall, Visual),
            "android" => decode!(AndroidCall, Android),
            "automation" => decode!(AutomationCall, Automation),
            "task_control" => decode!(TaskControlCall, TaskControl),
            _ => Err(de::Error::custom("unknown mother tool")),
        }
    }
}
