//! NexusForge Studio 데스크톱 앱.
//! 웹 버전과 같은 Rust 서버를 앱 안에서 로컬 포트로 띄우고, 창에서 그 주소를 연다.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nexus_server::{AppConfig, Control, Notice};
use tauri::{AppHandle, Manager, UserAttentionType, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt as _;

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
const WINDOW: &str = "main";

/// 이미 떠 있는 창을 앞으로 가져온다.
fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// 창을 보고 있지 않을 때만 OS 알림을 띄우고 작업 표시줄을 깜빡인다.
fn notify(app: &AppHandle, notice: &Notice) {
    let window = app.get_webview_window(WINDOW);
    if window.as_ref().is_some_and(|w| w.is_focused().unwrap_or(false)) {
        return;
    }
    let _ = app.notification().builder().title(notice.title).body(&notice.body).show();
    if let Some(window) = window {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

/// 진행 중인 일을 멈추고 컨테이너를 정리한 뒤 앱을 끝낸다.
fn quit(app: AppHandle, control: Control) {
    tauri::async_runtime::spawn(async move {
        control.shutdown().await;
        app.exit(0);
    });
}

fn main() {
    tauri::Builder::default()
        // 가장 먼저 등록해야 한다. 앱을 또 켜면 새로 뜨지 않고 이미 떠 있는 창을 앞으로 가져온다
        // (두 프로세스가 같은 데이터 폴더에 함께 쓰지 않게 한다).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| focus(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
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
            let handle = app.handle().clone();
            let (router, control) = nexus_server::build(cfg, Some(Arc::new(move |notice| notify(&handle, &notice))));
            tauri::async_runtime::spawn(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("로컬 포트를 열 수 없습니다");
                if let Err(e) = nexus_server::run(listener, router).await {
                    eprintln!("서버 오류: {e:#}");
                }
            });

            let url = format!("http://127.0.0.1:{port}").parse().expect("올바른 주소");
            let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
                .title("NexusForge Studio")
                .inner_size(1480.0, 920.0)
                .min_inner_size(1000.0, 640.0)
                .build()?;

            // 창을 닫으면 진행 중인 일이 있는지 먼저 묻고, 멈춤으로 정리한 뒤에 끝낸다.
            let app = app.handle().clone();
            let closing = Arc::new(AtomicBool::new(false));
            window.on_window_event(move |event| {
                let WindowEvent::CloseRequested { api, .. } = event else { return };
                api.prevent_close();
                // 묻는 중이거나 정리하는 중이면 다시 묻지 않는다.
                if closing.swap(true, Ordering::SeqCst) {
                    return;
                }
                let active = control.active();
                if active == 0 {
                    return quit(app.clone(), control.clone());
                }
                let (app_after, control_after, closing_after) = (app.clone(), control.clone(), closing.clone());
                app.dialog()
                    .message(format!(
                        "진행 중인 작업이 {active}개 있습니다. 지금 끝내면 멈춤으로 저장하고, 다음에 켰을 때 이어서 할 수 있습니다."
                    ))
                    .title("NexusForge 를 끝낼까요?")
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom("멈추고 끝내기".into(), "계속 작업".into()))
                    .show(move |confirmed| {
                        if confirmed {
                            quit(app_after, control_after);
                        } else {
                            closing_after.store(false, Ordering::SeqCst);
                        }
                    });
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("NexusForge 를 시작하지 못했습니다");
}
