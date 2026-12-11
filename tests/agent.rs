mod common;

use laravel::testing::prelude::*;
use rocketeers::ingest::client;
use rocketeers::ingest::endpoint::Endpoint;
use rocketeers::ingest::frame;
use rocketeers::support::{signature, uuid};

#[laravel::test(app = common::create)]
async fn uploads_what_it_takes_in_and_answers_like_the_php_agent(_app: Application) {
    let uri = "tcp://127.0.0.1:47811";
    let agent = common::start(uri).await;
    let endpoint = Endpoint::new(uri);
    let key = signature::ingest_key("test-token");
    let marker = uuid::v4();
    let body = format!(
        "{}\n{{\"t\":\"outgoing_request\",\"v\":1,\"trace_id\":\"{marker}\"}}",
        client::error_line(Some(&marker), &format!("{{\"message\":\"{marker}\"}}"))
    );

    let ping = client::exchange(&endpoint, &frame::encode(&key, b"PING").expect("frame")).await;
    let taken = client::exchange(&endpoint, &frame::encode(&key, body.as_bytes()).expect("frame")).await;
    let wrong_key = client::exchange(
        &endpoint,
        &frame::encode(&signature::ingest_key("other"), b"x").expect("frame"),
    )
    .await;
    let malformed = client::exchange(&endpoint, &frame::encode(&key, b"\n\n").expect("frame")).await;

    assert_eq!(ping.as_deref(), Some("PONG 0.1.0"));
    assert_eq!(taken.as_deref(), Some(frame::OK));
    assert_eq!(wrong_key.as_deref(), Some(frame::ERR_KEY));
    assert_eq!(malformed.as_deref(), Some(frame::ERR_MALFORMED));

    let upload = common::received(common::ingested_with(&marker))
        .await
        .expect("an upload");
    let lines = common::lines_of(&upload);

    assert_eq!(upload.method, "POST");
    assert_eq!(upload.headers["authorization"], "Bearer test-token");
    assert_eq!(upload.headers["content-type"], "application/x-ndjson");
    assert_eq!(upload.headers["content-encoding"], "gzip");
    assert_eq!(upload.headers["x-rocketeers-agent"], "laravel-rust/0.1.0");
    assert!(uuid::is_valid(&upload.headers["x-rocketeers-batch"]));
    assert!(lines.iter().any(|line| line.starts_with("{\"t\":\"error\"")));
    assert!(lines.iter().any(|line| line.starts_with("{\"t\":\"outgoing_request\"")));

    agent.stop().await;
}

#[laravel::test(app = common::create_with_agent)]
async fn the_app_and_the_test_command_hand_errors_to_a_running_agent(app: Application) {
    let agent = common::start(&format!("unix://{}", common::socket_path())).await;
    let marker = uuid::v4();

    assert_eq!(
        std::fs::metadata(common::socket_path())
            .map(|metadata| std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o777)
            .ok(),
        Some(0o660)
    );

    app.get(format!("/failing/{marker}")).await.assert_server_error();

    let upload = common::received(common::ingested_with(&marker))
        .await
        .expect("the error, uploaded by the agent");
    let line = common::lines_of(&upload)
        .into_iter()
        .find(|line| line.contains(&marker))
        .expect("the error line");
    let record: serde_json::Value = serde_json::from_str(&line).expect("json");

    assert_eq!(record["t"], "error");
    assert_eq!(record["v"], 1);
    assert_eq!(record["payload"]["method"], "GET");
    assert!(common::nothing_received(common::report_with_message(&marker)).await);

    app.command("rocketeers:test --agent").await.assert_successful();

    let test_error = |captured: &common::Captured| {
        captured.path == "/v1/ingest"
            && common::lines_of(captured)
                .iter()
                .any(|line| line.contains("rocketeers::TestError"))
    };
    assert!(common::received(test_error).await.is_some());

    agent.stop().await;

    assert!(!std::path::Path::new(common::socket_path()).exists());
}
