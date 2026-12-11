mod common;

use laravel::testing::prelude::*;
use rocketeers::support::uuid;

#[laravel::test(app = common::create)]
async fn reports_a_failing_handler_with_its_request(app: Application) {
    let marker = uuid::v4();

    app.get(format!("/failing/{marker}?code=oauth-secret&page=2"))
        .header("authorization", "Bearer user-secret")
        .header("user-agent", "rocketeers-tests")
        .await
        .assert_server_error();

    let report = common::received(common::report_with_message(&marker))
        .await
        .expect("a report")
        .json();

    assert_eq!(report["code"], 500);
    assert_eq!(report["environment"], "testing");
    assert_eq!(report["level_name"], "ERROR");
    assert_eq!(report["method"], "GET");
    assert!(
        report["url"]
            .as_str()
            .expect("url")
            .contains(&format!("/failing/{marker}"))
    );
    assert_eq!(report["querystring"]["code"], "[redacted]");
    assert_eq!(report["querystring"]["page"], "2");
    assert_eq!(report["headers"]["authorization"], "[redacted]");
    assert_eq!(report["headers"]["user-agent"][0], "rocketeers-tests");
    assert_eq!(report["user_agent"], "rocketeers-tests");
    assert_eq!(report["datetime"]["timezone"], "UTC");
    assert!(report["file"].as_str().expect("file").ends_with("tests/common/mod.rs"));
    assert!(uuid::is_valid(report["report_id"].as_str().expect("report id")));
    assert_eq!(report["trace"][0]["application_frame"], true);
    assert!(report["trace"][0]["code_snippet"].is_object());
}

#[laravel::test(app = common::create)]
async fn reports_a_panic_with_where_it_happened(app: Application) {
    let marker = uuid::v4();

    app.get(format!("/panicking/{marker}")).await.assert_server_error();

    let report = common::received(common::report_with_message(&marker))
        .await
        .expect("a report")
        .json();

    assert_eq!(report["exception"], "laravel::errors::panic::Panic");
    assert!(report["file"].as_str().expect("file").ends_with("tests/common/mod.rs"));
    assert!(report["line"].as_str().is_some_and(|line| line.parse::<u32>().is_ok()));
}

#[laravel::test(app = common::create)]
async fn leaves_expected_outcomes_unreported(app: Application) {
    app.get("/missing").await.assert_not_found();

    assert!(common::nothing_received(|captured| captured.json()["code"] == 404).await);
}

#[laravel::test(app = common::create_in_production_only)]
async fn stays_quiet_in_an_environment_that_does_not_report(app: Application) {
    let marker = uuid::v4();

    app.get(format!("/failing/{marker}")).await.assert_server_error();

    assert!(common::nothing_received(common::report_with_message(&marker)).await);
}

#[laravel::test(app = common::create)]
async fn the_test_command_shows_that_the_error_arrived(app: Application) {
    app.command("rocketeers:test")
        .await
        .assert_successful()
        .assert_error_output_contains("Rocketeers received the test error (HTTP 200");

    assert!(
        common::received(|captured| captured.json()["exception"] == "rocketeers::TestError")
            .await
            .is_some()
    );
}
