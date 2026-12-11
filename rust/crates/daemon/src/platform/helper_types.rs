use serde::{Deserialize, Serialize};

/// Observed properties of Android's default network from the root framework helper.
pub const FRAMEWORK_DEFAULT_NETWORK_OPERATION: &str = "network_default";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameworkDefaultNetwork {
    pub interface_name: Option<String>,
    pub transport: Option<String>,
}
