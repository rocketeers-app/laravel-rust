//! Posts a report straight to `POST {api_url}/errors`, as `Rocketeers\Rocketeers::postReport` does,
//! with the same three second timeout. It uses reqwest directly rather than the framework's HTTP
//! client, so the package's own calls never show up among the app's outgoing requests.

use std::sync::OnceLock;
use std::time::Duration;

use laravel::http::client::reqwest;

pub const TIMEOUT: Duration = Duration::from_secs(3);

/// What came back from a direct post: the status, the body, or why there was no response at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Posted {
    pub status: Option<u16>,
    pub body: Option<String>,
    pub error: Option<String>,
}

impl Posted {
    pub fn successful(&self) -> bool {
        self.status.is_some_and(|status| (200..300).contains(&status))
    }
}

pub(crate) fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(TIMEOUT)
            .user_agent(concat!("rocketeers-laravel-rust/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    })
}

pub async fn post_report(base_url: &str, token: &str, json: String) -> Posted {
    let response = http()
        .post(format!("{base_url}/errors"))
        .timeout(TIMEOUT)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(json)
        .send()
        .await;

    match response {
        Ok(response) => {
            let status = response.status().as_u16();

            Posted {
                status: Some(status),
                body: response.text().await.ok(),
                error: None,
            }
        }
        Err(error) => Posted {
            status: None,
            body: None,
            error: Some(error.to_string()),
        },
    }
}
