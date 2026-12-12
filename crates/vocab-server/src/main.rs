use std::{env, io::IsTerminal, sync::Arc, time::Duration};

use sqlx::postgres::PgPoolOptions;
use vocab_server::{router, AuthTokens, SystemClock, VocabularyReviewService, MIGRATOR};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let database_url = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL must be set")?;
    let tokens = AuthTokens::parse(&env::var("VOCAB_AUTH_TOKENS").unwrap_or_default())
        .ok_or("VOCAB_AUTH_TOKENS must list at least one bearer token")?;
    let addr = env::var("LISTEN_ADDR")
        // Loopback by default, so exposing the service is an explicit choice.
        .unwrap_or_else(|_| "127.0.0.1:50051".into())
        .parse()?;
    let max_connections = match env::var("DATABASE_MAX_CONNECTIONS") {
        Ok(n) => n
            .parse()
            .map_err(|_| "DATABASE_MAX_CONNECTIONS must be a positive integer")?,
        Err(_) => 10,
    };

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&database_url)
        .await?;
    MIGRATOR.run(&pool).await?;

    let service = VocabularyReviewService::new(pool.clone(), Arc::new(SystemClock));
    tracing::info!(%addr, max_connections, "serving");
    router(service, tokens)
        .await
        .serve_with_shutdown(addr, shutdown_signal())
        .await?;
    pool.close().await;
    tracing::info!("shut down");
    Ok(())
}

/// Resolves on Ctrl-C or SIGTERM; in-flight requests then finish before `serve_with_shutdown` returns.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
    tracing::info!("shutdown signal received");
}
