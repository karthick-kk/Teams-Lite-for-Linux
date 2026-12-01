use tfl_recorder::api;
use tfl_recorder::state::{AppState, SidecarConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("tfl_recorder=debug,info")
        .init();

    let config = SidecarConfig::default();
    let app_state = AppState::new(config);

    // Bind to OS-assigned port on loopback only
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    // Print port for parent process to read
    println!("PORT={}", addr.port());

    let app = api::router(app_state);
    tracing::info!("tfl-recorder listening on {}", addr);

    axum::serve(listener, app).await?;
    Ok(())
}