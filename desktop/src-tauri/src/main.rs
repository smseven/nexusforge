//! NexusForge Studio 데스크톱 앱.
//! 웹 버전과 같은 Rust 서버를 앱 안에서 로컬 포트로 띄우고, 창에서 그 주소를 연다.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use nexus_server::AppConfig;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// 콘텐츠(SOP·스킬·프리셋·harness.toml) 폴더와 Studio 정적 파일 폴더를 찾는다.
/// 설치본은 리소스 폴더, 개발 중에는 저장소 루트를 쓴다. NEXUS_ROOT 로 덮어쓸 수 있다.
/// 세 번째 값은 설치본의 콘텐츠인지다. 설치본이면 사용자 데이터 폴더로 옮겨 쓴다.
fn locate(resource_dir: Option<PathBuf>) -> (PathBuf, PathBuf, bool) {
    if let Some(root) = std::env::var_os("NEXUS_ROOT").map(PathBuf::from) {
        let studio = root.join("studio").join("out");
        return (root, studio, false);
    }
    if let Some(dir) = resource_dir.filter(|d| d.join("sops").is_dir()) {
        let studio = dir.join("studio");
        return (dir, studio, true);
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let studio = root.join("studio").join("out");
    (root, studio, false)
}

/// 데스크톱 앱이 쓰는 로컬 포트. 웹 서버의 기본 포트(4777)와 겹치지 않게 한다.
const DESKTOP_PORT: u16 = 47817;

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let (bundled, studio, installed) = locate(app.path().resource_dir().ok());
            let data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data)?;
            // 설치 폴더는 읽기 전용이거나 업데이트 때 바뀐다. 승인한 개선 제안(스킬, harness.toml)이 사라지지 않게
            // 콘텐츠는 사용자 데이터 폴더에 옮겨 두고 그것을 읽고 쓴다.
            let root = if installed {
                let content = data.join("content");
                nexus_core::content::sync_bundled(&bundled, &content)?;
                content
            } else {
                bundled
            };

            // 늘 같은 포트를 쓴다. 창이 기억하는 설정(테마, 참조 문서 폴더, 브리프 초안)은 주소별로 저장되므로,
            // 포트가 바뀌면 앱을 켤 때마다 잊는다. 그 포트를 다른 프로그램이 쓰고 있을 때만 빈 포트로 넘어간다.
            let listener = std::net::TcpListener::bind(("127.0.0.1", DESKTOP_PORT))
                .or_else(|_| std::net::TcpListener::bind("127.0.0.1:0"))?;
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
