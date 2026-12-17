//! 원격 접속의 공개 라우터. `remote.toml` 이 있고 `enabled = true` 일 때만 열린다.
//! 이 라우터에는 적힌 경로(authgate 의 OAuth·로그인 경로, bearer 로 지키는 `/mcp`, 쿠키 세션으로 여는 승인·올리기 페이지)만 올린다.
//! Studio 정적 파일과 `/api/*` 는 올리지 않고, 없는 경로는 404 다. `guard_local` 대신 `Gate::host_guard`
//! 가 `Host`·`Origin`·본문 한도를 본다. CORS 층은 두지 않는다.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use nexus_core::engine::Run;
use nexus_core::model::Actor;
use nexus_core::remote::{self, RemoteConfig};
use nexus_core::snapshot::RunSnapshot;

use super::{find_run, run_busy, AppConfig, Shared};

mod mcp;
mod pages;
mod publish;
mod read;
mod run;
mod summary;

/// 토큰의 대상(audience)이 되는 MCP 경로
const RESOURCE_PATH: &str = "/mcp";

/// 열린 원격 창구: 인증 서버와, 서버를 시작할 때 읽은 설정.
pub struct Remote {
    pub gate: authgate::Gate,
    pub config: RemoteConfig,
    /// 공개 라우터를 열 주소(`bind`, `port`)
    pub addr: SocketAddr,
    /// 원격 실행의 시작과 지시를 하나씩 받는다. 진행 중인 수를 센 뒤 시작하기까지 다른 요청이 끼어들어
    /// `max_active_runs` 와 계정별 `max_stored_runs` 를 넘기지 않게 한다.
    starting: tokio::sync::Mutex<()>,
}

/// 원격 요청을 받을 수 없는 이유
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// 없거나 원격에서 볼 수 없는 것(로컬에서 시작한 실행 포함)
    NotFound,
    Forbidden(String),
}

impl RemoteError {
    /// 원격 클라이언트에 보여 줄 이유
    pub(crate) fn text(self) -> String {
        match self {
            RemoteError::NotFound => "실행을 찾을 수 없습니다. 원격으로 시작한 실행만 볼 수 있습니다(run_id 는 list_runs 에서 확인).".into(),
            RemoteError::Forbidden(why) => why,
        }
    }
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
    if let Some(warning) = bind_warning(ip, config.trusted_proxy) {
        eprintln!("{warning}");
    }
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
    Ok(Some(Remote { gate, config, addr, starting: tokio::sync::Mutex::new(()) }))
}

