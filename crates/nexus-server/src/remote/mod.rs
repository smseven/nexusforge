//! 원격 접속의 공개 라우터. `remote.toml` 이 있고 `enabled = true` 일 때만 열린다.
//! 이 라우터에는 적힌 경로(authgate 의 OAuth·로그인 경로, bearer 로 지키는 `/mcp`, 이후 승인·올리기 페이지)만 올린다.
//! Studio 정적 파일과 `/api/*` 는 올리지 않고, 없는 경로는 404 다. `guard_local` 대신 `Gate::host_guard`
//! 가 `Host`·`Origin`·본문 한도를 본다. CORS 층은 두지 않는다.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use anyhow::Context as _;
use axum::Router;
use nexus_core::engine::Run;
use nexus_core::model::Actor;
use nexus_core::remote::{self, RemoteConfig};
use nexus_core::snapshot::RunSnapshot;

use super::{find_run, AppConfig, Shared};

mod mcp;
mod read;
mod summary;

/// 토큰의 대상(audience)이 되는 MCP 경로
const RESOURCE_PATH: &str = "/mcp";

/// 열린 원격 창구: 인증 서버와, 서버를 시작할 때 읽은 설정.
pub struct Remote {
    pub gate: authgate::Gate,
    pub config: RemoteConfig,
    /// 공개 라우터를 열 주소(`bind`, `port`)
    pub addr: SocketAddr,
}

/// 원격 요청을 받을 수 없는 이유
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // NotFound 밖의 이유는 실행 도구와 페이지(이후 작업)가 만든다.
pub enum RemoteError {
    /// 없거나 원격에서 볼 수 없는 것(로컬에서 시작한 실행 포함)
    NotFound,
    Forbidden(String),
    Conflict(String),
    Invalid(String),
}

/// `remote.toml` 을 읽어 원격 창구를 연다. 파일이 없거나 꺼져 있으면 None.
/// 설정이 틀렸거나(주소, 문법) 인증 서버를 열 수 없으면 오류다. 로컬 서버는 그와 상관없이 뜬다.
pub(crate) fn open(cfg: &AppConfig) -> anyhow::Result<Option<Remote>> {
    let Some(config) = remote::load(&cfg.root)? else { return Ok(None) };
    if !config.enabled {
        return Ok(None);
    }
    let ip: IpAddr = config
        .bind
        .parse()
        .with_context(|| format!("{} 의 bind 는 IP 주소여야 합니다: {:?}", remote::FILE, config.bind))?;
    let addr = SocketAddr::new(ip, config.port);
    let gate = authgate::Gate::open(authgate::Config {
        app_name: "NexusForge".into(),
        public_url: config.public_url.clone(),
        resource_path: RESOURCE_PATH.into(),
        data_dir: cfg.data.join("remote"),
        scopes: vec![
            ("nexus:read".into(), "목록과 결과 읽기".into()),
            ("nexus:run".into(), "실행 시작과 지시".into()),
        ],
        roles: vec![
            ("member".into(), vec!["nexus:read".into(), "nexus:run".into()]),
            ("viewer".into(), vec!["nexus:read".into()]),
        ],
        trusted_proxy: config.trusted_proxy,
        ..Default::default()
    })
    .with_context(|| format!("{} 오류", remote::FILE))?;
    Ok(Some(Remote { gate, config, addr }))
}

/// 공개 라우터. 원격 창구가 닫혀 있으면 모든 경로가 404 인 빈 라우터다.
/// authgate 의 층은 씌울 때 있던 경로에만 걸리므로, 모든 경로를 합친 뒤 마지막에 `host_guard` 를 씌운다.
/// `Gate::protect` 는 `Router::layer` 라서 그 라우터의 폴백에도 걸린다. 그대로 합치면 없는 경로가 404 대신 401 이
/// 되므로, 지킨 라우터를 `/mcp` 한 경로의 서비스(`any_service`)로만 올린다. 경로와 `Host` 는 그대로 넘어간다.
pub(crate) fn router(state: Shared) -> Router {
    let Some(remote) = &state.remote else { return Router::new() };
    let gate = &remote.gate;
    let mcp = gate.protect(mcp::service(state.clone()));
    let routes = Router::new().merge(gate.router()).route(RESOURCE_PATH, axum::routing::any_service(mcp));
    gate.host_guard(routes)
}

/// 글에서 이 PC 의 경로 하나를 지운다(`\` 와 `/` 두 표기 모두). 너무 짧은 값은 건드리지 않는다.
pub(crate) fn hide_path(text: String, path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    if path.chars().count() < 4 {
        return text;
    }
    let mut text = text;
    for form in [path.to_string(), path.replace('\\', "/"), path.replace('/', "\\")] {
        if text.contains(&form) {
            text = text.replace(&form, "<이 PC 의 경로>");
        }
    }
    text
}

