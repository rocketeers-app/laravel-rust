//! A minimal host application with the provider installed, and a fake Rocketeers API that records
//! what reaches it. The fake runs on a plain thread, outside every test's runtime, and is shared by
//! all tests of a binary, so each test finds its own reports by a marker of its own.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rocketeers::agent::log::Log;
use rocketeers::agent::server::{Agent, Options};
use rocketeers::ingest::endpoint::Endpoint;
use rocketeers::support::signature;
use tokio::sync::oneshot;

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use rocketeers::RocketeersServiceProvider;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Captured {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Captured {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

static CAPTURED: Mutex<Vec<Captured>> = Mutex::new(Vec::new());

/// The fake API's base URL, as `ROCKETEERS_API_URL` takes it.
pub fn api_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();

    URL.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the fake api");
        let address = listener.local_addr().expect("address");

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || serve(stream));
            }
        });

        format!("http://{address}/v1")
    })
}

fn serve(stream: std::net::TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();

    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();

    loop {
        let mut line = String::new();

        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }

        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }

    let length = headers
        .get("content-length")
        .and_then(|length| length.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok();

    let status = status_for(&headers);

    CAPTURED.lock().expect("captured").push(Captured {
        method,
        path,
        headers,
        body,
    });

    let mut stream = stream;
    let response = format!(
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\"OK\""
    );
    stream.write_all(response.as_bytes()).ok();
}

/// A test makes the API answer with another status by sending a token of the form `status-<code>`.
fn status_for(headers: &HashMap<String, String>) -> u16 {
    headers
        .get("authorization")
        .and_then(|value| value.strip_prefix("Bearer status-"))
        .and_then(|code| code.parse().ok())
        .unwrap_or(200)
}

/// Waits for a request the predicate accepts, for up to five seconds.
pub async fn received(predicate: impl Fn(&Captured) -> bool) -> Option<Captured> {
    for _ in 0..250 {
        if let Some(found) = CAPTURED
            .lock()
            .expect("captured")
            .iter()
            .find(|captured| predicate(captured))
            .cloned()
        {
            return Some(found);
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    None
}

/// Whether no request the predicate accepts arrives within half a second.
pub async fn nothing_received(predicate: impl Fn(&Captured) -> bool) -> bool {
    tokio::time::sleep(Duration::from_millis(500)).await;

    !CAPTURED.lock().expect("captured").iter().any(predicate)
}

pub fn report_with_message(marker: &str) -> impl Fn(&Captured) -> bool + '_ {
    move |captured| {
        captured.path == "/v1/errors"
            && captured.json()["message"]
                .as_str()
                .is_some_and(|message| message.contains(marker))
    }
}

pub fn configure(environments: &str) -> ApplicationBuilder {
    configure_with(environments, [("ROCKETEERS_INGEST", "false".to_owned())])
}

pub fn configure_with<const N: usize>(environments: &str, extra: [(&'static str, String); N]) -> ApplicationBuilder {
    let mut envs = vec![
        ("ROCKETEERS_API_TOKEN", "test-token".to_owned()),
        ("ROCKETEERS_API_URL", api_url().to_owned()),
        ("ROCKETEERS_ENVIRONMENTS", environments.to_owned()),
    ];
    envs.extend(extra);

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(envs)
        .with_providers(|providers| {
            providers.add(RocketeersServiceProvider::new());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get(
                    "/failing/{marker}",
                    async |Params(marker): Params<String>| -> laravel::Result<String> {
                        Err(laravel::Error::msg(format!("handler failed {marker}")))
                    },
                );
                route.get(
                    "/panicking/{marker}",
                    async |Params(marker): Params<String>| -> String {
                        panic!("handler panicked {marker}");
                    },
                );
                route.get("/missing", async || -> laravel::Result<String> {
                    Err(laravel::abort(404))
                });
                route.get(
                    "/calling/{marker}",
                    async |Params(marker): Params<String>| -> laravel::Result<String> {
                        laravel::http::client::get(format!("https://API.Partner.test/orders/{marker}?token=secret"))
                            .await?;

                        Ok("called".to_owned())
                    },
                );
                route.get(
                    "/quietly/{marker}",
                    async |Params(marker): Params<String>| -> laravel::Result<String> {
                        rocketeers::without_recording(laravel::http::client::get(format!(
                            "https://api.partner.test/quiet/{marker}"
                        )))
                        .await?;

                        Ok("called".to_owned())
                    },
                );
            });
        })
}

pub fn create() -> Application {
    configure("testing").create()
}

pub fn create_in_production_only() -> Application {
    configure("production").create()
}

/// A socket path of this test process, short enough for a unix socket.
pub fn socket_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();

    PATH.get_or_init(|| format!("/tmp/rocketeers-test-{}.sock", std::process::id()))
}

pub fn create_with_agent() -> Application {
    configure_with(
        "testing",
        [("ROCKETEERS_INGEST_URI", format!("unix://{}", socket_path()))],
    )
    .create()
}

pub struct Running {
    stop: Option<oneshot::Sender<()>>,
    done: tokio::task::JoinHandle<()>,
}

impl Running {
    pub async fn stop(mut self) {
        self.stop.take().map(|stop| stop.send(()));
        tokio::time::timeout(Duration::from_secs(5), self.done).await.ok();
    }
}

pub async fn start(uri: &str) -> Running {
    let agent = Agent::new(
        Options {
            endpoint: Endpoint::new(uri),
            key: signature::ingest_key("test-token"),
            base_url: api_url().to_owned(),
            token: "test-token".to_owned(),
            version: "0.1.0".to_owned(),
            drain: 2.0,
            stats: false,
            max_memory_bytes: None,
        },
        Log::silent(),
    );
    let listener = agent.listen().await.expect("the agent listens");
    let (stop, stopped) = oneshot::channel();
    let done = tokio::spawn(agent.run(listener, async move {
        stopped.await.ok();
    }));

    Running { stop: Some(stop), done }
}

pub fn lines_of(captured: &Captured) -> Vec<String> {
    let mut body = String::new();
    flate2::read::GzDecoder::new(captured.body.as_slice())
        .read_to_string(&mut body)
        .expect("a gzipped body");

    body.lines().map(str::to_owned).collect()
}

pub fn ingested_with(marker: &str) -> impl Fn(&Captured) -> bool + '_ {
    move |captured| captured.path == "/v1/ingest" && lines_of(captured).iter().any(|line| line.contains(marker))
}
