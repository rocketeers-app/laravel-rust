//! How the uploader posts a batch: started without waiting, collected when done, so two uploads run
//! at once while the agent keeps taking frames. The reqwest transport runs each post as a task and
//! hands its outcome back through a channel; tests swap in a transport that answers on command.

use std::time::Duration;

use laravel::http::client::reqwest;
use tokio::sync::mpsc;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_RESPONSE_BYTES: usize = 2048;

/// The outcome of one post: status 0 means no response, with `error` saying why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub id: String,
    pub status: u16,
    pub retry_after: Option<String>,
    pub error: Option<String>,
    pub body: String,
}

pub trait Transport: Send {
    fn post(&mut self, id: String, url: String, headers: Vec<(String, String)>, body: Vec<u8>);

    /// The outcomes of posts that finished since the last call.
    fn poll(&mut self) -> Vec<Outcome>;
}

pub struct ReqwestTransport {
    client: reqwest::Client,
    sender: mpsc::UnboundedSender<Outcome>,
    receiver: mpsc::UnboundedReceiver<Outcome>,
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .build()
            .unwrap_or_default();

        Self {
            client,
            sender,
            receiver,
        }
    }
}

impl Transport for ReqwestTransport {
    fn post(&mut self, id: String, url: String, headers: Vec<(String, String)>, body: Vec<u8>) {
        let mut request = self.client.post(url).body(body);

        for (name, value) in headers {
            request = request.header(name, value);
        }

        let sender = self.sender.clone();

        tokio::spawn(async move {
            let outcome = match request.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let retry_after = response
                        .headers()
                        .get("retry-after")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    let body = response.bytes().await.map(|bytes| bytes.to_vec()).unwrap_or_default();
                    let body = String::from_utf8_lossy(&body[..body.len().min(MAX_RESPONSE_BYTES)]).into_owned();

                    Outcome {
                        id,
                        status,
                        retry_after,
                        error: None,
                        body,
                    }
                }
                Err(error) => Outcome {
                    id,
                    status: 0,
                    retry_after: None,
                    error: Some(error.to_string()),
                    body: String::new(),
                },
            };

            sender.send(outcome).ok();
        });
    }

    fn poll(&mut self) -> Vec<Outcome> {
        let mut outcomes = Vec::new();

        while let Ok(outcome) = self.receiver.try_recv() {
            outcomes.push(outcome);
        }

        outcomes
    }
}
