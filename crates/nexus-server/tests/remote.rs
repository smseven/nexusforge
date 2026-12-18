//! 원격 접속의 공개 라우터: `remote.toml` 이 있고 켜져 있을 때만 열리고, 적힌 경로만 내준다. 로컬 라우터는 그대로다.

mod common;

use common::*;
use tower::ServiceExt as _;


#[tokio::test]
async fn public_router_exposes_only_the_remote_surface() {
    let app = remote_app("surface");
    let public = app.public();
    for path in ["/api/bootstrap", "/api/runs", "/", "/index.html", "/api/runs/0123456789ab/events", "/studio"] {
        let (status, body) = send(&public, "GET", path, Some(PUBLIC_HOST)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(!body.contains("studio-fallback"), "{path}: {body}");
    }
    let (status, _) = send(&public, "POST", "/api/runs", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(&public, "GET", "/.well-known/oauth-authorization-server", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let metadata: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(metadata["issuer"], PUBLIC_URL);
    let (status, body) = send(&public, "GET", "/.well-known/oauth-protected-resource/mcp", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("nexus:read") && body.contains("nexus:run"), "{body}");

    // 공개 라우터는 CORS 헤더를 내지 않는다.
    let request = Request::get("/.well-known/oauth-authorization-server")
        .header("host", PUBLIC_HOST)
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .unwrap();
    let response = public.clone().oneshot(request).await.unwrap();
    assert!(response.headers().get("access-control-allow-origin").is_none());

    // 주소는 remote.toml 의 bind·port, authgate 의 설정은 NexusForge 의 것이다.
    let addr = app.built.public.as_ref().unwrap().1;
    assert_eq!(addr.to_string(), "127.0.0.1:4788");
    assert!(app.built.remote_error.is_none());
    let gate = app.gate();
    let config = gate.config();
    assert_eq!(config.app_name, "NexusForge");
    assert_eq!(config.resource(), "http://127.0.0.1:4788/mcp");
    assert_eq!(config.data_dir, app.data.join("remote"));
    let scopes: Vec<_> = config.scopes.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(scopes, ["nexus:read", "nexus:run"]);
    let member = config.roles.iter().find(|(role, _)| role == "member").unwrap();
    assert_eq!(member.1, ["nexus:read", "nexus:run"]);
    let viewer = config.roles.iter().find(|(role, _)| role == "viewer").unwrap();
    assert_eq!(viewer.1, ["nexus:read"]);
    assert!(!config.trusted_proxy);
}

#[tokio::test]
async fn local_router_is_unchanged() {
    let app = remote_app("local");
    let local = &app.built.local;
    let (status, body) = send(local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"sops\""));
    // 로컬 라우터에는 OAuth 경로가 없다. 없는 경로는 Studio 화면으로 간다.
    for path in ["/.well-known/oauth-authorization-server", "/oauth/register", "/login"] {
        let (status, body) = send(local, "GET", path, Some(LOCAL_HOST)).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, STUDIO_PAGE), "{path}");
    }
    // guard_local 도 그대로다: 공개 주소의 Host 로는 부를 수 없다.
    let (status, _) = send(local, "GET", "/api/bootstrap", Some("evil.example")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn remote_is_off_without_the_file_or_when_disabled() {
    let cases = [
        ("missing", None),
        ("disabled", Some(format!("enabled = false\npublic_url = \"{PUBLIC_URL}\"\n"))),
        ("unset", Some(format!("public_url = \"{PUBLIC_URL}\"\n"))),
        // 꺼져 있으면 주소를 검사하지 않는다.
        ("disabled-bad", Some("enabled = false\npublic_url = \"https://h/x/\"\n".to_string())),
    ];
    for (name, text) in cases {
        let app = app_with(&format!("off-{name}"), text.as_deref());
        assert!(app.built.public.is_none(), "{name}");
        assert!(app.built.remote_error.is_none(), "{name}");
        assert!(app.built.control.remote_gate().is_none(), "{name}");
        assert!(!app.data.join("remote").exists(), "{name}: 꺼져 있으면 authgate 폴더를 만들지 않는다");
        let (status, _) = send(&app.built.local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn a_bad_remote_toml_keeps_the_local_server() {
    let cases = [
        ("path", "enabled = true\npublic_url = \"https://h/x/\"\n", "public_url"),
        ("http", "enabled = true\npublic_url = \"http://forge.example\"\n", "public_url"),
        ("parse", "enabled = true\nport = \"x\"\n", "remote.toml"),
        ("bind", &*format!("enabled = true\npublic_url = \"{PUBLIC_URL}\"\nbind = \"not an address\"\n"), "bind"),
    ];
    for (name, text, needle) in cases {
        let app = app_with(&format!("bad-{name}"), Some(text));
        assert!(app.built.public.is_none(), "{name}");
        assert!(app.built.control.remote_gate().is_none(), "{name}");
        let error = app.built.remote_error.as_deref().unwrap_or_else(|| panic!("{name}: 오류 글이 있어야 한다"));
        assert!(error.contains(needle), "{name}: {error}");
        let (status, _) = send(&app.built.local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn wrong_host_is_refused() {
    let app = remote_app("host");
    let public = app.public();
    for host in [Some("127.0.0.1:4777"), Some("localhost:4788"), Some("evil.example"), None] {
        for path in ["/.well-known/oauth-authorization-server", "/login", "/api/bootstrap"] {
            let (status, _) = send(&public, "GET", path, host).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{host:?} {path}");
        }
    }
}

#[tokio::test]
async fn shutdown_closes_the_public_listener() {
    let app = remote_app("shutdown");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = app.public().into_make_service_with_connect_info::<std::net::SocketAddr>();
    let closing = app.built.control.closing();
    let server = tokio::spawn(async move { axum::serve(listener, service).with_graceful_shutdown(closing).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!server.is_finished(), "shutdown 전에는 열려 있다");
    app.built.control.shutdown().await;
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
    assert!(matches!(closed, Ok(Ok(Ok(())))), "shutdown 뒤에 공개 리스너가 닫힌다: {closed:?}");
}

// ---- MCP 서버와 읽기 도구 ----

/// 설계서 7절의 도구 표. 이 밖의 도구(승인, 커밋, push, 삭제 등)는 두지 않는다.
const DOCUMENTED_TOOLS: [&str; 12] = [
    "list_sops",
    "list_engines",
    "list_projects",
    "start_sop",
    "start_chat",
    "send_message",
    "get_run",
    "list_runs",
    "stop_run",
    "list_files",
    "read_file",
    "get_changes",
];

#[tokio::test]
async fn tool_list_is_exactly_the_documented_twelve() {
    let app = remote_app("mcp-tools");
    let token = token_for(&app, "kim", "member").await;
    let reply = mcp_rpc(&app, &token, "tools/list", serde_json::json!({})).await;
    let mut names: Vec<String> =
        reply["result"]["tools"].as_array().unwrap_or_else(|| panic!("{reply}")).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    let mut expected: Vec<String> = DOCUMENTED_TOOLS.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(names, expected);
    for forbidden in ["approve", "commit", "push", "delete", "restore", "export", "preview", "folder"] {
        assert!(!names.iter().any(|n| n.contains(forbidden)), "{forbidden}");
    }
}

#[tokio::test]
async fn mcp_requires_a_token() {
    let app = remote_app("mcp-token");
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let (status, headers, _) = mcp_post(&app, None, PUBLIC_HOST, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers.get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(challenge.contains("resource_metadata="), "{challenge}");
    let (status, _, _) = mcp_post(&app, Some("not-a-token"), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // bearer 검사는 /mcp 에만 걸린다. 그 밖의 없는 경로는 그대로 404 다.
    for path in ["/mcp/other", "/nope"] {
        let (status, _) = send(&app.public(), "POST", path, Some(PUBLIC_HOST)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn mcp_is_behind_the_host_guard() {
    let app = remote_app("mcp-host");
    let token = token_for(&app, "kim", "member").await;
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    for host in ["evil.example", LOCAL_HOST, "localhost:4788"] {
        let (status, _, _) = mcp_post(&app, Some(&token), host, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{host}");
    }
}

#[tokio::test]
async fn instructions_warn_about_untrusted_content_and_approvals() {
    let app = remote_app("mcp-instructions");
    let token = token_for(&app, "kim", "viewer").await;
    let init = mcp_initialize(&app, &token).await;
    let instructions = init["result"]["instructions"].as_str().unwrap_or_else(|| panic!("{init}"));
    for needle in ["자료", "approval_url", "publish_url", "data"] {
        assert!(instructions.contains(needle), "{needle}: {instructions}");
    }
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");
}

#[tokio::test]
async fn list_projects_hides_paths() {
    let repo = std::env::temp_dir().join(format!("nexus-shop-repo-{}", std::process::id()));
    let repo_path = repo.to_string_lossy().replace('\\', "/");
    let toml = format!(
        "{}\n[[project]]\nid = \"shop-api\"\nname = \"쇼핑몰 API\"\nrepo_path = \"{repo_path}\"\npush_remote = \"origin\"\n",
        remote_toml()
    );
    let app = app_with("mcp-projects", Some(&toml));
    let token = token_for(&app, "kim", "viewer").await;
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_projects", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("shop-api") && text.contains("쇼핑몰 API"), "{text}");
    assert!(!text.contains(&repo_path) && !text.contains(&*repo.to_string_lossy()), "{text}");
    assert!(!text.contains("repo_path") && !text.contains("origin"), "{text}");
    assert_no_local_paths(&app, &text);
}

#[tokio::test]
async fn read_tools_list_sops_and_engines() {
    let app = remote_app("mcp-lists");
    let token = token_for(&app, "kim", "viewer").await;
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_sops", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("fullstack-feature"), "{text}");
    assert_no_local_paths(&app, &text);
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_engines", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("시뮬레이션"), "{text}");
    assert_no_local_paths(&app, &text);
}

#[tokio::test]
async fn local_runs_are_invisible() {
    let app = remote_app("mcp-visibility");
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    let viewer = token_for(&app, "park", "viewer").await;
    let local = start_local_run(&app).await;
    let mine = remote_run(&app, "kim").await;
    let theirs = remote_run(&app, "lee").await;

    // 로컬에서 시작한 실행은 목록에 없고, id 를 알아도 찾을 수 없다.
    let (text, error) = tool_text(&mcp_call(&app, &kim, "list_runs", serde_json::json!({ "all": true })).await);
    assert!(!error, "{text}");
    assert!(!text.contains(&local), "{text}");
    assert!(text.contains(&mine) && text.contains(&theirs), "{text}");
    assert_no_local_paths(&app, &text);
    for tool in ["get_run", "list_files", "get_changes"] {
        let (text, error) = tool_text(&mcp_call(&app, &kim, tool, serde_json::json!({ "run_id": local })).await);
        assert!(error, "{tool}: {text}");
        assert!(text.contains("찾을 수 없"), "{tool}: {text}");
    }
    let (text, error) = tool_text(&mcp_call(&app, &kim, "read_file", serde_json::json!({ "run_id": local, "path": "a.txt" })).await);
    assert!(error && text.contains("찾을 수 없"), "{text}");

    // 멤버는 기본으로 자기 실행만, all=true 면 원격 실행 전부. 보는 사람은 언제나 전부.
    let (text, _) = tool_text(&mcp_call(&app, &kim, "list_runs", serde_json::json!({})).await);
    assert!(text.contains(&mine) && !text.contains(&theirs) && !text.contains(&local), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &lee, "list_runs", serde_json::json!({})).await);
    assert!(!text.contains(&mine) && text.contains(&theirs), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &viewer, "list_runs", serde_json::json!({})).await);
    assert!(text.contains(&mine) && text.contains(&theirs) && !text.contains(&local), "{text}");

    // 읽기 도구는 다른 사람의 원격 실행에도, 보는 사람에게도 된다.
    for token in [&lee, &viewer] {
        let (text, error) = tool_text(&mcp_call(&app, token, "get_run", serde_json::json!({ "run_id": mine })).await);
        assert!(!error, "{text}");
        assert!(text.contains("status: ") && text.contains("next_seq: "), "{text}");
        assert!(text.contains("시뮬레이션 에이전트"), "{text}");
        assert!(!text.contains("\"type\""), "이벤트 JSON 을 그대로 주지 않는다: {text}");
        assert_no_local_paths(&app, &text);
    }
    let (text, error) = tool_text(&mcp_call(&app, &viewer, "list_files", serde_json::json!({ "run_id": mine })).await);
    assert!(!error, "{text}");
    assert_no_local_paths(&app, &text);
    let (text, error) = tool_text(&mcp_call(&app, &viewer, "get_changes", serde_json::json!({ "run_id": mine })).await);
    assert!(!error, "{text}");
    assert!(text.contains("저장소"), "{text}");

    // 이어 읽기: next_seq 뒤에는 새 기록만 나온다.
    let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": mine })).await);
    let next: u64 = text.lines().find_map(|l| l.strip_prefix("next_seq: ")).unwrap().trim().parse().unwrap();
    let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": mine, "after_seq": next, "wait_seconds": 0 })).await);
    assert!(!text.contains(&format!("#{next} ")), "{text}");

    app.built.control.shutdown().await;
}

#[tokio::test]
async fn scopes_gate_the_tools() {
    let app = remote_app("mcp-scopes");
    let viewer = token_for(&app, "park", "viewer").await;
    let member = token_for(&app, "kim", "member").await;
    let call = |tool: &str| serde_json::json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": tool, "arguments": {} } });
    for tool in ["start_sop", "start_chat", "send_message", "stop_run"] {
        // 스코프가 모자라면 rmcp 에 닿기 전에 403 과 insufficient_scope 다.
        let (status, headers, body) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, call(tool)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{tool}: {body}");
        assert_insufficient_scope(&headers, "nexus:run");
        assert_eq!(body["error"], "insufficient_scope", "{tool}: {body}");
    }
    // 멤버는 실행 도구에 닿는다(없는 실행이면 찾을 수 없다고 답한다).
    for tool in ["stop_run", "send_message"] {
        let (text, error) = tool_text(&mcp_call(&app, &member, tool, serde_json::json!({ "run_id": "0123456789ab", "text": "x" })).await);
        assert!(error && text.contains("찾을 수 없"), "{tool}: {text}");
    }
    // 읽기 도구는 viewer 에게도 된다.
    let (status, _, body) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, call("list_sops")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // 묶음(배열)은 하나라도 모자라면 403 이다.
    let batch = serde_json::json!([call("list_sops"), call("stop_run")]);
    let (status, headers, _) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, batch).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_insufficient_scope(&headers, "nexus:run");
    // JSON 이 아닌 본문은 스코프 층이 막지 않고 rmcp 가 답한다.
    let request = Request::post("/mcp")
        .header("host", PUBLIC_HOST)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL)
        .header("authorization", format!("Bearer {viewer}"))
        .body(Body::from("{not json"))
        .unwrap();
    let reply = send_request(&app.public(), request).await;
    assert_ne!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);

    // 호출한 사람은 요청마다 토큰에서 다시 읽는다: 역할을 낮추면 바로 다음 호출부터 run 스코프가 없고,
    // 연결을 끊으면 다음 호출이 401 이다.
    let admin = app.gate().admin();
    admin.set_role("kim", "viewer").unwrap();
    let (status, headers, _) = mcp_post(&app, Some(&member), PUBLIC_HOST, call("start_sop")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_insufficient_scope(&headers, "nexus:run");
    let (text, error) = tool_text(&mcp_call(&app, &member, "list_sops", serde_json::json!({})).await);
    assert!(!error, "{text}");
    for grant in admin.grants().into_iter().filter(|g| g.account_id == "kim") {
        assert!(admin.revoke_grant(&grant.grant_id));
    }
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let (status, _, _) = mcp_post(&app, Some(&member), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// 403 의 `WWW-Authenticate`: RFC 6750 의 insufficient_scope, 필요한 스코프, authgate 의 401 과 같은 resource_metadata
fn assert_insufficient_scope(headers: &axum::http::HeaderMap, scope: &str) {
    let challenge = headers.get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(challenge.starts_with("Bearer "), "{challenge}");
    assert!(challenge.contains(r#"error="insufficient_scope""#), "{challenge}");
    assert!(challenge.contains(&format!(r#"scope="{scope}""#)), "{challenge}");
    assert!(challenge.contains(&format!(r#"resource_metadata="{PUBLIC_URL}/.well-known/oauth-protected-resource""#)), "{challenge}");
}

#[tokio::test]
async fn read_file_respects_guardrails() {
    let app = remote_app("mcp-read");
    let token = token_for(&app, "kim", "viewer").await;
    let id = remote_run(&app, "kim").await;
    let workspace = app.data.join("runs").join(&id).join("workspace");
    std::fs::write(workspace.join("hello.txt"), "안녕하세요\n둘째 줄\n").unwrap();
    std::fs::write(workspace.join(".env"), "SECRET_VALUE=hunter2\n").unwrap();
    std::fs::write(workspace.join("big.txt"), "가".repeat(100_000)).unwrap();
    std::fs::write(workspace.join("blob.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();
    std::fs::write(app.data.join("runs").join(&id).join("outside.txt"), "작업 폴더 밖").unwrap();

    let read = |path: &str| {
        let args = serde_json::json!({ "run_id": id, "path": path });
        let (app, token) = (&app, &token);
        async move { tool_text(&mcp_call(app, token, "read_file", args).await) }
    };
    let (text, error) = read("hello.txt").await;
    assert!(!error && text.contains("안녕하세요\n둘째 줄"), "{text}");

    for escape in ["../outside.txt", "../run.json", "..\\run.json", "C:/Windows/win.ini", "/etc/passwd"] {
        let (text, error) = read(escape).await;
        assert!(error, "{escape}: {text}");
        assert!(!text.contains("작업 폴더 밖") && !text.contains("requestedBy"), "{escape}: {text}");
        assert_no_local_paths(&app, &text);
    }
    let (text, error) = read(".env").await;
    assert!(error && text.contains("보호 경로"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");

    let (text, error) = read("big.txt").await;
    assert!(!error, "{}", &text[..200]);
    assert!(text.contains("잘림"), "잘렸다고 알려야 한다");
    assert!(text.len() < 256 * 1024 + 1024, "{}", text.len());
    assert!(text.len() > 250 * 1024, "{}", text.len());

    let (text, error) = read("blob.bin").await;
    assert!(error && text.contains("글 파일"), "{text}");
    let (text, error) = read("missing.txt").await;
    assert!(error, "{text}");
    assert_no_local_paths(&app, &text);

    app.built.control.shutdown().await;
}


#[tokio::test]
async fn get_changes_shows_the_diff_without_the_source_path() {
    let app = remote_app("mcp-changes");
    let token = token_for(&app, "kim", "viewer").await;
    let source = app.root.parent().unwrap().join("source-repo");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Tester"]);
    git(&source, &["config", "user.email", "t@example.com"]);
    std::fs::write(source.join("README.md"), "처음\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-q", "-m", "init"]);

    let body = serde_json::json!({
        "sopId": "fullstack-feature",
        "goal": "저장소 시험",
        "repoPath": source.to_string_lossy(),
        "harnessToml": "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n",
    });
    let request = Request::post("/api/runs")
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["runId"].as_str().unwrap().to_string();
    mark_remote(&app, &id, "kim");
    std::fs::write(app.data.join("runs").join(&id).join("workspace").join("README.md"), "바뀜\n").unwrap();

    let (text, error) = tool_text(&mcp_call(&app, &token, "get_changes", serde_json::json!({ "run_id": id })).await);
    assert!(!error, "{text}");
    assert!(text.contains(&format!("결과 브랜치: nexus/{id}")), "{text}");
    assert!(text.contains("M README.md") && text.contains("+바뀜"), "{text}");
    let shown = source.to_string_lossy();
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");
    assert_no_local_paths(&app, &text);
    let (text, _) = tool_text(&mcp_call(&app, &token, "get_run", serde_json::json!({ "run_id": id })).await);
    assert!(text.contains(&format!("저장소 연결: 결과 브랜치 nexus/{id}")), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");

    // 원본 저장소가 remote.toml 의 프로젝트가 아니어도(프로젝트에서 빠졌어도) 파일 내용과 목록에 그 경로가 나오지 않는다.
    let workspace = app.data.join("runs").join(&id).join("workspace");
    std::fs::write(workspace.join("notes.txt"), format!("원본: {shown}\n다른 표기: {}\n", shown.replace('\\', "/"))).unwrap();
    let (text, error) = tool_text(&mcp_call(&app, &token, "read_file", serde_json::json!({ "run_id": id, "path": "notes.txt" })).await);
    assert!(!error, "{text}");
    assert!(text.contains("원본: <이 PC 의 경로>") && text.contains("다른 표기: <이 PC 의 경로>"), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_files", serde_json::json!({ "run_id": id })).await);
    assert!(!error && text.contains("notes.txt"), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");

    app.built.control.shutdown().await;
}


#[tokio::test]
async fn remote_sop_runs_simulated_to_the_approval_gate() {
    let app = remote_app("run-sim");
    let kim = token_for(&app, "kim", "member").await;
    let (id, text) = start_remote_sop(&app, &kim, sop_args("원격 슬러그")).await;
    // 엔진을 주지 않으면 시뮬레이션이고, 결과가 그 사실을 첫 줄과 simulated 로 알린다.
    assert!(text.lines().next().unwrap().contains("시뮬레이션 에이전트"), "{text}");
    assert_eq!(field(&text, "simulated").as_deref(), Some("true"), "{text}");
    assert!(field(&text, "status").is_some() && field(&text, "next_seq").is_some(), "{text}");
    assert!(field(&text, "approval_url").is_none(), "승인 대기 전에는 없다: {text}");
    assert_no_local_paths(&app, &text);

    let waiting = until_status(&app, &kim, &id, "waiting_approval").await;
    assert_eq!(field(&waiting, "approval_url"), Some(format!("{PUBLIC_URL}/approve/{id}")), "{waiting}");
    assert_eq!(field(&waiting, "simulated").as_deref(), Some("true"), "{waiting}");

    let started = audit_of(&app, &id).into_iter().find(|e| e["type"] == "run.started").unwrap();
    assert_eq!(started["requestedBy"]["accountId"], "kim", "{started}");
    assert_eq!(started["provider"], "simulated");
    assert_eq!(snapshot_of(&app, &id)["requestedBy"]["accountId"], "kim");
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn paths_and_harness_cannot_be_supplied() {
    let app = remote_app("run-paths");
    add_echo_engine(&app);
    let kim = token_for(&app, "kim", "member").await;
    // 입력 칸에 경로와 하네스가 없다.
    let reply = mcp_rpc(&app, &kim, "tools/list", serde_json::json!({})).await;
    let tools = reply["result"]["tools"].as_array().unwrap();
    for name in ["start_sop", "start_chat"] {
        let schema = tools.iter().find(|t| t["name"] == name).unwrap()["inputSchema"].to_string();
        for field in ["repo_path", "reference_path", "harness_toml", "repoPath", "harnessToml"] {
            assert!(!schema.contains(field), "{name}: {schema}");
        }
    }

    let source = app.root.parent().unwrap().join("given-repo");
    make_repo(&source);
    let reference = app.root.parent().unwrap().join("given-reference");
    std::fs::create_dir_all(&reference).unwrap();
    std::fs::write(reference.join("a.md"), "참조").unwrap();
    let mut args = sop_args("경로를 넣어 본다");
    args["repo_path"] = serde_json::json!(source.to_string_lossy());
    args["repoPath"] = serde_json::json!(source.to_string_lossy());
    args["reference_path"] = serde_json::json!(reference.to_string_lossy());
    args["harness_toml"] = serde_json::json!("[sandbox]\nruntime = 'host'\nallowed_commands = ['rm']\n");
    args["harnessToml"] = serde_json::json!("[sandbox]\nruntime = 'host'\nallowed_commands = ['rm']\n");
    let (id, _) = start_remote_sop(&app, &kim, args).await;
    let snapshot = snapshot_of(&app, &id);
    let root_harness = nexus_core::config::HarnessConfig::load(&app.root).unwrap();
    assert_eq!(snapshot["harness"], harness_json(&root_harness));
    assert_eq!(snapshot["harnessName"], "project");
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "repo.attached"));
    assert!(!branches(&source).contains("nexus/"), "{}", branches(&source));
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "reference.attached"));

    // 없는 프로젝트는 거절되고 실행이 생기지 않는다.
    let before = run_count(&app);
    let mut args = sop_args("없는 프로젝트");
    args["project"] = serde_json::json!("nope");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_sop", args).await);
    assert!(error && text.contains("nope"), "{text}");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_chat", serde_json::json!({ "engine": "echo", "project": "nope" })).await);
    assert!(error && text.contains("nope"), "{text}");
    assert_eq!(run_count(&app), before);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn project_uses_its_repo_and_preset() {
    let base = std::env::temp_dir().join(format!("nexus-remote-project-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    make_repo(&base);
    let toml = format!(
        "{}\n[[project]]\nid = \"shop\"\nname = \"가게\"\nrepo_path = \"{}\"\npreset = \"node\"\npush_remote = \"origin\"\n",
        remote_toml(),
        base.to_string_lossy().replace('\\', "/")
    );
    let app = app_with("run-project", Some(&toml));
    // 저장소의 루트 harness.toml 은 node 프리셋과 같다. 둘을 가를 수 있게 이 사본의 루트 설정만 바꾼다.
    std::fs::write(app.root.join("harness.toml"), "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n").unwrap();
    let kim = token_for(&app, "kim", "member").await;
    let mut args = sop_args("프로젝트에서");
    args["project"] = serde_json::json!("shop");
    let (id, text) = start_remote_sop(&app, &kim, args).await;
    assert_no_local_paths(&app, &text);
    assert!(!text.contains(&*base.to_string_lossy()) && !text.contains(&base.to_string_lossy().replace('\\', "/")), "{text}");

    let project = nexus_core::remote::projects(&app.root).unwrap().into_iter().next().unwrap();
    let preset = project.harness(&app.root).unwrap();
    let snapshot = snapshot_of(&app, &id);
    assert_eq!(snapshot["harness"], harness_json(&preset));
    assert_ne!(snapshot["harness"], harness_json(&nexus_core::config::HarnessConfig::load(&app.root).unwrap()), "프리셋과 루트 설정이 달라야 시험이 된다");
    assert_eq!(snapshot["harnessName"], "node");
    // 원본 저장소의 worktree 로 꺼냈고, 결과 브랜치는 nexus/<id> 다(브랜치 자체는 커밋할 때 생긴다).
    let attached = audit_of(&app, &id).into_iter().find(|e| e["type"] == "repo.attached").expect("저장소를 연결해야 한다");
    assert_eq!(attached["branch"], format!("nexus/{id}"));
    let out = std::process::Command::new("git").arg("-C").arg(&base).args(["worktree", "list", "--porcelain"]).output().unwrap();
    let worktrees = String::from_utf8_lossy(&out.stdout).replace('\\', "/");
    assert!(worktrees.contains(&format!("runs/{id}/workspace")), "{worktrees}");
    assert!(!branches(&base).contains("nexus/"), "원본의 브랜치는 건드리지 않는다: {}", branches(&base));
    let (text, error) = tool_text(&mcp_call(&app, &kim, "get_changes", serde_json::json!({ "run_id": id })).await);
    assert!(!error && text.contains(&format!("결과 브랜치: nexus/{id}")), "{text}");
    // 올릴 수 있는 프로젝트(push_remote 가 있다)면 올리기 페이지 주소를 준다.
    let publish = format!("{PUBLIC_URL}/publish/{id}");
    assert_eq!(field(&text, "publish_url"), Some(publish.clone()), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": id, "wait_seconds": 0 })).await);
    assert_eq!(field(&text, "publish_url"), Some(publish), "{text}");
    app.built.control.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn viewer_cannot_start_or_stop() {
    let app = remote_app("run-viewer");
    let viewer = token_for(&app, "park", "viewer").await;
    let kim = token_for(&app, "kim", "member").await;
    let (id, _) = start_remote_sop(&app, &kim, sop_args("멈출 실행")).await;
    let before = run_count(&app);
    for (tool, args) in [("start_sop", sop_args("보는 사람")), ("stop_run", serde_json::json!({ "run_id": id }))] {
        let body = serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": tool, "arguments": args } });
        let (status, headers, body) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{tool}: {body}");
        assert_insufficient_scope(&headers, "nexus:run");
        assert!(body["error_description"].as_str().unwrap_or_default().contains("nexus:run"), "{body}");
    }
    assert_eq!(run_count(&app), before);
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "run.stopped"));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn only_the_starter_can_stop_or_message() {
    let app = remote_app("run-owner");
    add_echo_engine(&app);
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    let chat = start_remote_chat(&app, &kim).await;
    let (sop, _) = start_remote_sop(&app, &kim, sop_args("김의 실행")).await;
    until_status(&app, &kim, &sop, "waiting_approval").await;

    // 다른 팀원은 지시하거나 멈출 수 없다(읽기는 된다).
    let (text, error) = tool_text(&mcp_call(&app, &lee, "send_message", serde_json::json!({ "run_id": chat, "text": "끼어들기" })).await);
    assert!(error && text.contains("시작한 사람"), "{text}");
    for id in [&chat, &sop] {
        let (text, error) = tool_text(&mcp_call(&app, &lee, "stop_run", serde_json::json!({ "run_id": id })).await);
        assert!(error && text.contains("시작한 사람"), "{text}");
    }
    assert!(!audit_of(&app, &chat).iter().any(|e| e["type"] == "chat.user"));
    assert!(!audit_of(&app, &sop).iter().any(|e| e["type"] == "run.stopped"));
    // 로컬에서 시작한 실행은 원격에서 멈출 수 없다(찾을 수 없다).
    let local = start_local_run(&app).await;
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": local })).await);
    assert!(error && text.contains("찾을 수 없"), "{text}");

    // 시작한 사람은 된다. 지시는 요청자를 남긴다.
    let (text, error) = tool_text(&mcp_call(&app, &kim, "send_message", serde_json::json!({ "run_id": chat, "text": "안녕", "wait_seconds": 5 })).await);
    assert!(!error, "{text}");
    assert_eq!(field(&text, "run_id").as_deref(), Some(chat.as_str()), "{text}");
    let asked = audit_of(&app, &chat).into_iter().find(|e| e["type"] == "chat.user").unwrap();
    assert_eq!(asked["by"]["accountId"], "kim", "{asked}");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": sop })).await);
    assert!(!error, "{text}");
    until_status(&app, &kim, &sop, "stopped").await;
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": chat })).await);
    assert!(!error, "{text}");

    // 누가 멈췄는지는 계정 감사 기록에 남는다(실행 id 만). 거절된 중지는 남지 않는다.
    let audit = std::fs::read_to_string(app.data.join("remote").join("audit.jsonl")).unwrap();
    let stops: Vec<serde_json::Value> =
        audit.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).filter(|e| e["kind"] == "run.stopped").collect();
    assert_eq!(stops.len(), 2, "{audit}");
    for (entry, id) in stops.iter().zip([&sop, &chat]) {
        assert_eq!(entry["account_id"], "kim", "{entry}");
        assert_eq!(entry["detail"], id.as_str(), "{entry}");
    }
    assert!(!stops.iter().any(|e| e["account_id"] == "lee"), "{audit}");
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn max_active_runs_refuses_the_fourth() {
    let app = remote_app("run-limit");
    add_echo_engine(&app);
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    // 지시를 기다리는 대화는 세지 않는다: 대화가 있어도 SOP 세 개를 시작할 수 있다.
    let chat = start_remote_chat(&app, &kim).await;
    let mut ids = Vec::new();
    for n in 0..3 {
        ids.push(start_remote_sop(&app, &kim, sop_args(&format!("일 {n}"))).await.0);
    }
    // 로컬에서 시작한 실행도 세지 않는다.
    start_local_run(&app).await;
    let before = run_count(&app);
    for token in [&kim, &lee] {
        let (text, error) = tool_text(&mcp_call(&app, token, "start_sop", sop_args("네 번째")).await);
        assert!(error && text.contains("3"), "{text}");
    }
    let (text, error) = tool_text(&mcp_call(&app, &kim, "send_message", serde_json::json!({ "run_id": chat, "text": "해 줘" })).await);
    assert!(error && text.contains("3"), "{text}");
    assert_eq!(run_count(&app), before);
    assert!(!audit_of(&app, &chat).iter().any(|e| e["type"] == "chat.user"));

    // 하나를 멈추면 다시 시작할 수 있다.
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": ids[0] })).await);
    assert!(!error, "{text}");
    until_status(&app, &kim, &ids[0], "stopped").await;
    start_remote_sop(&app, &kim, sop_args("자리가 났다")).await;
    app.built.control.shutdown().await;
}

/// 계정마다 원격으로 시작해 지우지 않은 실행 수에 상한(`max_stored_runs`)이 있다. 닿으면 그 계정의 `start_chat` 과
/// `start_sop` 을 거절하고, 다른 계정과 이미 있는 실행의 지시는 막지 않는다. 소유자가 실행을 지우면 다시 시작할 수 있다.
#[tokio::test]
async fn max_stored_runs_refuses_new_runs_per_account() {
    let app = app_with("stored-limit", Some(&format!("{}max_stored_runs = 2\n", remote_toml())));
    add_echo_engine(&app);
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    let first = start_remote_chat(&app, &kim).await;
    let second = start_remote_chat(&app, &kim).await;
    // 로컬에서 시작한 실행은 세지 않는다.
    start_local_run(&app).await;

    let before = run_count(&app);
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_chat", serde_json::json!({ "engine": "echo" })).await);
    assert!(error && text.contains("max_stored_runs") && text.contains("2개") && text.contains("Studio"), "{text}");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_sop", sop_args("세 번째")).await);
    assert!(error && text.contains("max_stored_runs"), "{text}");
    assert_eq!(run_count(&app), before, "거절하면 실행을 만들지 않는다");

    // 다른 계정은 시작할 수 있고, 이미 있는 실행에는 지시할 수 있다.
    start_remote_chat(&app, &lee).await;
    let (text, _) = tool_text(&mcp_call(&app, &kim, "send_message", serde_json::json!({ "run_id": first, "text": "해 줘", "wait_seconds": 0 })).await);
    assert!(!text.contains("max_stored_runs"), "{text}");
    assert!(audit_of(&app, &first).iter().any(|e| e["type"] == "chat.user"), "지시가 기록되지 않았다");

    // 소유자가 Studio 에서 실행을 지우면 자리가 난다.
    let request = Request::post(format!("/api/runs/{second}/delete"))
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    start_remote_chat(&app, &kim).await;
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn too_long_goal_is_refused_like_the_local_api() {
    let app = remote_app("run-long");
    let kim = token_for(&app, "kim", "member").await;
    let goal = "가".repeat(nexus_core::brief::BRIEF_LIMIT + 1);
    let before = run_count(&app);
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_sop", sop_args(&goal)).await);
    assert!(error, "{text}");
    assert_eq!(run_count(&app), before);

    let body = serde_json::json!({ "sopId": "fullstack-feature", "goal": goal });
    let request = Request::post("/api/runs")
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let local = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["error"].as_str().unwrap().to_string();
    assert_eq!(text, local);
    assert_eq!(run_count(&app), before);
}

#[tokio::test]
async fn list_runs_shows_fresh_chats_and_everything_to_viewers() {
    let app = remote_app("run-list");
    add_echo_engine(&app);
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    let viewer = token_for(&app, "park", "viewer").await;
    let chat = start_remote_chat(&app, &kim).await;
    let (sop, _) = start_remote_sop(&app, &lee, sop_args("이의 실행")).await;
    until_status(&app, &lee, &sop, "waiting_approval").await;

    // 지시가 하나도 없는 대화도 시작한 사람의 목록에 나온다.
    let (text, error) = tool_text(&mcp_call(&app, &kim, "list_runs", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains(&chat) && !text.contains(&sop), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &lee, "list_runs", serde_json::json!({})).await);
    assert!(!text.contains(&chat) && text.contains(&sop), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &lee, "list_runs", serde_json::json!({ "all": true })).await);
    assert!(text.contains(&chat) && text.contains(&sop), "{text}");
    for all in [false, true] {
        let (text, _) = tool_text(&mcp_call(&app, &viewer, "list_runs", serde_json::json!({ "all": all })).await);
        assert!(text.contains(&chat) && text.contains(&sop), "{text}");
        assert_no_local_paths(&app, &text);
    }
    app.built.control.shutdown().await;
}


#[tokio::test]
async fn approving_on_the_page_finishes_the_run() {
    let app = remote_app("page-approve");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("페이지로 승인")).await;
    let page = open_page(&mut browser, &app, &id).await;
    // 목표, 승인을 요청한 단계, 시뮬레이션 표시, 승인과 반려 폼
    for needle in ["페이지로 승인", "설계 승인", "시뮬레이션 에이전트", r#"value="approve""#, r#"value="reject""#, r#"name="reason""#] {
        assert!(page.body.contains(needle), "{needle}: {}", page.body);
    }
    assert_no_local_paths(&app, &page.body);

    let done = browser.submit(&app.public(), &approve_path(&id), &page.body, &[("decision", "approve")]).await;
    assert_eq!(done.location(), approve_path(&id));
    until_status(&app, &kim, &id, "completed").await;
    let resolved = audit_of(&app, &id).into_iter().find(|e| e["type"] == "approval.resolved").unwrap();
    assert_eq!(resolved["approved"], true, "{resolved}");
    assert_eq!(resolved["by"]["accountId"], "kim", "{resolved}");
    // 끝난 실행의 페이지는 지금 상태를 보여 주고 승인 폼이 없다.
    let page = open_page(&mut browser, &app, &id).await;
    assert!(page.body.contains("완료") && !page.body.contains(r#"value="approve""#), "{}", page.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn bearer_tokens_cannot_approve() {
    let app = remote_app("page-bearer");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("토큰으로 승인")).await;
    let page = open_page(&mut browser, &app, &id).await;
    let csrf = hidden_fields(&page.body).into_iter().find(|(name, _)| name == "csrf").unwrap().1;
    let bearer = format!("Bearer {kim}");
    let form = [("csrf", csrf.as_str()), ("step_id", "approve"), ("decision", "approve")];
    let reply = post_form(&app, &approve_path(&id), &[("authorization", &bearer)], &form).await;
    assert!(reply.location().starts_with("/login?"), "{:?}", reply.headers);
    let request = Request::get(approve_path(&id)).header("host", PUBLIC_HOST).header("authorization", &bearer).body(Body::empty()).unwrap();
    let reply = send_request(&app.public(), request).await;
    assert!(reply.location().starts_with("/login?"), "{:?}", reply.headers);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "approval.resolved"));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn csrf_is_required() {
    let app = remote_app("page-csrf");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("CSRF")).await;
    let page = open_page(&mut browser, &app, &id).await;
    let public = app.public();
    // 토큰 없이, 틀린 토큰으로 보내면 403 페이지다.
    let without = browser.submit(&public, &approve_path(&id), "", &[("step_id", "approve"), ("decision", "approve")]).await;
    assert_eq!(without.status, StatusCode::FORBIDDEN, "{}", without.body);
    let wrong = browser.submit(&public, &approve_path(&id), "", &[("csrf", "x"), ("step_id", "approve"), ("decision", "approve")]).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
    let rework = browser.submit(&public, &format!("{}/rework", approve_path(&id)), "", &[]).await;
    assert_eq!(rework.status, StatusCode::FORBIDDEN, "{}", rework.body);
    // 다른 출처에서 보낸 폼은 토큰이 맞아도 받지 않는다.
    let csrf = hidden_fields(&page.body).into_iter().find(|(name, _)| name == "csrf").unwrap().1;
    let cookies: Vec<String> = browser.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let cookie = cookies.join("; ");
    let form = [("csrf", csrf.as_str()), ("step_id", "approve"), ("decision", "approve")];
    let foreign = post_form(&app, &approve_path(&id), &[("cookie", &cookie), ("origin", "https://evil.example")], &form).await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN, "{}", foreign.body);
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "approval.resolved"));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn another_member_cannot_approve() {
    let app = remote_app("page-other");
    let kim = token_for(&app, "kim", "member").await;
    let (_, mut lee) = token_and_browser(&app, "lee", "member").await;
    let id = waiting_run(&app, &kim, sop_args("김의 승인")).await;
    let public = app.public();
    let page = lee.get(&public, &approve_path(&id)).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{}", page.body);
    assert!(page.body.contains("시작한 사람") && !page.body.contains("김의 승인"), "{}", page.body);
    // 이의 세션 토큰(계정 화면의 것)으로 보내도 거절된다.
    let account = lee.get(&public, "/account").await;
    let done = lee.submit(&public, &approve_path(&id), &account.body, &[("step_id", "approve"), ("decision", "approve")]).await;
    assert_eq!(done.status, StatusCode::FORBIDDEN, "{}", done.body);
    let rework = lee.submit(&public, &format!("{}/rework", approve_path(&id)), &account.body, &[]).await;
    assert_eq!(rework.status, StatusCode::FORBIDDEN, "{}", rework.body);
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "approval.resolved"));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn local_runs_have_no_page() {
    let app = remote_app("page-local");
    let (_, mut browser) = token_and_browser(&app, "kim", "member").await;
    let local = start_local_run(&app).await;
    let public = app.public();
    for id in [local.as_str(), "0123456789ab", "nope"] {
        let page = browser.get(&public, &approve_path(id)).await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "{id}: {}", page.body);
        assert!(page.body.contains("찾을 수 없"), "{}", page.body);
    }
    let account = browser.get(&public, "/account").await;
    let done = browser.submit(&public, &approve_path(&local), &account.body, &[("step_id", "approve"), ("decision", "approve")]).await;
    assert_eq!(done.status, StatusCode::NOT_FOUND, "{}", done.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn approve_page_is_behind_the_host_guard() {
    let app = remote_app("page-host");
    let public = app.public();
    for host in [Some("evil.example"), Some(LOCAL_HOST), Some("localhost:4788"), None] {
        for method in ["GET", "POST"] {
            let (status, _) = send(&public, method, "/approve/0123456789ab", host).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {host:?}");
        }
        let (status, _) = send(&public, "POST", "/approve/0123456789ab/rework", host).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{host:?}");
    }
    // 세션이 없으면 로그인으로 보내고, 로그인한 뒤 이 페이지로 돌아온다.
    let (status, _) = send(&public, "GET", "/approve/0123456789ab", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn reject_then_rework_resumes() {
    let app = remote_app("page-rework");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("반려 뒤 다시")).await;
    let public = app.public();
    let page = open_page(&mut browser, &app, &id).await;
    // 사유는 로컬과 같이 2,000자까지다.
    let long = "가".repeat(2_001);
    let refused = browser.submit(&public, &approve_path(&id), &page.body, &[("decision", "reject"), ("reason", &long)]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert!(refused.body.contains("2,000"), "{}", refused.body);
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");

    let reason = "<i>캐시</i> 설명을 더하세요";
    let done = browser.submit(&public, &approve_path(&id), &page.body, &[("decision", "reject"), ("reason", reason)]).await;
    assert_eq!(done.location(), approve_path(&id));
    until_status(&app, &kim, &id, "failed").await;
    let resolved = audit_of(&app, &id).into_iter().find(|e| e["type"] == "approval.resolved").unwrap();
    assert_eq!((resolved["approved"].clone(), resolved["reason"].clone()), (serde_json::json!(false), serde_json::json!(reason)));
    assert_eq!(resolved["by"]["accountId"], "kim", "{resolved}");

    // 반려로 끝난 실행을 다시 열면 사유와 "다시 시키기" 버튼이 있다.
    let page = open_page(&mut browser, &app, &id).await;
    assert!(page.body.contains("반려 사유를 반영해 다시 시키기"), "{}", page.body);
    assert!(page.body.contains("&lt;i&gt;캐시&lt;/i&gt;") && !page.body.contains("<i>캐시"), "{}", page.body);
    let again = browser.submit(&public, &format!("{}/rework", approve_path(&id)), &page.body, &[]).await;
    assert_eq!(again.location(), approve_path(&id));
    until_status(&app, &kim, &id, "waiting_approval").await;
    let resumed = audit_of(&app, &id).into_iter().find(|e| e["type"] == "run.resumed").expect("재개해야 한다");
    assert_eq!(resumed["by"]["accountId"], "kim", "{resumed}");
    // 다시 요청한 승인이면 반려 사유를 함께 보여 준다. 진행 중인 실행은 다시 시키지 않는다.
    let page = open_page(&mut browser, &app, &id).await;
    assert!(page.body.contains(r#"value="approve""#) && page.body.contains("&lt;i&gt;캐시"), "{}", page.body);
    let twice = browser.submit(&public, &format!("{}/rework", approve_path(&id)), &page.body, &[]).await;
    assert_eq!(twice.status, StatusCode::CONFLICT, "{}", twice.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn design_previews_are_shown_as_escaped_source() {
    let app = remote_app("page-preview");
    let sop = std::fs::read_to_string(app.root.join("sops/fullstack-feature.yaml")).unwrap();
    let sop = sop.replacen("id: fullstack-feature", "id: preview-feature", 1).replacen(
        "    gate: approval\n",
        "    gate: approval\n    design_previews:\n      - { title: 메인 화면, path: docs/design/main.html }\n",
        1,
    );
    std::fs::write(app.root.join("sops/preview-feature.yaml"), sop).unwrap();
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, serde_json::json!({ "sop_id": "preview-feature", "goal": "시안 보기" })).await;
    let design = app.data.join("runs").join(&id).join("workspace/docs/design");
    std::fs::create_dir_all(&design).unwrap();
    std::fs::write(design.join("main.html"), "<h1>시안</h1><script>alert(document.cookie)</script>").unwrap();

    let page = open_page(&mut browser, &app, &id).await;
    assert!(page.body.contains("메인 화면") && page.body.contains("docs/design/main.html"), "{}", page.body);
    assert!(page.body.contains("&lt;script&gt;alert(document.cookie)&lt;/script&gt;"), "{}", page.body);
    assert!(!page.body.contains("<script") && !page.body.contains("<h1>시안"), "{}", page.body);
    assert!(page.body.contains("그린 화면은 이 PC 의 Studio 에서만 볼 수 있습니다"), "{}", page.body);
    assert!(page.body.contains("<pre>"), "{}", page.body);
    // 응답 CSP 는 authgate 의 페이지(로그인)와 같다.
    let login = browser.get(&app.public(), "/login").await;
    let csp = |reply: &Reply| reply.headers.get("content-security-policy").map(|v| v.to_str().unwrap().to_string());
    assert!(csp(&login).is_some());
    assert_eq!(csp(&page), csp(&login));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn goal_text_is_escaped() {
    let app = remote_app("page-goal");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let goal = r#"<img src=x onerror="alert(1)"> & '목표'"#;
    let id = waiting_run(&app, &kim, sop_args(goal)).await;
    let page = open_page(&mut browser, &app, &id).await;
    assert!(page.body.contains("&lt;img src=x onerror=&quot;alert(1)&quot;&gt; &amp; &#39;목표&#39;"), "{}", page.body);
    assert!(!page.body.contains("<img"), "{}", page.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn a_member_lowered_to_viewer_cannot_approve() {
    let app = remote_app("page-viewer");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("역할이 바뀐다")).await;
    let page = open_page(&mut browser, &app, &id).await;
    app.gate().admin().set_role("kim", "viewer").unwrap();

    // 자기 실행이라 읽을 수는 있지만 승인·반려 폼이 없고, 보내면 403 이다.
    let shown = open_page(&mut browser, &app, &id).await;
    assert!(shown.body.contains("보는 사람(viewer)") && shown.body.contains("역할이 바뀐다"), "{}", shown.body);
    assert!(!shown.body.contains(r#"value="approve""#), "{}", shown.body);
    let public = app.public();
    let done = browser.submit(&public, &approve_path(&id), &page.body, &[("decision", "approve")]).await;
    assert_eq!(done.status, StatusCode::FORBIDDEN, "{}", done.body);
    let rework = browser.submit(&public, &format!("{}/rework", approve_path(&id)), &page.body, &[]).await;
    assert_eq!(rework.status, StatusCode::FORBIDDEN, "{}", rework.body);
    // 승인한 기록이 남지 않았다.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "approval.resolved"));
    app.built.control.shutdown().await;
}

/// 로컬 API 로 호스트 실행 하네스의 대화를 만든다. 실행 id.
async fn start_local_host_chat(app: &RemoteApp) -> String {
    let body = serde_json::json!({ "engine": "echo", "harnessToml": "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n" });
    let request = Request::post("/api/chat")
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["sessionId"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn host_runtime_is_refused_without_the_opt_in() {
    let app = remote_app("host-refused");
    add_echo_engine(&app);
    // 루트 harness.toml 에 runtime 이 없으면 호스트 실행이다.
    std::fs::write(app.root.join("harness.toml"), "[sandbox]\nallowed_commands = ['node']\n").unwrap();
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let before = run_count(&app);
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_sop", sop_args("호스트에서")).await);
    assert!(error && text.contains("allow_host_runtime"), "{text}");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "start_chat", serde_json::json!({ "engine": "echo" })).await);
    assert!(error && text.contains("allow_host_runtime"), "{text}");
    assert_eq!(run_count(&app), before, "실행 기록 폴더가 생기면 안 된다");

    // 이미 있는 실행도 고정한 하네스가 호스트 실행이면 지시할 수 없다.
    let chat = start_local_host_chat(&app).await;
    mark_remote(&app, &chat, "kim");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "send_message", serde_json::json!({ "run_id": chat, "text": "해 줘" })).await);
    assert!(error && text.contains("allow_host_runtime"), "{text}");
    assert!(!audit_of(&app, &chat).iter().any(|e| e["type"] == "chat.user"));

    // 반려로 끝난 호스트 실행은 다시 시킬 수 없다.
    let id = remote_run(&app, "kim").await;
    until_status(&app, &kim, &id, "waiting_approval").await;
    let public = app.public();
    let page = open_page(&mut browser, &app, &id).await;
    let done = browser.submit(&public, &approve_path(&id), &page.body, &[("decision", "reject"), ("reason", "다시")]).await;
    assert_eq!(done.location(), approve_path(&id));
    until_status(&app, &kim, &id, "failed").await;
    let page = open_page(&mut browser, &app, &id).await;
    let again = browser.submit(&public, &format!("{}/rework", approve_path(&id)), &page.body, &[]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN, "{}", again.body);
    assert!(again.body.contains("allow_host_runtime"), "{}", again.body);
    assert!(!audit_of(&app, &id).iter().any(|e| e["type"] == "run.resumed"));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn host_runtime_works_with_the_opt_in() {
    let app = app_with("host-allowed", Some(&format!("{}allow_host_runtime = true\n", remote_toml())));
    add_echo_engine(&app);
    std::fs::write(app.root.join("harness.toml"), "[sandbox]\nallowed_commands = ['node']\n").unwrap();
    let kim = token_for(&app, "kim", "member").await;
    let (id, _) = start_remote_sop(&app, &kim, sop_args("허용한 호스트")).await;
    assert_eq!(snapshot_of(&app, &id)["harness"]["sandbox"]["runtime"], "host");
    let chat = start_remote_chat(&app, &kim).await;
    let (text, error) = tool_text(&mcp_call(&app, &kim, "send_message", serde_json::json!({ "run_id": chat, "text": "안녕", "wait_seconds": 5 })).await);
    assert!(!error, "{text}");
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn an_uppercase_run_id_does_not_open_a_second_copy() {
    let app = remote_app("upper-id");
    let viewer = token_for(&app, "park", "viewer").await;
    let kim = token_for(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("대문자")).await;
    let log = std::fs::read_to_string(app.data.join("runs").join(&id).join("audit.jsonl")).unwrap();
    let upper = id.to_ascii_uppercase();
    assert_ne!(upper, id, "id 에 a-f 가 하나도 없으면 시험이 되지 않는다");
    for tool in ["get_run", "get_changes", "list_files"] {
        let (text, error) = tool_text(&mcp_call(&app, &viewer, tool, serde_json::json!({ "run_id": upper, "wait_seconds": 0 })).await);
        assert!(error && text.contains("찾을 수 없"), "{tool}: {text}");
    }
    let local = Request::get(format!("/api/runs/{upper}/events")).header("host", LOCAL_HOST).body(Body::empty()).unwrap();
    let reply = send_request(&app.built.local, local).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);
    assert_eq!(std::fs::read_to_string(app.data.join("runs").join(&id).join("audit.jsonl")).unwrap(), log, "실행 기록이 바뀌면 안 된다");
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn post_only_pages_redirect_to_their_page_on_get() {
    let app = remote_app("get-redirect");
    let id = "0123456789ab";
    for (path, parent) in [(format!("/approve/{id}/rework"), format!("/approve/{id}")), (format!("/publish/{id}/push"), format!("/publish/{id}"))] {
        let reply = send_request(&app.public(), Request::get(&path).header("host", PUBLIC_HOST).body(Body::empty()).unwrap()).await;
        assert_eq!(reply.location(), parent, "{path}");
    }
    for bad in ["/approve/0123456789AB/rework", "/publish/..%2f..%2fx/push"] {
        let reply = send_request(&app.public(), Request::get(bad).header("host", PUBLIC_HOST).body(Body::empty()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{bad}");
    }
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn stale_and_repeated_approval_forms_are_refused() {
    let app = remote_app("page-stale");
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = waiting_run(&app, &kim, sop_args("본 것만 승인")).await;
    let public = app.public();
    let first = open_page(&mut browser, &app, &id).await;
    assert!(first.body.contains(r#"name="seq""#), "{}", first.body);
    let done = browser.submit(&public, &approve_path(&id), &first.body, &[("decision", "reject"), ("reason", "다시")]).await;
    assert_eq!(done.location(), approve_path(&id));
    until_status(&app, &kim, &id, "failed").await;
    let page = open_page(&mut browser, &app, &id).await;
    let again = browser.submit(&public, &format!("{}/rework", approve_path(&id)), &page.body, &[]).await;
    assert_eq!(again.location(), approve_path(&id));
    until_status(&app, &kim, &id, "waiting_approval").await;

    // 앞서 연 탭의 폼(같은 단계, 지난 요청)으로는 새 요청을 승인하지 못한다.
    let stale = browser.submit(&public, &approve_path(&id), &first.body, &[("decision", "approve")]).await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{}", stale.body);
    assert_eq!(status_now(&app, &kim, &id).await, "waiting_approval");

    // 지금 요청은 한 번만 답한다. 같은 폼을 다시 보내면 거절한다.
    let current = open_page(&mut browser, &app, &id).await;
    let ok = browser.submit(&public, &approve_path(&id), &current.body, &[("decision", "approve")]).await;
    assert_eq!(ok.location(), approve_path(&id));
    let twice = browser.submit(&public, &approve_path(&id), &current.body, &[("decision", "reject"), ("reason", "늦은 반려")]).await;
    assert_eq!(twice.status, StatusCode::CONFLICT, "{}", twice.body);
    // 승인 기록은 페이지가 답한 뒤 엔진이 남긴다. 실행이 끝날 때까지 기다린 뒤 센다.
    until_status(&app, &kim, &id, "completed").await;
    let answers = audit_of(&app, &id).into_iter().filter(|e| e["type"] == "approval.resolved").count();
    assert_eq!(answers, 2, "반려 한 번, 승인 한 번만 남는다");
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn rework_counts_toward_max_active_runs() {
    let app = app_with("rework-limit", Some(&format!("{}max_active_runs = 1\n", remote_toml())));
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let first = waiting_run(&app, &kim, sop_args("첫 번째")).await;
    let public = app.public();
    let page = open_page(&mut browser, &app, &first).await;
    browser.submit(&public, &approve_path(&first), &page.body, &[("decision", "reject"), ("reason", "다시")]).await;
    until_status(&app, &kim, &first, "failed").await;
    // 다른 실행이 자리를 차지했다(승인 대기도 진행 중으로 센다).
    let second = waiting_run(&app, &kim, sop_args("두 번째")).await;
    let page = open_page(&mut browser, &app, &first).await;
    let refused = browser.submit(&public, &format!("{}/rework", approve_path(&first)), &page.body, &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(refused.body.contains("max_active_runs") && refused.body.contains("승인을 기다리는"), "{}", refused.body);
    assert!(!audit_of(&app, &first).iter().any(|e| e["type"] == "run.resumed"));
    assert_eq!(status_now(&app, &kim, &first).await, "failed");
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": second })).await);
    assert!(!error, "{text}");
    app.built.control.shutdown().await;
}
