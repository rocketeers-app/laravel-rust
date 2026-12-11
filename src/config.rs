//! The package's configuration, read from the same environment variables as `rocketeers-app/laravel`'s
//! `config/rocketeers.php`. Nothing is required: without a token the package stays quiet, so an app
//! that installs it never refuses to start over a missing variable.

use laravel::config::Section;

pub const DEFAULT_API_URL: &str = "https://api.rocketeersapp.com/v1";

pub const DEFAULT_ENVIRONMENT: &str = "production";

#[derive(Debug, Clone, Section)]
pub struct RocketeersConfig {
    /// The environment's API token, which Rocketeers seeds into the env file.
    #[env("ROCKETEERS_API_TOKEN")]
    pub api_token: Option<String>,

    /// Where reports and agent uploads go. Empty means `https://api.rocketeersapp.com/v1`.
    #[env("ROCKETEERS_API_URL")]
    pub api_url: Option<String>,

    /// The `APP_ENV` values that report errors.
    #[env("ROCKETEERS_ENVIRONMENTS", separator = ",", default = vec![DEFAULT_ENVIRONMENT.to_owned()])]
    pub environments: Vec<String>,

    /// Extra key fragments to redact; the built-in list is never replaced.
    #[env("ROCKETEERS_SENSITIVE_FIELDS", separator = ",")]
    pub sensitive_fields: Vec<String>,

    /// Hand errors and outgoing requests to a running `rocketeers:agent`.
    #[env("ROCKETEERS_INGEST", default = true)]
    pub ingest: bool,

    /// `unix:///path.sock` or `tcp://host:port`; the default is a socket in `storage/framework`.
    #[env("ROCKETEERS_INGEST_URI")]
    pub ingest_uri: Option<String>,

    /// Record outgoing HTTP requests while an agent runs.
    #[env("ROCKETEERS_OUTGOING_REQUESTS", default = true)]
    pub outgoing_requests: bool,

    /// The share of requests, jobs and commands whose outgoing requests are recorded, from 0 to 1.
    #[env("ROCKETEERS_OUTGOING_REQUESTS_SAMPLE_RATE", default = 1.0)]
    pub sample_rate: f64,

    /// Signs the queue stats URL the Rocketeers dashboard polls. By convention the environment's id.
    #[env("ROCKETEERS_HORIZON_SECRET")]
    pub horizon_secret: Option<String>,

    /// The dashboard origin allowed to read the queue stats.
    #[env("ROCKETEERS_HORIZON_ORIGIN", default = "https://app.rocketeersapp.com")]
    pub horizon_origin: String,

    /// How long a signed stats URL stays valid, in seconds.
    #[env("ROCKETEERS_HORIZON_TTL", default = 300)]
    pub horizon_ttl: u64,
}

impl RocketeersConfig {
    pub fn token(&self) -> Option<&str> {
        self.api_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
    }

    pub fn base_url(&self) -> String {
        self.api_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(DEFAULT_API_URL)
            .trim_end_matches('/')
            .to_owned()
    }

    pub fn reports_in(&self, environment: &str) -> bool {
        self.environments.iter().any(|reported| reported == environment)
    }

    /// The section as the running application configured it, if the provider registered it.
    pub fn current() -> Option<Self> {
        laravel::context::Context::current()?;

        laravel::config().get::<Self>().cloned()
    }
}
