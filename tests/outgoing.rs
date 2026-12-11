mod common;

use laravel::testing::prelude::*;
use rocketeers::ingest::{buffer, layer};
use rocketeers::support::uuid;
use tracing_subscriber::layer::SubscriberExt;

/// The application installs its logger only when it runs for real, so the test installs the layer.
fn subscriber() -> tracing::subscriber::DefaultGuard {
    tracing::subscriber::set_default(tracing_subscriber::registry().with(layer::layer()))
}

#[laravel::test(app = common::create_with_agent)]
async fn records_outgoing_requests_only_while_an_agent_runs(app: Application) {
    let _subscriber = subscriber();
    let _http = laravel::http::client::fake();

    app.get(format!("/calling/{}", uuid::v4())).await.assert_ok();

    assert!(buffer::is_empty(), "without an agent, nothing is recorded");

    let agent = common::start(&format!("unix://{}", common::socket_path())).await;
    let marker = uuid::v4();
    let quiet = uuid::v4();

    app.get(format!("/calling/{marker}")).await.assert_ok();
    app.get(format!("/quietly/{quiet}")).await.assert_ok();

    assert_eq!(buffer::len(), 1);

    rocketeers::provider::flush_outgoing_requests().await;
    agent.stop().await;

    let upload = common::received(common::ingested_with(&marker))
        .await
        .expect("the outgoing request, uploaded");
    let lines = common::lines_of(&upload);
    let record: serde_json::Value =
        serde_json::from_str(lines.iter().find(|line| line.contains(&marker)).expect("the record")).expect("json");

    assert_eq!(record["t"], "outgoing_request");
    assert_eq!(record["v"], 1);
    assert!(uuid::is_valid(record["trace_id"].as_str().expect("trace id")));
    assert_eq!(record["method"], "GET");
    assert_eq!(record["scheme"], "https");
    assert_eq!(record["host"], "api.partner.test");
    assert_eq!(record["port"], serde_json::Value::Null);
    assert_eq!(record["path"], format!("/orders/{marker}"));
    assert_eq!(record["status"], 200);
    assert!(record["duration_ms"].as_f64().is_some());
    assert_eq!(record["error"], serde_json::Value::Null);
    assert_eq!(record["execution_type"], "request");
    assert_eq!(record["execution_name"], "calling/{marker}");
    assert!(!lines.iter().any(|line| line.contains(&quiet)));
}

#[test]
fn listening_never_lowers_the_level_the_framework_checks() {
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer::layer()), || {
        assert!(tracing::level_filters::LevelFilter::current() <= tracing::level_filters::LevelFilter::INFO);
    });
}
