//! NexusForge Studio 데스크톱 앱.
//! 웹 버전과 같은 Rust 서버를 앱 안에서 임의의 로컬 포트로 띄우고, 창에서 그 주소를 연다.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use nexus_server::AppConfig;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// 콘텐츠(SOP·스킬·프리셋·harness.toml) 폴더와 Studio 정적 파일 폴더를 찾는다.
/// 설치본은 리소스 폴더, 개발 중에는 저장소 루트를 쓴다. NEXUS_ROOT 로 덮어쓸 수 있다.
fn locate(resource_dir: Option<PathBuf>) -> (PathBuf, PathBuf) {
    if let Some(root) = std::env::var_os("NEXUS_ROOT").map(PathBuf::from) {
        let studio = root.join("studio").join("out");
        return (root, studio);
    }
    if let Some(dir) = resource_dir.filter(|d| d.join("sops").is_dir()) {
        let studio = dir.join("studio");
        return (dir, studio);
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let studio = root.join("studio").join("out");
    (root, studio)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let (root, studio) = locate(app.path().resource_dir().ok());
            let data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data)?;

            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            let cfg = AppConfig { root, data, studio, pace_ms: 650 };
            tauri::async_runtime::spawn(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("로컬 포트를 열 수 없습니다");
                if let Err(e) = nexus_server::serve(listener, cfg).await {
                    eprintln!("서버 오류: {e:#}");
                }
            });

            let url = format!("http://127.0.0.1:{port}").parse().expect("올바른 주소");
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("NexusForge Studio")
                .inner_size(1480.0, 920.0)
                .min_inner_size(1000.0, 640.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("NexusForge 를 시작하지 못했습니다");
}
