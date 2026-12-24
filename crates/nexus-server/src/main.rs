use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use nexus_server::{build_all, run, AppConfig, Built};

/// 끝낼 때 공개 리스너가 닫히기를 기다리는 최대 시간. 열린 연결이 남아 있어도 그 뒤에는 끝낸다.
const PUBLIC_CLOSE_WAIT: Duration = Duration::from_secs(5);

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
    // 인자가 없으면 지금처럼 서버를 띄운다. 하위 명령(sops, engines, run, remote)은 로컬 API 의 클라이언트로 돈다.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match nexus_server::cli::parse(&args) {
        Ok(nexus_server::cli::Command::Serve) => {}
        Ok(command) => std::process::exit(nexus_server::cli::execute(command, cfg, port).await),
        Err(reason) => {
            eprintln!("{reason}\n\n{}", nexus_server::cli::HELP);
            std::process::exit(nexus_server::cli::USAGE);
        }
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("NexusForge Studio: http://127.0.0.1:{port}");
    let Built { local, public, control, remote_error } = build_all(cfg, None)?;
    if let Some(reason) = remote_error {
        println!("원격 접속을 열지 못했습니다: {reason}");
    }
    // 원격 창구는 로컬 서버와 따로 뜬다. 열지 못해도 로컬 서버는 그대로 쓴다.
    let mut public_server = None;
    if let Some((router, addr)) = public {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                if let Some(gate) = control.remote_gate() {
                    println!("원격 접속: {}", gate.config().resource());
                }
                // 접속 주소별 한도가 소켓 주소를 알아야 한다.
                let service = router.into_make_service_with_connect_info::<SocketAddr>();
                let closing = control.closing();
                public_server = Some(tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, service).with_graceful_shutdown(closing).await {
                        println!("원격 접속이 멈췄습니다: {e}");
                    }
                }));
            }
            Err(e) => println!("원격 접속을 열지 못했습니다: {addr} 에 연결할 수 없습니다({e})"),
        }
    }
    // Ctrl+C 로 끄면 공개 리스너를 닫고, 진행 중인 실행을 멈춤으로 남기고 컨테이너를 정리한 뒤에 끝낸다.
    // 이벤트 연결은 스스로 끝나지 않으므로 기다리지 않는다.
    tokio::select! {
        result = run(listener, local) => result?,
        _ = tokio::signal::ctrl_c() => {
            println!("진행 중인 실행을 정리하고 끝냅니다…");
            control.shutdown().await;
            if let Some(server) = public_server {
                let _ = tokio::time::timeout(PUBLIC_CLOSE_WAIT, server).await;
            }
        }
    }
    Ok(())
}
