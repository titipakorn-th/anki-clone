<img src="assets/icon.svg" width="64" height="64" alt="">

# Anki-clone

Created in [T3 Code](https://t3.codes).

## Vocabulary review service

A gRPC service (see `GLOSSARY.md` and `docs/adr/`) in a Cargo workspace:

- `crates/vocab-core`: domain rules, no I/O.
- `crates/vocab-proto`: `vocab/v1/vocab.proto` and the generated client other services depend on.
- `crates/vocab-server`: the `tonic` server, Postgres via `sqlx`, migrations in `migrations/`.

### Running it

The server applies its database migrations on start, then serves gRPC. Configure it with environment variables:

| Variable | Required | Meaning |
|---|---|---|
| `DATABASE_URL` | yes | Postgres connection string. |
| `VOCAB_AUTH_TOKENS` | yes | Comma-separated bearer tokens that calling services may present. List two during a rotation. The server refuses to start without one. |
| `LISTEN_ADDR` | no | Address to listen on. Default `127.0.0.1:50051`; the container image sets `0.0.0.0:50051`. |
| `DATABASE_MAX_CONNECTIONS` | no | Connection pool size. Default `10`. |
| `RUST_LOG` | no | Log filter, such as `info` or `vocab_server=debug`. Default `info`. |

```sh
docker run -e DATABASE_URL=postgres://… -e VOCAB_AUTH_TOKENS=… -p 50051:50051 \
  ghcr.io/titipakorn-th/anki-clone/vocab-server:0.1.0
```

On SIGTERM the server stops accepting connections and finishes in-flight requests before it exits. The standard gRPC health service (`grpc.health.v1.Health`) answers without a token, so orchestrators can probe it (for example a Kubernetes `grpc` probe on port 50051). Tokens travel in plain text unless you terminate TLS in front of the service, so run it on a private network or behind a TLS-terminating proxy or service mesh.

### Calling it from another service

Depend on the client crate at a release tag, never on `main`:

```toml
vocab-proto = { git = "https://github.com/titipakorn-th/anki-clone", tag = "v0.1.0" }
```

Send the token as a bearer token on every call:

```rust
use tonic::{metadata::MetadataValue, transport::Channel, Request};
use vocab_proto::v1::vocabulary_review_client::VocabularyReviewClient;

let token: MetadataValue<_> = format!("Bearer {}", std::env::var("VOCAB_TOKEN")?).parse()?;
let channel = Channel::from_static("http://vocab:50051").connect().await?;
let mut vocab = VocabularyReviewClient::with_interceptor(channel, move |mut req: Request<()>| {
    req.metadata_mut().insert("authorization", token.clone());
    Ok(req)
});
```

### Releasing

CI runs formatting, clippy and the tests on every pull request and push to `main`, and checks that the image builds. Pushing a `v*` tag also publishes the image to `ghcr.io/titipakorn-th/anki-clone/vocab-server:<version>`.

### Testing

Tests run the real server against a fresh Postgres database per test, so they need a Postgres you can create databases in:

```sh
docker run -d -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD=postgres postgres:17-alpine
DATABASE_URL=postgres://postgres:postgres@localhost:55432/postgres cargo test
```
