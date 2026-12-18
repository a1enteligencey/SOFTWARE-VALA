mod agent;
mod app;
mod audit;
mod auth;
mod ayra;
mod db;
mod development;
mod devices;
mod franchise;
mod influencers;
mod operations;
mod panel;
mod portals;
mod security;
mod state;
mod task_runner;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("failed to load .env: {error}").into()),
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ayraai_backend=info,tower_http=info".into()),
        )
        .init();
    let state = state::AppState::from_env().await?;
    tokio::spawn(devices::maintenance_loop(state.db.clone()));
    let app = app::router(state.clone());
    let addr = std::env::var("AYRAAI_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "AYRA AI backend listening");
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let runner = tokio::spawn(task_runner::run(state, shutdown_rx));
    let shutdown = async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    if let Err(error) = runner.await {
        tracing::error!(reason = %error, "task runner exited unexpectedly");
    }
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("SIGTERM handler registration failed");
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result {
                    tracing::error!(reason = %error, "Ctrl-C handler failed");
                }
            }
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(reason = %error, "Ctrl-C handler failed");
    }
}
