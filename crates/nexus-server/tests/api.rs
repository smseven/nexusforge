//! 서버 경계 테스트: 누가 로컬 API 를 부를 수 있는지, 작업 폴더 파일 조회가 폴더 밖으로 나가지 않는지.

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use nexus_server::{router, AppConfig};
use tower::ServiceExt as _;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn app(name: &str) -> (axum::Router, PathBuf) {
    let data = std::env::temp_dir().join(format!("nexus-server-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let cfg = AppConfig { root: root(), data: data.clone(), studio: data.join("studio"), pace_ms: 0 };
    (router(cfg), data)
}

fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    builder.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap()
}

async fn status(app: &axum::Router, req: Request<Body>) -> StatusCode {
    app.clone().oneshot(req).await.unwrap().status()
}

async fn json(app: &axum::Router, req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

#[tokio::test]
async fn only_this_pc_and_this_page_may_call_the_api() {
    let (app, _) = app("guard");
    let local = [("host", "127.0.0.1:4777")];
    assert_eq!(status(&app, request("GET", "/api/bootstrap", &local, None)).await, StatusCode::OK);
    assert_eq!(status(&app, request("GET", "/api/bootstrap", &[("host", "localhost:4777")], None)).await, StatusCode::OK);
    assert_eq!(status(&app, request("GET", "/api/bootstrap", &[("host", "[::1]:4777")], None)).await, StatusCode::OK);

    // 다른 사이트의 도메인이 127.0.0.1 을 가리키게 해 부르는 요청(DNS rebinding)과 잘못된 Host 문법
    for host in ["evil.example:4777", "evil.example", "127.0.0.1.evil.example:4777", "localhost.evil.example", "[::1]evil.example", "127.0.0.1:"] {
        assert_eq!(status(&app, request("GET", "/api/bootstrap", &[("host", host)], None)).await, StatusCode::FORBIDDEN, "{host}");
    }
    assert_eq!(status(&app, request("GET", "/api/bootstrap", &[], None)).await, StatusCode::FORBIDDEN);

    // 다른 웹사이트가 보내는 본문 없는 POST(CSRF). 실행이 없어도 404 가 아니라 403 이어야 한다.
    let cross = [("host", "127.0.0.1:4777"), ("origin", "https://evil.example")];
    for path in ["/api/runs/x/stop", "/api/runs/x/resume", "/api/chat/x/stop", "/api/memory/x/delete", "/api/runs/x/delete"] {
        assert_eq!(status(&app, request("POST", path, &cross, None)).await, StatusCode::FORBIDDEN, "{path}");
    }
    let other_port = [("host", "127.0.0.1:4777"), ("origin", "http://127.0.0.1:8080")];
    assert_eq!(status(&app, request("POST", "/api/runs/x/stop", &other_port, None)).await, StatusCode::FORBIDDEN);
    let fetch_site = [("host", "127.0.0.1:4777"), ("sec-fetch-site", "cross-site")];
    assert_eq!(status(&app, request("POST", "/api/runs/x/stop", &fetch_site, None)).await, StatusCode::FORBIDDEN);

    // 이 서버가 내준 화면과 개발용 Studio 는 부를 수 있다(없는 실행이라 404).
    let same = [("host", "127.0.0.1:4777"), ("origin", "http://127.0.0.1:4777")];
    assert_eq!(status(&app, request("POST", "/api/runs/x/stop", &same, None)).await, StatusCode::NOT_FOUND);
    let dev = [("host", "127.0.0.1:4777"), ("origin", "http://localhost:3000")];
    assert_eq!(status(&app, request("POST", "/api/runs/x/stop", &dev, None)).await, StatusCode::NOT_FOUND);
    // 브라우저가 아닌 호출(검증 스크립트)은 Origin 이 없다.
    assert_eq!(status(&app, request("POST", "/api/runs/x/stop", &local, None)).await, StatusCode::NOT_FOUND);
}

/// 작업 폴더에 에이전트가 만들었을 수 있는 git 저장소(맨 위나 깊은 곳의 `.git`)가 있으면 VS Code 로 열지 않고 409 와
/// 그 자리를 돌려준다. 사람의 확인(`confirmRepositories`)이 있어야 연다(여기서는 실제로 열지 않으므로 보내지 않는다).
/// Studio 의 페이지(HTML)는 실행할 수 있는 스크립트를 묶는 정책과 함께 나간다: 서버의 파일과 그 페이지에 든 인라인
/// 스크립트(해시)만 허용한다. 없는 경로에 돌려주는 페이지도 같고, 스크립트 파일과 API 응답에는 붙지 않는다.
#[tokio::test]
async fn studio_pages_carry_a_policy_that_pins_their_scripts() {
    let (app, data) = app("csp");
    let studio = data.join("studio");
    std::fs::create_dir_all(studio.join("_next")).unwrap();
    let page = "<!doctype html><html><head><script>self.theme=1</script><script src=\"/_next/a.js\"></script></head><body></body></html>";
    std::fs::write(studio.join("index.html"), page).unwrap();
    std::fs::write(studio.join("_next/a.js"), "self.loaded=1").unwrap();
    let get = |uri: &str| request("GET", uri, &[("host", "127.0.0.1:4777")], None);

    for uri in ["/", "/index.html", "/no/such/page"] {
        let response = app.clone().oneshot(get(uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let policy = response.headers().get("content-security-policy").unwrap_or_else(|| panic!("{uri}: 정책이 없다")).to_str().unwrap().to_string();
        let script = policy.split(';').find(|d| d.trim_start().starts_with("script-src")).unwrap().to_string();
        // sha256("self.theme=1") 을 base64 로 적은 것
        assert!(script.contains("'self' 'sha256-"), "{uri}: {script}");
        assert!(!script.contains("unsafe-inline") && !script.contains("unsafe-eval"), "{uri}: {script}");
        assert!(policy.contains("connect-src 'self'") && policy.contains("frame-ancestors 'none'") && policy.contains("object-src 'none'"), "{uri}: {policy}");
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(body, page, "{uri}: 페이지 내용은 그대로다");
    }
    for uri in ["/_next/a.js", "/api/bootstrap"] {
        let response = app.clone().oneshot(get(uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert!(response.headers().get("content-security-policy").is_none(), "{uri}");
    }
}

#[tokio::test]
async fn opening_in_the_editor_stops_at_repositories_an_agent_could_have_made() {
    let (app, _) = app("open-editor");
    let local = [("host", "127.0.0.1:4777")];
    let body = r#"{"sopId":"fullstack-feature","goal":"편집기로 열기"}"#;
    let (code, started) = json(&app, request("POST", "/api/runs", &local, Some(body))).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = started["runId"].as_str().unwrap().to_string();
    let _ = status(&app, request("POST", &format!("/api/runs/{id}/stop"), &local, None)).await;
    let workspace: PathBuf = {
        let (_, files) = json(&app, request("GET", &format!("/api/runs/{id}/files"), &local, None)).await;
        PathBuf::from(files["workspace"].as_str().unwrap())
    };
    std::fs::create_dir_all(workspace.join("vendor/lib/.git")).unwrap();
    std::fs::write(workspace.join(".git"), "gitdir: ../elsewhere\n").unwrap();

    let open = request("POST", &format!("/api/runs/{id}/open"), &local, Some(r#"{"with":"editor"}"#));
    let (code, reply) = json(&app, open).await;
    assert_eq!(code, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["repositories"], serde_json::json!([".git", "vendor/lib/.git"]), "{reply}");
    assert_eq!(reply["total"], 2);
    assert!(reply["error"].as_str().unwrap().contains("VS Code"), "{reply}");
    // 확인 표시가 거짓이면 확인하지 않은 것과 같다.
    let open = request("POST", &format!("/api/runs/{id}/open"), &local, Some(r#"{"with":"editor","confirmRepositories":false}"#));
    assert_eq!(status(&app, open).await, StatusCode::CONFLICT);
}

#[tokio::test]
async fn workspace_file_api_stays_inside_the_workspace() {
    let (app, data) = app("files");
    let local = [("host", "127.0.0.1:4777")];
    let body = r#"{"sopId":"fullstack-feature","goal":"링크 확인"}"#;
    let (code, started) = json(&app, request("POST", "/api/runs", &local, Some(body))).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = started["runId"].as_str().unwrap().to_string();
    let stop = request("POST", &format!("/api/runs/{id}/stop"), &local, None);
    let _ = status(&app, stop).await;

    let workspace: PathBuf = {
        let (_, files) = json(&app, request("GET", &format!("/api/runs/{id}/files"), &local, None)).await;
        PathBuf::from(files["workspace"].as_str().unwrap())
    };
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("big.txt"), "가".repeat(100_000)).unwrap();
    let outside = data.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "비밀 내용").unwrap();
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(workspace.join("link")).arg(&outside).output().is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&outside, workspace.join("link")).is_ok();
    assert!(linked);

    let file = |path: &str| request("GET", &format!("/api/runs/{id}/file?path={path}"), &local, None);
    let (code, body) = json(&app, file("link/secret.txt")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(!body.to_string().contains("비밀 내용"));
    assert_eq!(status(&app, file("../outside/secret.txt")).await, StatusCode::BAD_REQUEST);
    // 큰 파일은 앞부분만 읽어 돌려준다.
    let (code, body) = json(&app, file("big.txt")).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(body["truncated"], true);
    // 잘린 자리의 글자 하나는 대체 문자가 될 수 있다.
    assert!(body["content"].as_str().unwrap().len() <= 200_003);
}

/// 이벤트 흐름의 앞부분을 글로 읽는다. 흐름은 끝나지 않으므로 잠깐만 읽는다.
async fn read_events(app: &axum::Router, req: Request<Body>) -> String {
    use futures::StreamExt as _;
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut text = String::new();
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(std::time::Duration::from_millis(400), stream.next()).await {
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    text
}

#[tokio::test]
async fn events_carry_ids_and_a_reconnect_gets_only_what_it_missed() {
    let (app, _) = app("events");
    let local = [("host", "127.0.0.1:4777")];
    let (_, started) = json(&app, request("POST", "/api/runs", &local, Some(r#"{"sopId":"fullstack-feature","goal":"이벤트 확인"}"#))).await;
    let id = started["runId"].as_str().unwrap().to_string();
    let _ = status(&app, request("POST", &format!("/api/runs/{id}/stop"), &local, None)).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let all = read_events(&app, request("GET", &format!("/api/runs/{id}/events"), &local, None)).await;
    let ids: Vec<u64> = all.lines().filter_map(|l| l.strip_prefix("id:")).map(|v| v.trim().parse().unwrap()).collect();
    assert!(ids.len() >= 2 && ids[0] == 1, "{all}");
    assert!(ids.windows(2).all(|w| w[1] == w[0] + 1), "{ids:?}");

    let resume = [("host", "127.0.0.1:4777"), ("last-event-id", "1")];
    let rest = read_events(&app, request("GET", &format!("/api/runs/{id}/events"), &resume, None)).await;
    let rest_ids: Vec<u64> = rest.lines().filter_map(|l| l.strip_prefix("id:")).map(|v| v.trim().parse().unwrap()).collect();
    assert_eq!(rest_ids, ids[1..], "이미 받은 이벤트는 다시 보내지 않는다");
}

/// 미리보기는 사람이 API 로 띄울 때만 돈다: 하네스의 명령으로 띄우고, 다른 웹사이트는 띄울 수 없으며, 실행을 지우면 함께 끝난다.
#[tokio::test]
async fn preview_runs_the_harness_command_and_ends_with_the_run() {
    let (app, _) = app("preview");
    let local = [("host", "127.0.0.1:4777")];
    let harness = "[sandbox]\nruntime = 'host'\n[preview]\ncommand = 'node server.js'\nready_timeout_ms = 20000\n";
    let body = serde_json::json!({ "sopId": "fullstack-feature", "goal": "미리보기 확인", "harnessToml": harness }).to_string();
    let (code, started) = json(&app, request("POST", "/api/runs", &local, Some(&body))).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = started["runId"].as_str().unwrap().to_string();
    let _ = status(&app, request("POST", &format!("/api/runs/{id}/stop"), &local, None)).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let (_, files) = json(&app, request("GET", &format!("/api/runs/{id}/files"), &local, None)).await;
    let workspace = PathBuf::from(files["workspace"].as_str().unwrap());
    std::fs::create_dir_all(&workspace).unwrap();
    let server_js = "require('http').createServer((q, s) => s.end('preview ok')).listen(Number(process.env.PORT), process.env.HOST);\n";
    std::fs::write(workspace.join("server.js"), server_js).unwrap();

    let (code, info) = json(&app, request("GET", &format!("/api/runs/{id}/preview"), &local, None)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(info["configured"], true);
    assert_eq!(info["command"], "node server.js");
    assert!(info["status"].is_null(), "사람이 시작하기 전에는 돌지 않는다: {info}");

    // 다른 웹사이트는 미리보기를 띄우거나 멈출 수 없다.
    let cross = [("host", "127.0.0.1:4777"), ("origin", "https://evil.example")];
    assert_eq!(status(&app, request("POST", &format!("/api/runs/{id}/preview/start"), &cross, None)).await, StatusCode::FORBIDDEN);

    let (code, info) = json(&app, request("POST", &format!("/api/runs/{id}/preview/start"), &local, None)).await;
    assert_eq!(code, StatusCode::OK, "{info}");
    let mut state = info["status"]["state"].as_str().unwrap().to_string();
    for _ in 0..100 {
        if state != "starting" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let (_, info) = json(&app, request("GET", &format!("/api/runs/{id}/preview"), &local, None)).await;
        state = info["status"]["state"].as_str().unwrap().to_string();
    }
    assert_eq!(state, "ready");
    let (_, info) = json(&app, request("GET", &format!("/api/runs/{id}/preview"), &local, None)).await;
    let port = info["status"]["port"].as_u64().unwrap() as u16;
    assert!(info["status"]["url"].as_str().unwrap().starts_with(&format!("http://127.0.0.1:{port}/")));
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok());

    // 실행을 지우면 미리보기 서버도 끝난다.
    let (code, deleted) = json(&app, request("POST", &format!("/api/runs/{id}/delete"), &local, Some("{}"))).await;
    assert_eq!(code, StatusCode::OK, "{deleted}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "실행을 지운 뒤에는 포트가 닫혀야 한다");
}

#[tokio::test]
async fn only_optional_steps_can_be_left_out_and_the_choice_is_pinned_with_the_skills() {
    let (app, data) = app("skip");
    let local = [("host", "127.0.0.1:4777")];
    let start = |skip: &str| {
        request(
            "POST",
            "/api/runs",
            &local,
            Some(&format!(r#"{{"sopId":"backend-pipeline","goal":"주문 취소 API","skipSteps":{skip}}}"#)),
        )
    };
    // 승인·완료 게이트와 optional 이 아닌 단계는 뺄 수 없다.
    for skip in [r#"["implement"]"#, r#"["approve"]"#, r#"["exit"]"#, r#"["nope"]"#] {
        let (code, body) = json(&app, start(skip)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{skip}: {body}");
    }
    let (code, body) = json(&app, start(r#"["structure-review"]"#)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let id = body["runId"].as_str().unwrap();
    let snapshot: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("runs").join(id).join("run.json")).unwrap()).unwrap();
    assert_eq!(snapshot["sop"]["skip"], serde_json::json!(["structure-review"]));
    // 시작할 때의 스킬(본문과 참조 파일)을 함께 고정한다.
    let skills = snapshot["skills"]["skills"].as_array().unwrap();
    let review = skills.iter().find(|s| s["meta"]["name"] == "code-review").unwrap();
    assert!(review["references"].as_array().unwrap().iter().any(|f| f["name"] == "severity.md"));
    let _ = status(&app, request("POST", &format!("/api/runs/{id}/stop"), &local, None)).await;
}

// ---- 원격 접속 관리(`/api/remote/*`): 이 PC 의 Studio 에서만 ----

mod common;

/// 이 PC 의 Host 로 로컬 라우터를 부른다.
async fn local_json(app: &common::RemoteApp, method: &str, uri: &str, body: Option<serde_json::Value>) -> (StatusCode, serde_json::Value) {
    let body = body.map(|b| b.to_string());
    json(&app.built.local, request(method, uri, &[("host", common::LOCAL_HOST)], body.as_deref())).await
}

#[tokio::test]
async fn temporary_password_responses_are_not_cached() {
    let app = common::remote_app("admin-no-store");
    let member = serde_json::json!({ "id": "lee", "name": "이영희", "email": "lee@example.com", "role": "viewer" }).to_string();
    for (uri, body) in [("/api/remote/accounts", member.as_str()), ("/api/remote/accounts/lee/password", "{}")] {
        let reply = app.built.local.clone().oneshot(request("POST", uri, &[("host", common::LOCAL_HOST)], Some(body))).await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK, "{uri}");
        assert_eq!(reply.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"), "{uri}");
    }
}

#[tokio::test]
async fn remote_admin_adds_resets_and_disables_members() {
    let app = common::remote_app("admin-members");
    let member = serde_json::json!({ "id": "lee", "name": "이영희", "email": "lee@example.com", "role": "viewer" });
    let (code, added) = local_json(&app, "POST", "/api/remote/accounts", Some(member.clone())).await;
    assert_eq!(code, StatusCode::OK, "{added}");
    let first = added["password"].as_str().unwrap().to_string();
    assert_eq!(first.chars().count(), 16, "임시 비밀번호는 16자");
    // 같은 id, 없는 역할, 빈 이름은 받지 않는다.
    let (code, body) = local_json(&app, "POST", "/api/remote/accounts", Some(member)).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    for bad in [
        serde_json::json!({ "id": "park", "name": "박", "email": "park@example.com", "role": "admin" }),
        serde_json::json!({ "id": "park", "name": " ", "email": "park@example.com", "role": "member" }),
        serde_json::json!({ "id": "park", "name": "박", "email": "메일 아님", "role": "member" }),
        serde_json::json!({ "id": "Park!", "name": "박", "email": "park@example.com", "role": "member" }),
    ] {
        let (code, body) = local_json(&app, "POST", "/api/remote/accounts", Some(bad.clone())).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    let (code, reset) = local_json(&app, "POST", "/api/remote/accounts/lee/password", Some(serde_json::json!({}))).await;
    assert_eq!(code, StatusCode::OK, "{reset}");
    let second = reset["password"].as_str().unwrap().to_string();
    assert_eq!(second.chars().count(), 16);
    assert_ne!(first, second);

    // 연결(토큰 묶음)이 있는 팀원
    let _token = common::token_for(&app, "kim", "member").await;
    let (code, view) = local_json(&app, "GET", "/api/remote", None).await;
    assert_eq!(code, StatusCode::OK, "{view}");
    assert_eq!(view["enabled"], true);
    assert_eq!(view["publicUrl"], common::PUBLIC_URL);
    assert_eq!(view["mcpUrl"], format!("{}/mcp", common::PUBLIC_URL));
    assert!(view.get("error").is_none_or(|e| e.is_null()), "{view}");
    let accounts = view["accounts"].as_array().unwrap();
    let lee = accounts.iter().find(|a| a["id"] == "lee").unwrap();
    assert_eq!((lee["name"].as_str(), lee["role"].as_str()), (Some("이영희"), Some("viewer")));
    assert_eq!(lee["mustChangePassword"], true);
    let kim = accounts.iter().find(|a| a["id"] == "kim").unwrap();
    assert_eq!((kim["hasTotp"].as_bool(), kim["disabled"].as_bool()), (Some(true), Some(false)));
    assert!(kim["lastLoginTs"].as_u64().is_some(), "{kim}");
    let grants = view["grants"].as_array().unwrap();
    assert_eq!(grants.len(), 1, "{view}");
    assert_eq!(grants[0]["accountId"], "kim");
    assert_eq!(grants[0]["clientName"], "시험 클라이언트");

    // 비밀번호·해시·TOTP 비밀키는 목록에 없다.
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(app.data.join("remote").join("accounts.json")).unwrap()).unwrap();
    let kim_secret = stored.as_array().unwrap().iter().find(|a| a["id"] == "kim").and_then(|a| a["totp_secret"].as_str()).expect("kim 의 TOTP 비밀키").to_string();
    let text = view.to_string();
    for secret in [first.as_str(), second.as_str(), kim_secret.as_str(), "$argon2", "password_hash", "passwordHash", "totp_secret", "totpSecret"] {
        assert!(!text.contains(secret), "목록에 비밀값이 있다: {secret}");
    }

    // 역할 바꾸기와 OTP 재설정
    let (code, body) = local_json(&app, "POST", "/api/remote/accounts/lee/role", Some(serde_json::json!({ "role": "member" }))).await;
    assert_eq!((code, body["ok"].as_bool()), (StatusCode::OK, Some(true)), "{body}");
    let (code, body) = local_json(&app, "POST", "/api/remote/accounts/lee/role", Some(serde_json::json!({ "role": "owner" }))).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    let (code, body) = local_json(&app, "POST", "/api/remote/accounts/kim/totp", Some(serde_json::json!({}))).await;
    assert_eq!((code, body["ok"].as_bool()), (StatusCode::OK, Some(true)), "{body}");
    let (_, view) = local_json(&app, "GET", "/api/remote", None).await;
    let find = |view: &serde_json::Value, id: &str| view["accounts"].as_array().unwrap().iter().find(|a| a["id"] == id).cloned().unwrap();
    assert_eq!(find(&view, "lee")["role"], "member");
    assert_eq!(find(&view, "kim")["hasTotp"], false);

    // 비활성화하면 그 계정의 연결이 목록에서 사라진다.
    let (code, body) = local_json(&app, "POST", "/api/remote/accounts/kim/disabled", Some(serde_json::json!({ "disabled": true }))).await;
    assert_eq!((code, body["ok"].as_bool()), (StatusCode::OK, Some(true)), "{body}");
    let (_, view) = local_json(&app, "GET", "/api/remote", None).await;
    assert_eq!(find(&view, "kim")["disabled"], true);
    assert_eq!(view["grants"], serde_json::json!([]), "{view}");
    let (code, _) = local_json(&app, "POST", "/api/remote/accounts/kim/disabled", Some(serde_json::json!({ "disabled": false }))).await;
    assert_eq!(code, StatusCode::OK);

    // 없는 계정과 없는 연결은 404 다.
    for uri in ["/api/remote/accounts/nobody/password", "/api/remote/accounts/nobody/totp", "/api/remote/grants/nothing/revoke"] {
        let (code, body) = local_json(&app, "POST", uri, Some(serde_json::json!({}))).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{uri}: {body}");
    }
    // 계정 변경은 계정 감사 기록에 남고, 임시 비밀번호는 남지 않는다.
    let audit = std::fs::read_to_string(app.data.join("remote").join("audit.jsonl")).unwrap();
    assert!(audit.contains("account.added") && audit.contains("account.disabled"), "{audit}");
    assert!(!audit.contains(&first) && !audit.contains(&second));
}

#[tokio::test]
async fn remote_admin_revokes_a_connection() {
    let app = common::remote_app("admin-revoke");
    let _token = common::token_for(&app, "kim", "member").await;
    let (_, view) = local_json(&app, "GET", "/api/remote", None).await;
    let grant = view["grants"][0]["id"].as_str().expect("연결 id").to_string();
    let (code, body) = local_json(&app, "POST", &format!("/api/remote/grants/{grant}/revoke"), Some(serde_json::json!({}))).await;
    assert_eq!((code, body["ok"].as_bool()), (StatusCode::OK, Some(true)), "{body}");
    let (_, view) = local_json(&app, "GET", "/api/remote", None).await;
    assert_eq!(view["grants"], serde_json::json!([]));
    // 계정은 그대로다.
    assert_eq!(view["accounts"][0]["disabled"], false);
}

#[tokio::test]
async fn remote_admin_is_local_only() {
    let app = common::remote_app("admin-local");
    let add = serde_json::json!({ "id": "lee", "name": "이영희", "email": "lee@example.com", "role": "viewer" }).to_string();
    // 다른 Host(공개 주소 포함)로, 또는 다른 웹사이트에서 부르면 403
    for headers in [
        vec![("host", "forge.example.com")],
        vec![("host", "evil.example:4777")],
        vec![("host", common::LOCAL_HOST), ("origin", "https://evil.example")],
    ] {
        assert_eq!(status(&app.built.local, request("GET", "/api/remote", &headers, None)).await, StatusCode::FORBIDDEN, "{headers:?}");
        assert_eq!(status(&app.built.local, request("POST", "/api/remote/accounts", &headers, Some(&add))).await, StatusCode::FORBIDDEN, "{headers:?}");
    }
    // 공개 라우터에는 관리 경로가 없다.
    let public = app.public();
    let host = [("host", common::PUBLIC_HOST)];
    assert_eq!(status(&public, request("GET", "/api/remote", &host, None)).await, StatusCode::NOT_FOUND);
    assert_eq!(status(&public, request("POST", "/api/remote/accounts", &host, Some(&add))).await, StatusCode::NOT_FOUND);
    assert_eq!(status(&public, request("POST", "/api/remote/accounts/lee/password", &host, Some("{}"))).await, StatusCode::NOT_FOUND);
    // 아무 계정도 생기지 않았다.
    assert!(app.gate().admin().accounts().unwrap().is_empty());
}

#[tokio::test]
async fn remote_admin_conflicts_when_remote_is_off() {
    let off = common::app_with("admin-off", None);
    let broken = common::app_with("admin-broken", Some("enabled = true\npublic_url = \"http://forge.example.com\"\n"));
    for (app, error) in [(&off, false), (&broken, true)] {
        let (code, view) = local_json(app, "GET", "/api/remote", None).await;
        assert_eq!(code, StatusCode::OK, "{view}");
        assert_eq!(view["enabled"], false);
        assert!(view["example"].as_str().unwrap().contains("enabled = true"), "{view}");
        assert_eq!(view["accounts"], serde_json::json!([]));
        assert_eq!(view.get("error").is_some_and(|e| e.is_string()), error, "{view}");
        let (_, boot) = local_json(app, "GET", "/api/bootstrap", None).await;
        assert_eq!(boot["remote"]["enabled"], false, "{}", boot["remote"]);
        for (uri, body) in [
            ("/api/remote/accounts", serde_json::json!({ "id": "lee", "name": "이영희", "email": "lee@example.com", "role": "viewer" })),
            ("/api/remote/accounts/lee/password", serde_json::json!({})),
            ("/api/remote/accounts/lee/totp", serde_json::json!({})),
            ("/api/remote/accounts/lee/disabled", serde_json::json!({ "disabled": true })),
            ("/api/remote/accounts/lee/role", serde_json::json!({ "role": "member" })),
            ("/api/remote/grants/g/revoke", serde_json::json!({})),
        ] {
            let (code, body) = local_json(app, "POST", uri, Some(body)).await;
            assert_eq!(code, StatusCode::CONFLICT, "{uri}: {body}");
        }
    }
    // 데스크톱 앱(원격 창구를 열지 않는 `build`)도 같다.
    let (desktop, _) = app("admin-desktop");
    let (code, view) = json(&desktop, request("GET", "/api/remote", &[("host", common::LOCAL_HOST)], None)).await;
    assert_eq!((code, view["enabled"].as_bool()), (StatusCode::OK, Some(false)), "{view}");
    // 켜진 서버의 bootstrap 에는 MCP 주소가 있다.
    let on = common::remote_app("admin-on");
    let (_, boot) = local_json(&on, "GET", "/api/bootstrap", None).await;
    assert_eq!(boot["remote"]["enabled"], true);
    assert_eq!(boot["remote"]["mcpUrl"], format!("{}/mcp", common::PUBLIC_URL));
}

#[tokio::test]
async fn history_marks_remote_runs() {
    let app = common::remote_app("admin-history");
    let remote = common::remote_run(&app, "kim").await;
    let local = common::start_local_run(&app).await;
    // 목록은 실행 기록(감사 로그)에서 만든다. 두 실행이 첫 줄을 남길 때까지 기다린다.
    let mut body = serde_json::Value::Null;
    for _ in 0..100 {
        let (code, listed) = local_json(&app, "GET", "/api/runs", None).await;
        assert_eq!(code, StatusCode::OK, "{listed}");
        body = listed;
        if body["runs"].as_array().is_some_and(|runs| runs.len() == 2) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let runs = body["runs"].as_array().unwrap();
    let find = |id: &str| runs.iter().find(|r| r["id"] == id).cloned().unwrap_or_else(|| panic!("{id}: {body}"));
    assert_eq!(find(&remote)["requestedBy"]["name"], "이름-kim");
    assert_eq!(find(&remote)["requestedBy"]["accountId"], "kim");
    assert!(find(&local).get("requestedBy").is_none(), "로컬 실행에는 요청자가 없다");
    for id in [remote, local] {
        let _ = local_json(&app, "POST", &format!("/api/runs/{id}/stop"), Some(serde_json::json!({}))).await;
    }
}