/// 원격 도구의 결과와 오류에서 이 PC 의 경로(데이터 폴더, 콘텐츠 폴더, 프로젝트 원본)를 지운다.
/// 결과를 만들 때 경로를 넣지 않는 것이 먼저이고, 이것은 에이전트의 글이나 오류에 섞여 든 경로를 위한 그물이다.
pub(crate) fn scrub(state: &Shared, text: String) -> String {
    let mut paths = vec![state.cfg.data.to_string_lossy().into_owned(), state.cfg.root.to_string_lossy().into_owned()];
    let projects = state.remote.iter().flat_map(|r| r.config.projects.iter().cloned());
    let current = remote::projects(&state.cfg.root).unwrap_or_default();
    paths.extend(projects.chain(current).map(|p| p.repo_path.to_string_lossy().into_owned()));
    // 긴 경로부터 지워 안쪽 경로가 바깥 경로의 일부만 남기지 않게 한다.
    paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
    paths.into_iter().fold(text, |text, path| hide_path(text, &path))
}

/// 토큰의 계정을 실행 기록에 남길 요청자로 바꾼다.
#[allow(dead_code)] // 원격 도구(이후 작업)가 쓴다.
pub(crate) fn actor(identity: &authgate::Identity) -> Actor {
    Actor { account_id: identity.account_id.clone(), name: identity.name.clone() }
}

/// 원격으로 시작한 실행과 그 요청자를 찾는다. 요청자는 실행 설정 스냅샷(`run.json`)의 `requested_by` 다.
/// 로컬에서 시작한 실행(요청자 없음), 스냅샷을 읽을 수 없는 실행, 없는 실행은 모두 NotFound 다.
/// 요청자를 먼저 확인하므로, 원격 호출로 로컬 실행을 서버의 기억에 올리거나 되살리지 않는다.
pub(crate) fn remote_run(state: &Shared, id: &str) -> Result<(Arc<Run>, Actor), RemoteError> {
    // 실행 id 는 16진수 12자리다(`Run::open` 과 같은 규칙). 그 밖의 값은 경로로 쓰지 않는다.
    if id.len() != 12 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(RemoteError::NotFound);
    }
    let dir = state.cfg.data.join("runs").join(id);
    let actor = RunSnapshot::load(&dir).ok().and_then(|snapshot| snapshot.requested_by).ok_or(RemoteError::NotFound)?;
    let run = find_run(state, id).map_err(|_| RemoteError::NotFound)?;
    Ok((run, actor))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;

    use super::*;
    use crate::build_all;

    #[tokio::test]
    async fn remote_run_finds_only_runs_with_a_requester() {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let data = std::env::temp_dir().join(format!("nexus-remote-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        let cfg = AppConfig { root: project, data: data.clone(), studio: data.join("studio"), pace_ms: 0 };
        let built = build_all(cfg, None).unwrap();
        let state = built.control.0.clone();

        let body = r#"{"sopId":"fullstack-feature","goal":"원격 확인","harnessToml":"[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n"}"#;
        let request = Request::post("/api/runs")
            .header("host", "127.0.0.1:4777")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = built.local.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["runId"].as_str().unwrap().to_string();

        // 로컬에서 시작한 실행은 원격에서 보이지 않는다. 없는 실행, id 형식이 아닌 값도 같다.
        for missing in [id.as_str(), "0123456789ab", "../../etc"] {
            assert!(matches!(remote_run(&state, missing), Err(RemoteError::NotFound)), "{missing}");
        }
        // 원격 확인만으로 로컬 실행을 되살리지 않는다(이 실행은 시작할 때부터 기억에 있다).
        assert_eq!(state.runs.lock().unwrap().len(), 1);

        // 스냅샷에 요청자가 있으면(해시에 들어가지 않는 칸) 그 실행과 요청자를 돌려준다.
        let path = data.join("runs").join(&id).join(nexus_core::snapshot::FILE);
        let mut snapshot: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        snapshot["requestedBy"] = serde_json::json!({ "accountId": "acc-1", "name": "홍길동" });
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        let (run, actor) = remote_run(&state, &id).unwrap();
        assert_eq!(run.id, id);
        assert_eq!(actor, Actor { account_id: "acc-1".into(), name: "홍길동".into() });

        built.control.shutdown().await;
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn hide_path_removes_both_spellings() {
        let text = "열 수 없음: D:\\work\\shop\\a.txt 또는 D:/work/shop/b.txt".to_string();
        let hidden = hide_path(text, "D:\\work\\shop\\");
        assert_eq!(hidden, "열 수 없음: <이 PC 의 경로>\\a.txt 또는 <이 PC 의 경로>/b.txt");
        // 너무 짧은 값은 글을 망가뜨리므로 건드리지 않는다.
        assert_eq!(hide_path("C:/x".into(), "C:/"), "C:/x");
    }

    #[test]
    fn actor_keeps_the_account_id_and_name() {
        let identity = authgate::Identity {
            account_id: "acc-2".into(),
            name: "김철수".into(),
            email: "k@example.com".into(),
            role: "member".into(),
            client_id: "c".into(),
            scopes: vec!["nexus:read".into()],
        };
        assert_eq!(actor(&identity), Actor { account_id: "acc-2".into(), name: "김철수".into() });
    }
}
