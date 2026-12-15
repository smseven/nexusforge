//! 실행 결과를 다루는 API: 승인 검토 자료, 되돌리기, 내보내기, 고정, 대화로 이어 가기, 브리프 파일, 엔진 모델, 알림.
//! 시뮬레이션 에이전트와 호스트 하네스로 돌려 엔진 CLI 와 Docker 없이 확인한다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use nexus_server::{build, AppConfig, Control, Notice};
use serde_json::{json, Value};
use tower::ServiceExt as _;

const HARNESS: &str = "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n[guardrails]\nblocked_commands = ['git push -f', 'git push --force', 'rm -rf', 'DROP TABLE']\nblocked_paths = ['.env', '.git']\n[hooks]\npre_exit = ['node --test --experimental-test-coverage']\n[hooks.post_edit]\njavascript = ['node --check {file}']\n";

struct App {
    router: Router,
    control: Control,
    data: PathBuf,
    root: PathBuf,
    notices: Arc<Mutex<Vec<Notice>>>,
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// 프로젝트 콘텐츠의 사본으로 서버를 만든다. 모델 추가처럼 콘텐츠를 고치는 API 를 시험해도 저장소가 바뀌지 않는다.
fn app(name: &str) -> App {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = std::env::temp_dir().join(format!("nexus-workflow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, data) = (base.join("root"), base.join("data"));
    for dir in ["sops", "skills", "templates"] {
        copy_dir(&project.join(dir), &root.join(dir));
    }
    for file in ["harness.toml", "engines.toml"] {
        std::fs::copy(project.join(file), root.join(file)).unwrap();
    }
    std::fs::create_dir_all(&data).unwrap();
    let notices = Arc::new(Mutex::new(Vec::new()));
    let sink = notices.clone();
    let cfg = AppConfig { root: root.clone(), data: data.clone(), studio: base.join("studio"), pace_ms: 0 };
    let (router, control) = build(cfg, Some(Arc::new(move |notice| sink.lock().unwrap().push(notice))));
    App { router, control, data, root, notices }
}

impl App {
    async fn raw(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(uri).header("host", "127.0.0.1:4777");
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        let request = request.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        (status, axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap().to_vec())
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let (status, bytes) = self.raw("GET", uri, None).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let (status, bytes) = self.raw("POST", uri, Some(body)).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn events(&self, id: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(self.data.join("runs").join(id).join("audit.jsonl")).unwrap_or_default();
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    async fn until(&self, id: &str, kind: &str, count: usize) {
        for _ in 0..1500 {
            if self.events(id).iter().filter(|e| e["type"] == kind).count() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{kind} {count}번을 기다렸지만 오지 않았다: {:#?}", self.events(id).last());
    }

    async fn start(&self) -> String {
        let body = json!({ "sopId": "fullstack-feature", "goal": "슬러그 기능\n자세한 설명", "harnessToml": HARNESS });
        let (code, started) = self.post("/api/runs", body).await;
        assert_eq!(code, StatusCode::OK, "{started}");
        let id = started["runId"].as_str().unwrap().to_string();
        self.until(&id, "approval.requested", 1).await;
        id
    }

    async fn approve(&self, id: &str) {
        let step = self.events(id).iter().rev().find(|e| e["type"] == "approval.requested").unwrap()["stepId"].clone();
        let (code, body) = self.post(&format!("/api/runs/{id}/approval"), json!({ "stepId": step, "approved": true })).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn a_finished_run_can_be_reviewed_exported_pinned_rolled_back_and_resumed() {
    let app = app("flow");
    let id = app.start().await;
    let run = |path: &str| format!("/api/runs/{id}/{path}");

    // 승인 대기 중: 검토 자료를 볼 수 있고, 진행 중이라 되돌리거나 대화로 바꿀 수 없다.
    let (code, review) = app.get(&run("review")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(review["review"]["stepId"].is_string() && review["review"]["rework"].is_null(), "{review}");
    assert_eq!(app.control.active(), 1);
    let first = app.events(&id).iter().find(|e| e["type"] == "checkpoint.saved").unwrap()["seq"].clone();
    assert_eq!(app.post(&run("restore"), json!({ "seq": first })).await.0, StatusCode::CONFLICT);

    app.approve(&id).await;
    app.until(&id, "run.completed", 1).await;
    assert_eq!(app.control.active(), 0);
    let titles: Vec<&str> = app.notices.lock().unwrap().iter().map(|n| n.title).collect();
    assert_eq!(titles, ["승인이 필요합니다", "SOP 실행을 마쳤습니다"]);
    assert_eq!(app.notices.lock().unwrap()[0].body, "슬러그 기능");

    let (_, files) = app.get(&run("files")).await;
    let count = files["files"].as_array().unwrap().len();
    assert!(count > 0);
    let (code, zip) = app.raw("GET", &run("archive"), None).await;
    assert!(code == StatusCode::OK && zip.starts_with(b"PK"));
    let out = app.data.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (code, exported) = app.post(&run("export"), json!({ "path": out })).await;
    assert_eq!(code, StatusCode::OK, "{exported}");
    let target = PathBuf::from(exported["path"].as_str().unwrap());
    assert!(target.join(files["files"][0]["path"].as_str().unwrap()).is_file());
    assert_eq!(app.post(&run("export"), json!({ "path": "relative" })).await.0, StatusCode::BAD_REQUEST);

    // 고정한 실행은 지워지지 않는다.
    assert_eq!(app.post(&run("pin"), json!({ "pinned": true })).await.0, StatusCode::OK);
    assert_eq!(app.get("/api/runs").await.1["runs"][0]["pinned"], true);
    assert_eq!(app.post(&run("delete"), json!({})).await.0, StatusCode::CONFLICT);
    app.post(&run("pin"), json!({ "pinned": false })).await;

    // 첫 체크포인트로 되돌리면 멈춤이 되고, 재개하면 그 다음 단계부터 다시 해 완료까지 간다.
    assert_eq!(app.post(&run("restore"), json!({ "seq": 1 })).await.0, StatusCode::CONFLICT, "체크포인트가 아닌 이벤트");
    let (code, body) = app.post(&run("restore"), json!({ "seq": first })).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(app.get(&run("files")).await.1["files"].as_array().unwrap().len() < count);
    assert_eq!(app.get("/api/runs").await.1["runs"][0]["status"], "stopped");
    assert_eq!(app.post(&run("resume"), json!({})).await.0, StatusCode::OK);
    app.until(&id, "approval.requested", 2).await;
    app.approve(&id).await;
    app.until(&id, "run.completed", 2).await;

    let (_, stats) = app.get("/api/stats").await;
    assert_eq!((stats["simulated"]["runs"].as_u64(), stats["real"]["runs"].as_u64()), (Some(1), Some(0)), "{stats}");

    // 쓸 수 없는 엔진으로는 대화로 바꾸지 않는다. 실행은 그대로 남는다.
    assert_eq!(app.post(&run("chat"), json!({ "engine": "none" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.get("/api/runs").await.1["runs"][0]["kind"], "sop");

    // 설치된 것처럼 보이는 엔진으로 이어 가면 같은 실행이 대화가 된다.
    let engines = app.root.join("engines.toml");
    let text = std::fs::read_to_string(&engines).unwrap();
    std::fs::write(&engines, format!("{text}\n[[engine]]\nid = \"echo\"\nname = \"Echo\"\ncommand = \"node -e 0\"\n")).unwrap();
    let (code, chat) = app.post(&run("chat"), json!({ "engine": "echo" })).await;
    assert_eq!(code, StatusCode::OK, "{chat}");
    assert_eq!(chat["sessionId"], id.as_str());
    let (_, config) = app.get(&run("config")).await;
    assert_eq!((config["kind"].as_str(), config["engine"].as_str(), config["harnessName"].as_str()), (Some("chat"), Some("echo"), Some("generated")));
    let listed = app.get("/api/runs").await.1["runs"][0].clone();
    assert_eq!((listed["kind"].as_str(), listed["title"].as_str(), listed["live"].as_bool()), (Some("chat"), Some("슬러그 기능"), Some(true)));
    assert_eq!(app.post(&run("resume"), json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.post(&run("chat"), json!({ "engine": "echo" })).await.0, StatusCode::BAD_REQUEST);
    // 대화가 된 뒤에도 SOP 때의 체크포인트로 되돌릴 수 있다.
    assert_eq!(app.post(&run("restore"), json!({ "seq": first })).await.0, StatusCode::OK);
    assert_eq!(app.post(&run("delete"), json!({})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn shutdown_leaves_running_work_resumable() {
    let app = app("shutdown");
    let id = app.start().await;
    app.control.shutdown().await;
    assert_eq!(app.control.active(), 0);
    assert_eq!(app.events(&id).last().unwrap()["type"], "run.stopped");
}

#[tokio::test]
async fn shutdown_stops_preview_servers() {
    let app = app("preview-shutdown");
    let harness = "[sandbox]\nruntime = 'host'\n[preview]\ncommand = 'node server.js'\nready_timeout_ms = 20000\n";
    let (code, started) = app.post("/api/runs", json!({ "sopId": "fullstack-feature", "goal": "미리보기", "harnessToml": harness })).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = started["runId"].as_str().unwrap().to_string();
    app.until(&id, "approval.requested", 1).await;
    let (_, files) = app.get(&format!("/api/runs/{id}/files")).await;
    let workspace = PathBuf::from(files["workspace"].as_str().unwrap());
    let server_js = "require('http').createServer((q, s) => s.end('ok')).listen(Number(process.env.PORT), process.env.HOST);\n";
    std::fs::write(workspace.join("server.js"), server_js).unwrap();
    let (code, info) = app.post(&format!("/api/runs/{id}/preview/start"), json!({})).await;
    assert_eq!(code, StatusCode::OK, "{info}");
    let port = info["status"]["port"].as_u64().unwrap() as u16;
    let mut up = false;
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(up, "미리보기 서버가 떠야 한다");
    app.control.shutdown().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "끄면 미리보기 서버도 끝난다");
    assert!(app.get(&format!("/api/runs/{id}/preview")).await.1["status"].is_null(), "끈 미리보기는 목록에서 빠진다");
}

#[tokio::test]
async fn attachments_are_refused_for_simulated_runs_before_a_run_is_created() {
    let app = app("attach");
    let body = json!({ "sopId": "fullstack-feature", "goal": "g", "attachments": [{ "name": "a.md", "data": "IyBh" }] });
    assert_eq!(app.post("/api/runs", body).await.0, StatusCode::BAD_REQUEST);
    assert!(app.get("/api/runs").await.1["runs"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn brief_files_models_and_memory_change_only_what_was_asked() {
    let app = app("tools");
    let (_, numbered) = app.post("/api/brief/number", json!({ "prd": "### 인수 조건\n- 담는다" })).await;
    assert_eq!((numbered["prd"].as_str(), numbered["added"].as_u64()), (Some("### 인수 조건\n- AC-1: 담는다"), Some(1)));

    let folder = app.data.join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let brief = json!({ "summary": "빵집", "fields": { "prd": "본문" }, "picks": { "industry": "commerce" } });
    assert!(app.post("/api/brief/load", json!({ "path": folder })).await.1["brief"].is_null());
    assert_eq!(app.post("/api/brief/save", json!({ "path": folder, "brief": brief })).await.0, StatusCode::OK);
    assert_eq!(app.post("/api/brief/load", json!({ "path": folder })).await.1["brief"], brief);
    let other = json!({ "summary": "다른 것" });
    let (code, refused) = app.post("/api/brief/save", json!({ "path": folder, "brief": other })).await;
    assert_eq!((code, refused["exists"].as_bool()), (StatusCode::CONFLICT, Some(true)));
    assert_eq!(app.post("/api/brief/save", json!({ "path": folder, "brief": other, "overwrite": true })).await.0, StatusCode::OK);

    let models = |boot: &Value| boot["engines"][0]["models"].as_array().unwrap().len();
    let before = models(&app.get("/api/bootstrap").await.1);
    assert_eq!(app.post("/api/engines/claude/models", json!({ "id": "x; calc", "name": "나쁨" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.post("/api/engines/claude/models", json!({ "id": "claude-x", "name": "새 모델" })).await.0, StatusCode::OK);
    assert_eq!(models(&app.get("/api/bootstrap").await.1), before + 1);
    assert_eq!(app.post("/api/engines/claude/models/delete", json!({ "id": "claude-x" })).await.0, StatusCode::OK);
    assert_eq!(models(&app.get("/api/bootstrap").await.1), before);

    let store = nexus_core::memory::MemoryStore::new(&app.data);
    let id = store.add("늘 한국어로 답한다", "s").unwrap().id;
    let (_, listed) = app.get("/api/memory").await;
    assert_eq!((listed["entries"][0]["scope"].as_str(), listed["repo"].is_null()), (Some("global"), true));
    assert_eq!(app.post(&format!("/api/memory/{id}/move"), json!({ "scope": "global" })).await.0, StatusCode::BAD_REQUEST, "저장소가 없다");
    assert_eq!(app.post(&format!("/api/memory/{id}/delete"), json!({})).await.0, StatusCode::OK);
    assert!(store.list().is_empty());
}
