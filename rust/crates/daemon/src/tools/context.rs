use crate::tools::context_types::ContextStatus;

pub(crate) fn status(sdk_int: u32, host_generation: u64) -> ContextStatus {
    ContextStatus {
        version: crate::VERSION_CODE,
        sdk_int,
        host_generation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_reports_only_the_three_app_facts() {
        assert_eq!(
            json!(status(37, 9)),
            json!({"version": crate::VERSION_CODE, "sdk_int": 37, "host_generation": 9})
        );
    }
}
