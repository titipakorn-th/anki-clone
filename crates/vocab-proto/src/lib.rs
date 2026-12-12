//! The gRPC contract of the vocabulary review service and its generated client.
//! Calling services depend on this crate and use `v1::vocabulary_review_client::VocabularyReviewClient`.

pub mod v1 {
    tonic::include_proto!("vocab.v1");
}
