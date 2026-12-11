# Rocketeers for Laravel for Rust

Reports errors and records outgoing HTTP requests of a [Laravel for Rust](https://crates.io/crates/laravel-rust) application to [Rocketeers](https://rocketeersapp.com). It is the Rust counterpart of [`rocketeers-app/laravel`](https://github.com/rocketeers-app/laravel) and speaks the same API, wire format and payloads, so both show up the same way on your dashboard.

## Installation

```toml
[dependencies]
rocketeers-laravel-rust = "0.1"
```

Register the provider in `src/app.rs`. Pass your user model to include the logged-in user in error reports; it must implement `Authenticatable` and `Serialize`, and its `email` and `name` are read from its JSON:

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(rocketeers::RocketeersServiceProvider::new().user::<User>());
    })
```

Then set the token of your environment in `.env`. Rocketeers' Ship adds it for you when it creates the environment:

```dotenv
ROCKETEERS_API_TOKEN=
```

Check the setup:

```bash
./bin/app rocketeers:test
```

## The agent

Run the agent next to your app, under the same supervisor as your queue workers:

```bash
./bin/app rocketeers:agent
```

While it runs, errors and outgoing requests go to the agent over a unix socket in `storage/framework`, and it uploads them in batches in the background. When it does not run, errors are posted directly to Rocketeers and outgoing requests are not recorded: nothing is buffered and nothing is written.

| Option | Default | |
| --- | --- | --- |
| `--listen` | `ROCKETEERS_INGEST_URI` | `unix:///path/to.sock` or `tcp://127.0.0.1:<port>` |
| `--drain` | `5` | Seconds to keep uploading after a stop signal |
| `--max-memory` | `128` | Stop gracefully above this many MB, for the supervisor to restart |
| `--stats` | off | Log upload statistics every minute |

## Outgoing requests

Every request of Laravel for Rust's HTTP client is recorded while the agent runs, including the framework's own clients for mail and Slack: method, host, masked path, status, duration and the request, job or command it belongs to. Headers, bodies and query strings are never recorded. To leave requests out:

```rust
rocketeers::without_recording(client::get("https://example.com/health")).await?;
```

## Configuration

| Variable | Default | |
| --- | --- | --- |
| `ROCKETEERS_API_TOKEN` | | The environment's token |
| `ROCKETEERS_API_URL` | `https://api.rocketeersapp.com/v1` | |
| `ROCKETEERS_ENVIRONMENTS` | `production` | Comma-separated `APP_ENV` values that report |
| `ROCKETEERS_SENSITIVE_FIELDS` | | Extra field names to redact |
| `ROCKETEERS_INGEST` | `true` | Use the agent when it runs |
| `ROCKETEERS_INGEST_URI` | `storage/framework/rocketeers.sock` | Where the app finds the agent |
| `ROCKETEERS_OUTGOING_REQUESTS` | `true` | Record outgoing requests |
| `ROCKETEERS_OUTGOING_REQUESTS_SAMPLE_RATE` | `1.0` | Share of requests, jobs and commands that are recorded |

## Differences from the PHP package

- A job is reported when it fails for the last time, not on every attempt, and without its raw payload.
- Error reports carry the query string as input; request bodies and uploaded files are never read.
- `request_size` and `response_size` of outgoing requests are empty, and a request that got no response has the error `other`, because Laravel for Rust's client does not expose the sizes or the kind of connection failure.
- Requests to S3, SES and SQS bypass the HTTP client and are not recorded.
- A trace shows where the error was created; set `RUST_LIB_BACKTRACE=1` to capture full backtraces, at a cost on every error.
- `exception` is the Rust type name of the error, often `anyhow::Error` or `laravel::error::Message`.

## License

The MIT License (MIT). See [License File](LICENSE.md) for more information.
