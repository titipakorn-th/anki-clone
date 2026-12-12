mod common;

use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::{metadata::MetadataValue, Code, Request};
use tonic_health::pb::{
    health_check_response::ServingStatus, health_client::HealthClient, HealthCheckRequest,
};
use vocab_proto::v1::vocabulary_review_client::VocabularyReviewClient;

#[sqlx::test(migrator = "vocab_server::MIGRATOR")]
async fn a_call_with_a_valid_token_succeeds(pool: PgPool) {
    let mut app = TestApp::start(pool).await;

    app.client
        .record_encounter(encounter("u1", "run"))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "vocab_server::MIGRATOR")]
async fn a_call_without_a_token_is_unauthenticated(pool: PgPool) {
    let app = TestApp::start(pool).await;
    let mut anonymous = VocabularyReviewClient::new(app.channel.clone());

    let err = anonymous
        .record_encounter(encounter("u1", "run"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::Unauthenticated);
}

#[sqlx::test(migrator = "vocab_server::MIGRATOR")]
async fn a_call_with_a_wrong_token_is_unauthenticated(pool: PgPool) {
    let app = TestApp::start(pool).await;
    let mut client = VocabularyReviewClient::new(app.channel.clone());

    let mut req = Request::new(encounter("u1", "run"));
    req.metadata_mut().insert(
        "authorization",
        MetadataValue::from_static("Bearer not-the-token"),
    );
    let err = client.record_encounter(req).await.unwrap_err();
    assert_eq!(err.code(), Code::Unauthenticated);
}

#[sqlx::test(migrator = "vocab_server::MIGRATOR")]
async fn the_health_check_reports_serving_without_a_token(pool: PgPool) {
    let app = TestApp::start(pool).await;
    let mut health = HealthClient::new(app.channel.clone());

    let status = health
        .check(HealthCheckRequest {
            service: "vocab.v1.VocabularyReview".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .status;
    assert_eq!(status, ServingStatus::Serving as i32);
}