/// 공개 라우터. 원격 창구가 닫혀 있으면 모든 경로가 404 인 빈 라우터다.
/// authgate 의 층은 씌울 때 있던 경로에만 걸리므로, 모든 경로를 합친 뒤 마지막에 `host_guard` 를 씌운다.
/// `Gate::protect` 는 `Router::layer` 라서 그 라우터의 폴백에도 걸린다. 그대로 합치면 없는 경로가 404 대신 401 이
/// 되므로, 지킨 라우터를 `/mcp` 한 경로의 서비스(`any_service`)로만 올린다. 경로와 `Host` 는 그대로 넘어간다.
pub(crate) fn router(state: Shared) -> Router {
    let Some(remote) = &state.remote else { return Router::new() };
    let gate = &remote.gate;
    let mcp = gate.protect(mcp::service(state.clone()));
    // 승인·올리기 페이지는 쿠키 세션만 받는다. bearer 로 지키는 `/mcp` 와 달리 `protect` 아래에 두지 않는다.
    let routes = Router::new()
        .merge(gate.router())
        .route(RESOURCE_PATH, axum::routing::any_service(mcp))
        .merge(pages::router(state.clone(), gate.clone()));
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

/// 공개 창구를 루프백이 아닌 주소에 열 때 시작하면서 보여 줄 경고. `trusted_proxy` 면 더 세게 경고한다:
/// 이 포트에 바로 닿는 누구나 `X-Forwarded-For` 로 접속 주소를 꾸며 주소별 한도를 피할 수 있다.
pub(crate) fn bind_warning(ip: IpAddr, trusted_proxy: bool) -> Option<String> {
    if ip.is_loopback() {
        return None;
    }
    let mut text = format!(
        "경고: 원격 창구가 루프백이 아닌 주소({ip})에 열립니다. 이 PC 에 닿는 다른 기기가 프록시를 거치지 않고 바로 접속할 수 있습니다."
    );
    if trusted_proxy {
        text.push_str(
            " 그리고 trusted_proxy = true 이므로 이 포트에 바로 닿는 누구나 X-Forwarded-For 로 접속 주소를 꾸며 로그인·등록 한도를 피할 수 있습니다. \
방화벽으로 앞단 프록시만 이 포트에 닿게 하세요.",
        );
    }
    Some(text)
}

/// 토큰의 계정을 실행 기록에 남길 요청자로 바꾼다.
pub(crate) fn actor(identity: &authgate::Identity) -> Actor {
    Actor { account_id: identity.account_id.clone(), name: identity.name.clone() }
}

/// 브라우저 세션의 계정을 실행 기록에 남길 사람으로 바꾼다(승인·올리기 페이지).
pub(crate) fn account_actor(account: &authgate::accounts::AccountView) -> Actor {
    Actor { account_id: account.id.clone(), name: account.name.clone() }
}

/// 원격으로 시작한 실행과 그 요청자를 찾는다. 요청자는 실행 설정 스냅샷(`run.json`)의 `requested_by` 다.
/// 로컬에서 시작한 실행(요청자 없음), 스냅샷을 읽을 수 없는 실행, 없는 실행은 모두 NotFound 다.
/// 요청자를 먼저 확인하므로, 원격 호출로 로컬 실행을 서버의 기억에 올리거나 되살리지 않는다.
pub(crate) fn remote_run(state: &Shared, id: &str) -> Result<(Arc<Run>, Actor), RemoteError> {
    // 실행 id 는 소문자 16진수 12자리다(`Run::open` 과 같은 규칙). 대문자는 같은 폴더를 다른 실행으로 연다.
    if !nexus_core::engine::is_run_id(id) {
        return Err(RemoteError::NotFound);
    }
    let dir = state.cfg.data.join("runs").join(id);
    let actor = RunSnapshot::load(&dir).ok().and_then(|snapshot| snapshot.requested_by).ok_or(RemoteError::NotFound)?;
    let run = find_run(state, id).map_err(|_| RemoteError::NotFound)?;
    Ok((run, actor))
}

/// 원격으로 시작한 실행 가운데 지금 일하고 있는 것(`run_busy`: 진행 중인 SOP, 지시를 처리 중인 대화)의 수.
/// 지시를 기다리는 대화와 로컬에서 시작한 실행은 세지 않는다.
pub(crate) fn active_remote_runs(state: &Shared) -> usize {
    let runs: Vec<Arc<Run>> = state.runs.lock().unwrap().values().cloned().collect();
    runs.iter()
        .filter(|run| run_busy(state, run))
        .filter(|run| RunSnapshot::load(run.dir()).is_ok_and(|snapshot| snapshot.requested_by.is_some()))
        .count()
}

/// `wait_seconds` 를 주지 않았을 때 기다리는 초
pub(crate) const DEFAULT_WAIT: u64 = 40;
/// 기다리는 최대 초. 클라이언트의 도구 호출 시간 한도 안에 돌아오게 한다.
pub(crate) const MAX_WAIT: u64 = 50;
/// 이벤트 없이 바뀌는 것(대화의 "작업 중" 표시, 실행 삭제)을 확인하는 간격
const POLL: Duration = Duration::from_millis(250);

/// 클라이언트가 준 기다릴 초: 없으면 40, 50 을 넘으면 50.
pub(crate) fn wait_seconds(given: Option<u64>) -> u64 {
    given.unwrap_or(DEFAULT_WAIT).min(MAX_WAIT)
}

/// 원격 실행에 `after_seq` 뒤의 이벤트가 생기거나 상태가 `running` 이 아니게 될 때까지, 길어야 `seconds`(최대 50)초
/// 기다린다. 이미 그렇다면 바로 돌아온다. 기다리는 동안 실행이 지워지면 NotFound 다.
pub(crate) async fn wait_for_change(state: &Shared, id: &str, after_seq: u64, seconds: u64) -> Result<(), RemoteError> {
    let (run, _) = remote_run(state, id)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds.min(MAX_WAIT));
    // 확인하기 전에 구독해, 확인과 기다리기 사이에 생긴 이벤트를 놓치지 않는다.
    let (_, mut events) = run.subscribe();
    loop {
        if !run.dir().exists() {
            return Err(RemoteError::NotFound);
        }
        let last = run.events().last().map(|e| e.seq).unwrap_or(0);
        if last > after_seq || summary::status(state, &run) != "running" {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return Ok(()),
            received = events.recv() => {
                // 보내는 쪽은 실행과 함께 살아 있다. 닫혔다면 더 올 이벤트가 없다.
                if matches!(received, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                    return Ok(());
                }
            }
            _ = tokio::time::sleep(POLL) => {}
        }
    }
}

