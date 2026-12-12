//! The vocabulary review gRPC service backed by Postgres.
// tonic::Status is the error type of every gRPC handler, so boxing it buys nothing.
#![allow(clippy::result_large_err)]

mod clock;
mod service;

pub use clock::{Clock, ManualClock, SystemClock};
pub use service::VocabularyReviewService;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
