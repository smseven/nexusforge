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

/// 오류에 무엇을 하다 실패했는지를 붙인다. 사용자가 보는 글이다.
fn while_doing<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> Result<T, String> {
    result.map_err(|e| format!("{what}\n\n{e}"))
}

/// 창을 띄우지 못했을 때 오류를 네이티브 대화 상자로 보여 준다. 배포용 Windows 빌드에는 콘솔이 없어,
/// 표준 오류로만 내보내면 앱이 말없이 꺼진 것처럼 보인다. 확인을 누를 때까지 기다린다.
fn show_fatal(text: &str) {
    eprintln!("{text}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("NexusForge 를 시작하지 못했습니다")
        .set_description(text)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// 앱 안의 서버가 멈췄을 때 알리고 앱을 끝낸다. 서버 없이는 창이 빈 화면이거나 아무 일도 하지 못한다.
fn server_failed(app: &AppHandle, reason: String) {
    eprintln!("서버 오류: {reason}");
    let after = app.clone();
    app.dialog()
        .message(format!("앱 안의 서버가 멈춰 NexusForge 를 끝냅니다. 진행 중이던 작업은 다음에 켰을 때 이어서 할 수 있습니다.\n\n{reason}"))
        .title("NexusForge 서버가 멈췄습니다")
        .kind(MessageDialogKind::Error)
        .show(move |_| after.exit(1));
}

/// 예상하지 못한 오류(panic)를 데이터 폴더의 `desktop-errors.log` 에 남긴다. 콘솔이 없는 빌드에서도 흔적이 남는다.
/// 백그라운드 작업의 panic 은 앱을 끝내지 않으므로 창을 띄우지는 않는다. 원래의 출력도 그대로 한다.
fn log_panics(data: &std::path::Path) {
    let log = data.join("desktop-errors.log");
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let _ = writeln!(file, "[{at}] {info}");
        }
        before(info);
    }));
}

/// 끝낼 때 정리(진행 중인 일 멈추기, 미리보기와 컨테이너 정리)를 기다리는 최대 시간. 서버는 멈추기를 15초까지 기다리고
/// 그 뒤에 컨테이너를 치운다. Docker 가 답하지 않아 그보다 오래 걸리면 기다리지 않고 끝낸다.
const QUIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(40);

/// 끝내는 동안 창에 덮어 보여 줄 안내. 고정한 글이고, 페이지에서 받은 값은 넣지 않는다.
const QUITTING_OVERLAY: &str = r#"(() => {
  if (document.getElementById('nexus-quitting')) return;
  const cover = document.createElement('div');
  cover.id = 'nexus-quitting';
  cover.setAttribute('role', 'alert');
  cover.style.cssText = 'position:fixed;inset:0;z-index:2147483647;display:flex;flex-direction:column;gap:10px;align-items:center;justify-content:center;background:rgba(15,17,21,.86);color:#fff;font:600 18px system-ui,sans-serif;text-align:center;padding:24px';
  const title = document.createElement('div');
  title.textContent = 'NexusForge 를 끝내는 중입니다';
  const note = document.createElement('div');
  note.style.cssText = 'font-weight:400;font-size:14px;opacity:.85';
  note.textContent = '진행 중인 작업을 멈춤으로 저장하고 컨테이너를 정리하고 있습니다. 끝나면 창이 닫힙니다.';
  cover.append(title, note);
  document.body.append(cover);
})();"#;

/// 끝내는 중임을 창에 보여 준다: 제목을 바꾸고 화면을 안내로 덮는다. 정리가 몇 초에서 수십 초 걸릴 수 있어,
/// 아무 표시가 없으면 닫기가 먹지 않은 것처럼 보인다. 보여 주지 못해도 끝내기는 이어 간다.
fn show_quitting(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.set_title("NexusForge Studio · 끝내는 중…");
        let _ = window.eval(QUITTING_OVERLAY);
    }
}

/// 진행 중인 일을 멈추고 컨테이너를 정리한 뒤 앱을 끝낸다. 그동안 창에 끝내는 중임을 보여 주고,
/// 정리가 [`QUIT_LIMIT`] 안에 끝나지 않으면 그 사실을 알린 뒤 끝낸다(창을 끝없이 붙잡지 않는다).
fn quit(app: AppHandle, control: Control) {
    show_quitting(&app);
    tauri::async_runtime::spawn(async move {
        if tokio::time::timeout(QUIT_LIMIT, control.shutdown()).await.is_ok() {
            return app.exit(0);
        }
        eprintln!("정리를 {}초 안에 끝내지 못해 그대로 끝냅니다", QUIT_LIMIT.as_secs());
        let after = app.clone();
        app.dialog()
            .message(format!(
                "정리를 {}초 안에 끝내지 못했습니다(Docker 가 답하지 않을 수 있습니다). 작업은 멈춤으로 저장되어 다음에 이어서 할 수 있습니다. \
남은 샌드박스 컨테이너는 마지막 명령 뒤 10분쯤 지나면 스스로 끝납니다.",
                QUIT_LIMIT.as_secs()
            ))
            .title("NexusForge 를 끝냅니다")
            .kind(MessageDialogKind::Warning)
            .show(move |_| after.exit(0));
    });
}

