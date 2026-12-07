use std::path::PathBuf;

use nexus_server::{serve, AppConfig};

fn env_path(key: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(key).map(PathBuf::from).unwrap_or(default)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = env_path("NEXUS_ROOT", std::env::current_dir()?);
    let cfg = AppConfig {
        data: env_path("NEXUS_DATA", root.join(".nexus")),
        studio: env_path("NEXUS_STUDIO", root.join("studio").join("out")),
        pace_ms: std::env::var("NEXUS_PACE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(650),
        root,
    };
    let port: u16 = std::env::var("PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(4777);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("NexusForge Studio: http://127.0.0.1:{port}");
    serve(listener, cfg).await
}
