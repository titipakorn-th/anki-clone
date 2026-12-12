use std::{env, sync::Arc};

use vocab_proto::v1::vocabulary_review_server::VocabularyReviewServer;
use vocab_server::{SystemClock, VocabularyReviewService, MIGRATOR};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL must be set")?;
    let addr = env::var("LISTEN_ADDR")
        // Loopback by default: the service has no authentication, so exposing it is an explicit choice.
        .unwrap_or_else(|_| "127.0.0.1:50051".into())
        .parse()?;

    let pool = sqlx::PgPool::connect(&database_url).await?;
    MIGRATOR.run(&pool).await?;

    let service = VocabularyReviewService::new(pool, Arc::new(SystemClock));
    tonic::transport::Server::builder()
        .add_service(VocabularyReviewServer::new(service))
        .serve(addr)
        .await?;
    Ok(())
}