/// 앱을 시작한다: 콘텐츠와 데이터 폴더를 정하고, 서버를 로컬 포트에 띄우고, 창을 연다.
/// 실패하면 사용자가 읽을 이유를 돌려준다.
fn start(app: &mut tauri::App) -> Result<(), String> {
    let (bundled, studio, installed) = locate(app.path().resource_dir().ok());
    let data = while_doing(app.path().app_data_dir(), "데이터 폴더의 자리를 알 수 없습니다.")?;
    while_doing(std::fs::create_dir_all(&data), &format!("데이터 폴더를 만들 수 없습니다: {}", data.display()))?;
    log_panics(&data);
    // 설치 폴더는 읽기 전용이거나 업데이트 때 바뀐다. 승인한 개선 제안(스킬, harness.toml)이 사라지지 않게
    // 콘텐츠는 사용자 데이터 폴더에 옮겨 두고 그것을 읽고 쓴다.
    let root = if installed {
        let content = data.join("content");
        while_doing(
            nexus_core::content::sync_bundled(&bundled, &content),
            &format!("앱에 든 콘텐츠(SOP, 스킬, 설정)를 데이터 폴더로 옮기지 못했습니다: {}", content.display()),
        )?;
        content
    } else {
        bundled
    };

    // 늘 같은 포트를 쓴다. 창이 기억하는 설정(테마, 참조 문서 폴더, 브리프 초안)은 주소별로 저장되므로,
    // 포트가 바뀌면 앱을 켤 때마다 잊는다. 그 포트를 다른 프로그램이 쓰고 있을 때만 빈 포트로 넘어간다.
    let listener = while_doing(
        std::net::TcpListener::bind(("127.0.0.1", DESKTOP_PORT)).or_else(|_| std::net::TcpListener::bind("127.0.0.1:0")),
        "이 PC 에서 로컬 포트(127.0.0.1)를 열 수 없습니다. 보안 프로그램이 막고 있는지 확인하세요.",
    )?;
    let port = while_doing(
        listener.set_nonblocking(true).and_then(|()| listener.local_addr()),
        "로컬 포트를 준비하지 못했습니다.",
    )?
    .port();
    let cfg = AppConfig { root, data, studio, pace_ms: 650 };
    let handle = app.handle().clone();
    let (router, control) = nexus_server::build(cfg, Some(Arc::new(move |notice| notify(&handle, &notice))));
    let serving = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(e) => return server_failed(&serving, format!("로컬 포트를 열 수 없습니다: {e}")),
        };
        if let Err(e) = nexus_server::run(listener, router).await {
            server_failed(&serving, format!("{e:#}"));
        }
    });

    let url = while_doing(format!("http://127.0.0.1:{port}").parse(), "앱의 주소를 만들지 못했습니다.")?;
    let window = while_doing(
        WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
            .title("NexusForge Studio")
            .inner_size(1480.0, 920.0)
            .min_inner_size(1000.0, 640.0)
            .build(),
        "창을 만들지 못했습니다. Windows 에서는 WebView2 런타임이 설치돼 있어야 합니다.",
    )?;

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
}

fn main() {
    let started = tauri::Builder::default()
        // 가장 먼저 등록해야 한다. 앱을 또 켜면 새로 뜨지 않고 이미 떠 있는 창을 앞으로 가져온다
        // (두 프로세스가 같은 데이터 폴더에 함께 쓰지 않게 한다).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| focus(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // tauri 는 여기서 돌려준 오류를 창 없이 panic 으로 끝낸다. 콘솔이 없는 빌드에서는 말없이 꺼진 것처럼 보이므로,
            // 이유를 대화 상자로 보여 준 뒤 끝낸다.
            if let Err(reason) = start(app) {
                show_fatal(&reason);
                std::process::exit(1);
            }
            Ok(())
        })
        .run(tauri::generate_context!());
    // 앱을 띄우는 것 자체가 실패해도(시작 단계 밖의 오류) 말없이 꺼지지 않게 한다.
    if let Err(e) = started {
        show_fatal(&e.to_string());
        std::process::exit(1);
    }
}
