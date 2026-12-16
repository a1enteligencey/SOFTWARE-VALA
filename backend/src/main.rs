mod app;
mod auth;
mod db;
mod development;
mod ayra;
mod agent;
mod panel;
mod state;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("failed to load .env: {error}").into()),
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "ayraai_backend=info,tower_http=info".into()))
        .init();
    let state = state::AppState::from_env().await?;
    let app = app::router(state);
    let addr = std::env::var("AYRAAI_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "AYRA AI backend listening");
    axum::serve(listener, app).await?;
    Ok(())
}
