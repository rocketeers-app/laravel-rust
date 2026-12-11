//! `rocketeers:test`: sends a test error and shows right away whether it arrived, as the PHP
//! package's command does. By default it posts straight to the API and prints the HTTP status, with
//! the reason and what to check when it did not arrive; `--agent` hands it to a running agent instead,
//! which uploads it later, out of sight.

use laravel::console::{Console, clap, command};
use serde_json::{Value, json};

use crate::config::RocketeersConfig;
use crate::ingest::{client, endpoint};
use crate::report::client::{Posted, post_report};
use crate::support::{redactor::Redactor, time};

pub const MAX_MESSAGE_LENGTH: usize = 300;

/// Send a test error to Rocketeers and show whether it arrived.
#[derive(Debug, clap::Parser)]
#[command(name = "rocketeers:test")]
pub struct TestCommand {
    /// Hand the test error to a running Rocketeers agent instead, which uploads it later, so whether it arrived cannot be shown.
    #[arg(long)]
    agent: bool,

    /// Post the test error straight to the Rocketeers API, which is the default.
    #[arg(long)]
    direct: bool,
}

#[command]
impl TestCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        console.info("Testing Rocketeers error reporting...");

        let Some(config) = laravel::config().get::<RocketeersConfig>().cloned() else {
            console.error(
                "The Rocketeers service provider is not registered. Add it with `with_providers` in src/app.rs.",
            );
            return Ok(1);
        };

        let Some(token) = config.token().map(str::to_owned) else {
            console.error("No Rocketeers API token configured. Set ROCKETEERS_API_TOKEN in your .env file.");
            return Ok(1);
        };

        let environment = laravel::config().app.env.as_str().to_owned();

        if !config.reports_in(&environment) {
            console.warn(format!(
                "Heads up: the current environment \"{environment}\" is not listed in ROCKETEERS_ENVIRONMENTS ({}), so real errors would not be reported here. This test will still send one so you can verify the API token and connectivity.",
                if config.environments.is_empty() { "none".to_owned() } else { config.environments.join(", ") }
            ));
        }

        let agent_running = report_agent(console, &config).await;
        report_outgoing_requests(console, &config, &environment, agent_running);

        let payload = test_payload(&config, &environment);

        if self.agent && agent_running && client::send_error(&config, None, &payload).await {
            console.info("Test error handed to the Rocketeers agent, which uploads it within seconds.");
            console.line("Whether it arrived cannot be shown from here: check your dashboard, or run this command without --agent.");

            return Ok(0);
        }

        let url = format!("{}/errors", config.base_url());
        let posted = post_report(&config.base_url(), &token, payload).await;

        Ok(if report_response(console, &url, &posted) { 0 } else { 1 })
    }
}

fn test_payload(config: &RocketeersConfig, environment: &str) -> String {
    let now = std::time::SystemTime::now();
    let app = laravel::config().app.clone();
    let payload = json!({
        "environment": environment,
        "code": 500,
        "exception": "rocketeers::TestError",
        "message": format!("Rocketeers test error triggered by rocketeers:test at {}", time::iso_seconds(now)),
        "file": file!(),
        "line": line!(),
        "trace": [],
        "url": app.url,
        "datetime": time::php_datetime(now),
        "report_id": crate::support::uuid::v4(),
    });
    let Value::Object(payload) = payload else {
        unreachable!("a json object");
    };

    serde_json::to_string(&Value::Object(
        Redactor::new(&config.sensitive_fields).redact_payload(&payload),
    ))
    .unwrap_or_default()
}

/// Tells from the API's answer to the direct post whether the test error arrived, and if not, why.
fn report_response(console: &mut Console, url: &str, posted: &Posted) -> bool {
    let Some(status) = posted.status else {
        console.error(format!(
            "The test error did not arrive: {url} could not be reached ({}).",
            posted.error.as_deref().unwrap_or("no response")
        ));

        return false;
    };

    if posted.successful() {
        console.info(format!(
            "Rocketeers received the test error (HTTP {status} from {url}). It is on your dashboard now."
        ));

        return true;
    }

    console.error(format!(
        "The test error did not arrive: Rocketeers answered HTTP {status} from {url}."
    ));

    if let Some(message) = message_from(posted.body.as_deref()) {
        console.line(format!("Rocketeers said: {message}"));
    }

    if let Some(hint) = hint_for(status) {
        console.line(hint);
    }

    false
}

