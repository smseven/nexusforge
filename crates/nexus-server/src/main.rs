use std::path::PathBuf;

use nexus_server::{build, run, AppConfig};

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
    let (router, control) = build(cfg, None);
    // Ctrl+C 로 끄면 진행 중인 실행을 멈춤으로 남기고 컨테이너를 정리한 뒤에 끝낸다. 이벤트 연결은 스스로 끝나지 않으므로 기다리지 않는다.
    tokio::select! {
        result = run(listener, router) => result?,
        _ = tokio::signal::ctrl_c() => {
            println!("진행 중인 실행을 정리하고 끝냅니다…");
            control.shutdown().await;
        }
    }
    Ok(())
}
