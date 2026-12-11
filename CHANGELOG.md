# Changelog

All notable changes to `rocketeers-laravel-rust` will be documented in this file

## 0.1.1 - 2026-12-11

- Link the crate to its repository, rocketeers-app/laravel-rust

## 0.1.0 - 2026-12-11

- First release, for Laravel for Rust 0.3
- Report errors to Rocketeers with the same payload as `rocketeers-app/laravel`: exception, message, file and line, a trace with code snippets, the request (method, url, query, headers, cookies, session, ip, user agent), the logged-in user, the command and the failed job; redacted with the same rules before they leave the app
- Add the Rocketeers agent, `./bin/app rocketeers:agent`: a local daemon that takes errors and outgoing requests over a unix socket in `storage/framework` (or `ROCKETEERS_INGEST_URI`) and uploads them gzipped in batches to `/v1/ingest`, with the same frames, replies, limits, backoff and pause rules as the PHP agent
- Hand errors to the agent when it runs, and post them directly when it does not or does not accept them; both ways carry the same `report_id`, so an error is stored once
- Record the outgoing requests of Laravel for Rust's HTTP client while the agent runs: method, host, masked path, status, duration and execution, never headers, bodies or query strings; sampled through `ROCKETEERS_OUTGOING_REQUESTS_SAMPLE_RATE`
- Add `rocketeers::without_recording(..)` to keep the requests sent inside it out of the recording
- Add `./bin/app rocketeers:test`, which posts a test error and shows whether it arrived, or hands it to the agent with `--agent`