pub fn hint_for(status: u16) -> Option<&'static str> {
    match status {
        401 => Some(
            "The API token is not recognised. Check that ROCKETEERS_API_TOKEN holds the token of this environment in Rocketeers.",
        ),
        403 => Some(
            "The API token may not report errors. Use the token of this environment in Rocketeers, not a personal API token.",
        ),
        404 => Some(
            "Nothing takes errors at this address. Check ROCKETEERS_API_URL, or leave it empty to use the default.",
        ),
        429 => Some("Too many requests. Wait a minute and try again."),
        500.. => Some("Something went wrong at Rocketeers. Try again in a moment."),
        _ => None,
    }
}

/// The API answers in JSON with a `message`; anything else, such as a proxy's HTML page, is left out.
pub fn message_from(body: Option<&str>) -> Option<String> {
    let body = body.filter(|body| !body.is_empty())?;
    let decoded: Value = serde_json::from_str(body).ok()?;
    let message = match &decoded {
        Value::Object(fields) => fields
            .get("message")
            .or_else(|| fields.get("error"))
            .and_then(Value::as_str),
        Value::String(text) => Some(text.as_str()),
        _ => None,
    }?
    .trim();

    if message.is_empty() {
        return None;
    }

    if message.chars().count() <= MAX_MESSAGE_LENGTH {
        return Some(message.to_owned());
    }

    Some(format!(
        "{}...",
        message.chars().take(MAX_MESSAGE_LENGTH).collect::<String>().trim_end()
    ))
}

async fn report_agent(console: &mut Console, config: &RocketeersConfig) -> bool {
    if !config.ingest {
        console.line("Rocketeers agent: not used, ingest is disabled (ROCKETEERS_INGEST=false).");
        return false;
    }

    let endpoint = client::endpoint(config);

    if endpoint.too_long() {
        let path = endpoint
            .path()
            .map(|path| path.display().to_string())
            .unwrap_or_default();

        console.warn(format!(
            "Rocketeers agent: the socket path {path} is {} bytes long, more than the {} a unix socket allows. Set ROCKETEERS_INGEST_URI to a shorter unix:// path, or to tcp://127.0.0.1:<port>.",
            path.len(),
            endpoint::MAX_PATH_BYTES
        ));

        return false;
    }

    client::mark_present();

    let Some(version) = client::ping(config)
        .await
        .and_then(|reply| reply.strip_prefix("PONG").map(|version| version.trim().to_owned()))
    else {
        console.line(format!(
            "Rocketeers agent: not running at {}, so errors are sent directly. Start it with `./bin/app rocketeers:agent`.",
            endpoint.uri()
        ));

        return false;
    };

    console.line(format!(
        "Rocketeers agent: running ({}) at {}.",
        if version.is_empty() {
            "unknown version"
        } else {
            &version
        },
        endpoint.uri()
    ));

    true
}

fn report_outgoing_requests(console: &mut Console, config: &RocketeersConfig, environment: &str, agent_running: bool) {
    let reason = if !config.ingest {
        Some("ingest is disabled (ROCKETEERS_INGEST=false)".to_owned())
    } else if !config.outgoing_requests {
        Some("they are switched off (ROCKETEERS_OUTGOING_REQUESTS=false)".to_owned())
    } else if !config.reports_in(environment) {
        Some(format!(
            "the \"{environment}\" environment is not listed in ROCKETEERS_ENVIRONMENTS"
        ))
    } else if !agent_running {
        Some("the Rocketeers agent is not running".to_owned())
    } else if config.sample_rate <= 0.0 {
        Some("the sample rate is 0 (ROCKETEERS_OUTGOING_REQUESTS_SAMPLE_RATE)".to_owned())
    } else {
        None
    };

    match reason {
        Some(reason) => console.line(format!("Outgoing requests: not recorded, because {reason}.")),
        None => console.line(format!(
            "Outgoing requests: recorded for {}% of requests, jobs and commands: method, host, masked path, status and duration, never headers, bodies or query strings.",
            (config.sample_rate.min(1.0) * 10_000.0).round() / 100.0
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_a_json_message_and_cuts_it_off() {
        assert_eq!(
            message_from(Some("{\"message\":\" Unauthenticated. \"}")),
            Some("Unauthenticated.".to_owned())
        );
        assert_eq!(message_from(Some("{\"error\":\"nope\"}")), Some("nope".to_owned()));
        assert_eq!(message_from(Some("<html>Bad gateway</html>")), None);
        assert_eq!(message_from(Some("")), None);
        assert_eq!(
            message_from(Some(&format!("{{\"message\":\"{}\"}}", "x".repeat(400)))).map(|m| m.len()),
            Some(303)
        );
    }

    #[test]
    fn hints_at_the_cause_of_each_refusal() {
        assert!(hint_for(401).is_some_and(|hint| hint.contains("ROCKETEERS_API_TOKEN")));
        assert!(hint_for(503).is_some());
        assert!(hint_for(422).is_none());
    }
}