/// 원격 창구의 공개 주소(끝에 / 없음)
pub(crate) fn public_url(state: &Shared) -> Option<&str> {
    state.remote.as_ref().map(|remote| remote.config.public_url.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;

    use super::*;
    use crate::build_all;

    #[test]
    fn non_loopback_binds_are_warned_about() {
        assert_eq!(bind_warning("127.0.0.1".parse().unwrap(), true), None);
        assert_eq!(bind_warning("::1".parse().unwrap(), false), None);
        let plain = bind_warning("0.0.0.0".parse().unwrap(), false).unwrap();
        assert!(plain.contains("루프백이 아닌") && !plain.contains("X-Forwarded-For"), "{plain}");
        let proxied = bind_warning("192.168.0.10".parse().unwrap(), true).unwrap();
        assert!(proxied.contains("X-Forwarded-For"), "{proxied}");
    }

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

    /// 시험용 서버 상태(원격 창구 없음)와 그 데이터 폴더
    fn test_state(name: &str) -> (Shared, PathBuf) {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let data = std::env::temp_dir().join(format!("nexus-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        let cfg = AppConfig { root: project, data: data.clone(), studio: data.join("studio"), pace_ms: 0 };
        (build_all(cfg, None).unwrap().control.0.clone(), data)
    }

    /// 원격으로 시작한 것으로 적힌, 이벤트 없이 진행 중인 실행
    fn running_remote_run(state: &Shared) -> Arc<Run> {
        use nexus_core::config::HarnessConfig;
        use nexus_core::snapshot::{RunKind, RunSettings};
        let run = Run::new("fullstack-feature", &state.cfg.data).unwrap();
        let sop = nexus_core::sop::load_sops(&state.cfg.root).unwrap().into_iter().find(|s| s.id == "fullstack-feature").unwrap();
        let settings = RunSettings {
            kind: RunKind::Sop,
            engine: None,
            model: None,
            harness_name: "project".into(),
            harness: HarnessConfig::default(),
            sop,
            goal: Some("기다리기".into()),
            brief: None,
            skills: None,
        };
        let actor = Actor { account_id: "kim".into(), name: "김".into() };
        RunSnapshot::new(settings).unwrap().with_requester(Some(actor)).save(run.dir()).unwrap();
        state.runs.lock().unwrap().insert(run.id.clone(), run.clone());
        run
    }

    #[test]
    fn wait_seconds_defaults_to_40_and_stops_at_50() {
        assert_eq!(wait_seconds(None), 40);
        assert_eq!(wait_seconds(Some(0)), 0);
        assert_eq!(wait_seconds(Some(12)), 12);
        assert_eq!(wait_seconds(Some(99)), 50);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_seconds_is_clamped_and_returns_early() {
        let (state, data) = test_state("wait");
        let run = running_remote_run(&state);
        assert_eq!(active_remote_runs(&state), 1, "진행 중인 원격 실행");

        // 아무 일도 없으면 99초를 달라고 해도 50초에 돌아온다.
        let started = tokio::time::Instant::now();
        assert_eq!(wait_for_change(&state, &run.id, 0, 99).await, Ok(()));
        assert_eq!(started.elapsed().as_secs(), 50);

        // 이벤트가 생기면 바로 돌아온다.
        let started = tokio::time::Instant::now();
        let emitter = {
            let run = run.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                run.emit(nexus_core::model::EventBody::StepCompleted { step_id: "plan".into(), role: "orchestrator".into() });
            })
        };
        assert_eq!(wait_for_change(&state, &run.id, 0, 40).await, Ok(()));
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
        emitter.await.unwrap();
        // 이미 after_seq 뒤의 기록이 있거나 running 이 아니면 기다리지 않는다.
        let started = tokio::time::Instant::now();
        assert_eq!(wait_for_change(&state, &run.id, 0, 40).await, Ok(()));
        run.emit(nexus_core::model::EventBody::RunCompleted {});
        assert_eq!(wait_for_change(&state, &run.id, 99, 40).await, Ok(()));
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(active_remote_runs(&state), 0, "끝난 실행은 세지 않는다");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 로컬 API 는 진행 중인 실행을 지우지 않고, 기다리기는 진행 중일 때만 기다린다. 그래서 삭제 경로
    /// (`run_delete` 의 `Run::remove` 와 기억에서 빼기)를 기다리는 중에 직접 밟아, 기다리기가 "찾을 수 없다"로 끝나는지 본다.
    #[tokio::test(start_paused = true)]
    async fn waiting_ends_when_the_run_is_deleted() {
        let (state, data) = test_state("wait-delete");
        let run = running_remote_run(&state);
        let deleter = {
            let (state, run) = (state.clone(), run.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                run.remove().unwrap();
                state.runs.lock().unwrap().remove(&run.id);
            })
        };
        let started = tokio::time::Instant::now();
        assert_eq!(wait_for_change(&state, &run.id, 0, 50).await, Err(RemoteError::NotFound));
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
        deleter.await.unwrap();
        assert!(RemoteError::NotFound.text().contains("찾을 수 없"));
        // 지운 뒤에 다시 기다려도 찾을 수 없다.
        assert_eq!(wait_for_change(&state, &run.id, 0, 50).await, Err(RemoteError::NotFound));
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
