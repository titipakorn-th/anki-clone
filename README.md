<img src="assets/icon.svg" width="64" height="64" alt="">

# Anki-clone

Created in [T3 Code](https://t3.codes).

## Vocabulary review service

A gRPC service (see `GLOSSARY.md` and `docs/adr/`) in a Cargo workspace:

- `crates/vocab-core`: domain rules, no I/O.
- `crates/vocab-proto`: `vocab/v1/vocab.proto` and the generated client other services depend on.
- `crates/vocab-server`: the `tonic` server, Postgres via `sqlx`, migrations in `migrations/`.

Run the server with `DATABASE_URL=postgres://… cargo run -p vocab-server` (listens on `LISTEN_ADDR`, default `127.0.0.1:50051`). The service has no authentication: only set `LISTEN_ADDR` to a non-loopback address on an isolated network.

Tests run the real server against a fresh Postgres database per test, so they need a Postgres you can create databases in:

```sh
docker run -d -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD=postgres postgres:17-alpine
DATABASE_URL=postgres://postgres:postgres@localhost:55432/postgres cargo test
```
