//! gRPC test harness: a real server on a fresh Postgres database (from `#[sqlx::test]`),
//! driven only through the generated client, with a clock the test controls.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{
    metadata::MetadataValue, service::interceptor::InterceptedService, transport::Channel, Request,
    Status,
};
use vocab_proto::v1::{vocabulary_review_client::VocabularyReviewClient, RecordEncounterRequest};
use vocab_server::{router, AuthTokens, ManualClock, VocabularyReviewService};

pub const TOKEN: &str = "test-token";

type Authenticate = fn(Request<()>) -> Result<Request<()>, Status>;
pub type Client = VocabularyReviewClient<InterceptedService<Channel, Authenticate>>;

// tonic interceptors must return tonic::Status, so boxing it is not an option.
#[allow(clippy::result_large_err)]
fn authenticate(mut req: Request<()>) -> Result<Request<()>, Status> {
    let value = MetadataValue::try_from(format!("Bearer {TOKEN}")).unwrap();
    req.metadata_mut().insert("authorization", value);
    Ok(req)
}

pub struct TestApp {
    pub client: Client,
    #[allow(dead_code)] // only auth and health tests open their own channels
    pub channel: Channel,
    #[allow(dead_code)] // only tests that depend on time read it
    pub clock: ManualClock,
}

impl TestApp {
    pub async fn start(pool: PgPool) -> Self {
        let clock = ManualClock::new(Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap());
        let service = VocabularyReviewService::new(pool, Arc::new(clock.clone()));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tokens = AuthTokens::parse(TOKEN).unwrap();
        tokio::spawn(
            router(service, tokens)
                .await
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
        let channel = Channel::from_shared(format!("http://{addr}"))
            .unwrap()
            .connect()
            .await
            .unwrap();
        let client =
            VocabularyReviewClient::with_interceptor(channel.clone(), authenticate as Authenticate);
        Self {
            client,
            channel,
            clock,
        }
    }
}

/// A valid encounter for `learner` with `lemma` in French from the "reader" service.
pub fn encounter(learner: &str, lemma: &str) -> RecordEncounterRequest {
    RecordEncounterRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
        surface_form: lemma.into(),
        sentence: None,
        source_service: "reader".into(),
        meanings: vec![],
        request_id: None,
        deliberate: false,
    }
}
