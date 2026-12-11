use daemon::CapabilityState;
use daemon::tools::error::ErrorCode;
use daemon::{HelperHello, HelperRegistry, ModuleIdentity, ModuleObservation, SourceGeneration};

fn observation() -> ModuleObservation {
    ModuleObservation {
        stable_present: true,
        debug_present: false,
        enabled: true,
        module_version_code: 1000,
        daemon_version_code: 1000,
    }
}

#[test]
fn i7_g01_module_identity_and_readiness_truth_are_exact() {
    let stable = ModuleIdentity::stable();
    assert_eq!(stable.module_id, "harnessgeek");
    assert_eq!(stable.frontend_package, "com.harnessgeek");
    assert_eq!(
        stable.state_base(),
        std::path::Path::new("/data/adb/harnessgeek/harnessgeek")
    );
    assert_eq!(
        ModuleIdentity::debug().frontend_package,
        "com.harnessgeek.debug"
    );
    assert!(observation().readiness(&stable, 1000).is_ok());

    let mut conflict = observation();
    conflict.debug_present = true;
    assert_eq!(
        conflict.readiness(&stable, 1000).unwrap_err().code,
        ErrorCode::CapabilityUnavailable,
    );
    let mut disabled = observation();
    disabled.enabled = false;
    assert_eq!(
        disabled.readiness(&stable, 1000).unwrap_err().code,
        ErrorCode::CapabilityUnavailable,
    );
    let mut incompatible = observation();
    incompatible.module_version_code = 999;
    assert_eq!(
        incompatible.readiness(&stable, 1000).unwrap_err().code,
        ErrorCode::ProtocolIncompatible,
    );
    // An update installed while running is not a missing module: versions apply at start.
    assert!(incompatible.presence(&stable).is_ok());
    assert!(disabled.presence(&stable).is_err());
}

#[test]
fn i7_g04_helper_sdk_authentication_and_loss_are_isolated() {
    let mut helper = HelperRegistry::new(35, 4).unwrap();
    assert_eq!(
        helper.jar(std::path::Path::new("/data/adb/modules/harnessgeek")),
        std::path::Path::new(
            "/data/adb/modules/harnessgeek/framework/harnessgeek-framework-api35.jar"
        )
    );
    assert!(
        helper
            .accept_hello(
                0,
                HelperHello {
                    protocol_version: 1,
                    sdk_int: 35,
                    helper_generation: 4
                },
            )
            .is_ok()
    );
    assert_eq!(helper.framework_state(), CapabilityState::Available);
    assert!(
        helper
            .accept_hello(
                0,
                HelperHello {
                    protocol_version: 1,
                    sdk_int: 35,
                    helper_generation: 5
                },
            )
            .is_err()
    );
    helper.disconnected();
    assert_eq!(helper.framework_state(), CapabilityState::Unavailable);
    let mut generation = SourceGeneration::initial();
    assert_eq!(generation.current(), 1);
    assert_eq!(generation.advance().unwrap(), 2);
}

#[test]
fn daemon_version_code_is_the_product_version_code() {
    // The module readiness check requires module.prop's versionCode, which the build stamps from
    // gradle.properties, to equal the daemon's own; a daemon built with another value never
    // becomes ready.
    let properties = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../gradle.properties"),
    )
    .unwrap();
    let product = properties
        .lines()
        .find_map(|line| line.strip_prefix("harnessgeekVersionCode="))
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();
    assert_eq!(daemon::VERSION_CODE, product);
}

#[test]
fn i7_a_request_whose_handler_panics_is_still_answered() {
    let answered = daemon::answer_request(|| panic!("a handler failed"));
    assert_eq!(answered["error"]["code"], "INTERNAL_ERROR");
    assert_eq!(
        daemon::answer_request(|| serde_json::json!({"ok": true})),
        serde_json::json!({"ok": true})
    );
}
