use tonic::transport::{server::Router, Server};
use vocab_proto::v1::vocabulary_review_server::VocabularyReviewServer;

use crate::{AuthTokens, VocabularyReviewService};

/// The full gRPC surface: the vocabulary review service behind bearer-token auth, plus the
/// standard gRPC health service, which stays unauthenticated so orchestrators can probe it.
pub async fn router(service: VocabularyReviewService, tokens: AuthTokens) -> Router {
    let (mut health, health_service) = tonic_health::server::health_reporter();
    health
        .set_serving::<VocabularyReviewServer<VocabularyReviewService>>()
        .await;

    let vocab = VocabularyReviewServer::with_interceptor(service, move |req| tokens.check(req));
    Server::builder()
        .trace_fn(|req| tracing::info_span!("grpc", method = %req.uri().path()))
        .add_service(health_service)
        .add_service(vocab)
}
