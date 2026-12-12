//! gRPC test harness: a real server on a fresh Postgres database (from `#[sqlx::test]`),
//! driven only through the generated client, with a clock the test controls.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::{Channel, Server};
use vocab_proto::v1::{
    vocabulary_review_client::VocabularyReviewClient,
    vocabulary_review_server::VocabularyReviewServer, RecordEncounterRequest,
};
use vocab_server::{ManualClock, VocabularyReviewService};

pub struct TestApp {
    pub client: VocabularyReviewClient<Channel>,
    #[allow(dead_code)] // no #2 behaviour depends on time; later tickets' tests drive it
    pub clock: ManualClock,
}

impl TestApp {
    pub async fn start(pool: PgPool) -> Self {
        let clock = ManualClock::new(Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap());
        let service = VocabularyReviewService::new(pool, Arc::new(clock.clone()));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(
            Server::builder()
                .add_service(VocabularyReviewServer::new(service))
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
        let client = VocabularyReviewClient::connect(format!("http://{addr}"))
            .await
            .unwrap();
        Self { client, clock }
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
