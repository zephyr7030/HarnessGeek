use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_output_limit_is_no_longer_an_input() {
    let f = Fixture::new();
    assert_eq!(
        f.fails("command", "run", json!({"command": "true", "run_as": "root", "max_output_bytes": 1024})),
        ErrorCode::InvalidArgument
    );
}
