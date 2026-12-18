//! 원격 접속 관리: 이 PC 의 Studio 가 팀원 계정과 연결(토큰 묶음)을 다루는 로컬 API `/api/remote/*`.
//! 로컬 라우터에만 올리고 `guard_local` 아래에 둔다. 공개 라우터에는 없다.
//! 임시 비밀번호는 추가·재설정의 응답에 한 번만 싣는다. 로그, 이벤트, 감사 기록에 남기지 않는다.
//! 목록은 authgate 의 `AccountView`·`GrantView` 에서 필요한 칸만 옮겨 만들어, 해시나 TOTP 비밀키가 섞일 수 없게 한다.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use nexus_core::remote::{self, Project};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{api_error, ApiError, Shared};

/// 팀원에게 줄 수 있는 역할. `remote::open` 이 authgate 에 넘기는 역할과 같다.
const ROLES: [&str; 2] = ["member", "viewer"];
/// 이름·이메일의 최대 길이(글자)
const NAME_LIMIT: usize = 80;
const EMAIL_LIMIT: usize = 200;

/// 원격 창구가 꺼져 있을 때 Studio 가 보여 줄 `remote.toml` 예시. 저장소 루트의 `remote.toml.example` 하나를 정본으로 쓴다.
const EXAMPLE: &str = include_str!("../../../remote.toml.example");

/// 열린 원격 창구의 인증 서버. 꺼져 있으면 409.
fn gate(state: &Shared) -> Result<&authgate::Gate, ApiError> {
    state.remote.as_ref().map(|remote| &remote.gate).ok_or_else(|| {
        api_error(StatusCode::CONFLICT, "원격 접속이 꺼져 있습니다. remote.toml 을 두고 서버를 다시 시작하세요.")
    })
}

/// unix 초를 Studio 가 쓰는 밀리초로
fn millis(seconds: u64) -> u64 {
    seconds.saturating_mul(1000)
}

fn project_json(project: &Project) -> Value {
    json!({
        "id": project.id,
        "name": project.name,
        // 로컬 API 라서 이 PC 의 경로를 보여 준다. 원격 도구(list_projects)는 경로를 주지 않는다.
        "repoPath": project.repo_path.to_string_lossy(),
        "preset": project.preset,
        "pushRemote": project.push_remote,
    })
}

/// bootstrap 에 싣는 요약: 켜졌는지, MCP 주소, 켜지 못한 이유
pub(crate) fn summary(state: &Shared) -> Value {
    match &state.remote {
        Some(remote) => json!({ "enabled": true, "mcpUrl": mcp_url(&remote.config.public_url) }),
        None => json!({ "enabled": false, "error": state.remote_error }),
    }
}

fn mcp_url(public_url: &str) -> String {
    format!("{}/mcp", public_url.trim_end_matches('/'))
}

/// `GET /api/remote`: 상태, 팀원, 연결, 프로젝트. 꺼져 있으면 `remote.toml` 예시와 켜지 못한 이유.
pub(crate) async fn overview(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let Some(remote) = &state.remote else {
        return Ok(Json(json!({
            "enabled": false,
            "error": state.remote_error,
            "example": EXAMPLE,
            "accounts": [],
            "grants": [],
            "projects": [],
        })));
    };
    let admin = remote.gate.admin();
    let accounts: Vec<Value> = admin
        .accounts()
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?
        .into_iter()
        .map(|a| {
            json!({
                "id": a.id,
                "name": a.name,
                "email": a.email,
                "role": a.role,
                "disabled": a.disabled,
                "hasTotp": a.has_totp,
                "mustChangePassword": a.must_change_password,
                "lastLoginTs": a.last_login_at.map(millis),
            })
        })
        .collect();
    let grants: Vec<Value> = admin
        .grants()
        .into_iter()
        .map(|g| {
            json!({
                "id": g.grant_id,
                "accountId": g.account_id,
                "clientName": g.client_name,
                "scopes": g.scopes,
                "createdTs": millis(g.created_at),
                "lastUsedTs": millis(g.last_used_at),
            })
        })
        .collect();
    // 프로젝트 목록은 요청마다 다시 읽는다(추가하면 재시작 없이 보인다). 파일이 틀렸으면 그 이유를 보여 준다.
    let (projects, error) = match remote::projects(&state.cfg.root) {
        Ok(projects) => (projects.iter().map(project_json).collect::<Vec<_>>(), None),
        Err(e) => (Vec::new(), Some(format!("{e:#}"))),
    };
    let public_url = remote.config.public_url.trim_end_matches('/');
    Ok(Json(json!({
        "enabled": true,
        "publicUrl": public_url,
        "mcpUrl": mcp_url(public_url),
        "error": error,
        "accounts": accounts,
        "grants": grants,
        "projects": projects,
    })))
}

/// 있는 계정인가. 없으면 404.
fn existing(gate: &authgate::Gate, id: &str) -> Result<(), ApiError> {
    let accounts = gate.admin().accounts().map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    if accounts.iter().any(|a| a.id == id) {
        Ok(())
    } else {
        Err(api_error(StatusCode::NOT_FOUND, format!("팀원이 없습니다: {id}")))
    }
}

fn check_role(role: &str) -> Result<(), ApiError> {
    if ROLES.contains(&role) {
        Ok(())
    } else {
        Err(api_error(StatusCode::BAD_REQUEST, format!("역할은 member 또는 viewer 입니다: {role:?}")))
    }
}

fn failed(e: anyhow::Error) -> ApiError {
    api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
}

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

/// 임시 비밀번호를 싣는 응답. 브라우저나 프록시가 남기지 않게 `Cache-Control: no-store` 를 붙인다.
fn password_reply(password: String) -> Response {
    ([(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")], Json(json!({ "password": password }))).into_response()
}

/// 비밀번호를 해시하는 관리 함수를 블로킹 스레드에서 부른다(argon2 와 해시 자리 기다림이 요청 스레드를 막지 않게).
async fn hashing<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

#[derive(Deserialize)]
pub(crate) struct NewAccount {
    id: String,
    name: String,
    email: String,
    role: String,
}

/// `POST /api/remote/accounts`: 팀원을 더하고 임시 비밀번호를 한 번 돌려준다.
pub(crate) async fn add_account(State(state): State<Shared>, Json(req): Json<NewAccount>) -> Result<Response, ApiError> {
    let gate = gate(&state)?;
    let (id, name, email) = (req.id.trim(), req.name.trim(), req.email.trim());
    check_role(&req.role)?;
    if name.is_empty() || name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(api_error(StatusCode::BAD_REQUEST, format!("이름은 1~{NAME_LIMIT}자로 적어 주세요.")));
    }
    // 올리기 페이지가 커밋 작성자로 쓴다. 한 줄의 `이름@도메인` 꼴만 받는다.
    let email_ok = email.chars().count() <= EMAIL_LIMIT
        && !email.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>'))
        && email.split_once('@').is_some_and(|(user, host)| !user.is_empty() && !host.is_empty() && !host.contains('@'));
    if !email_ok {
        return Err(api_error(StatusCode::BAD_REQUEST, "이메일 주소가 올바르지 않습니다."));
    }
    let admin = gate.admin();
    if admin.accounts().map_err(failed)?.iter().any(|a| a.id == id) {
        return Err(api_error(StatusCode::CONFLICT, format!("이미 있는 팀원 id 입니다: {id}")));
    }
    let (who, shown, mail, role) = (id.to_string(), name.to_string(), email.to_string(), req.role.clone());
    let password = hashing(move || admin.add_account(&who, &shown, &mail, &role)).await?;
    gate.audit("account.added", Some(id), Some(&format!("role={}", req.role)));
    Ok(password_reply(password))
}

/// `POST /api/remote/accounts/{id}/password`: 임시 비밀번호로 바꾼다. 그 팀원의 연결은 모두 끊긴다.
pub(crate) async fn reset_password(State(state): State<Shared>, Path(id): Path<String>) -> Result<Response, ApiError> {
    let gate = gate(&state)?;
    existing(gate, &id)?;
    let (admin, who) = (gate.admin(), id.clone());
    let password = hashing(move || admin.reset_password(&who)).await?;
    gate.audit("account.password_reset", Some(&id), None);
    Ok(password_reply(password))
}

/// `POST /api/remote/accounts/{id}/totp`: OTP 를 지운다. 다음 로그인에서 다시 등록한다.
pub(crate) async fn reset_totp(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let gate = gate(&state)?;
    existing(gate, &id)?;
    gate.admin().reset_totp(&id).map_err(failed)?;
    gate.audit("account.totp_reset", Some(&id), None);
    Ok(ok())
}

#[derive(Deserialize)]
pub(crate) struct Disabled {
    disabled: bool,
}

/// `POST /api/remote/accounts/{id}/disabled`: 비활성으로 바꾸면 연결과 브라우저 세션이 바로 끊긴다.
pub(crate) async fn set_disabled(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<Disabled>,
) -> Result<Json<Value>, ApiError> {
    let gate = gate(&state)?;
    existing(gate, &id)?;
    gate.admin().set_disabled(&id, req.disabled).map_err(failed)?;
    gate.audit(if req.disabled { "account.disabled" } else { "account.enabled" }, Some(&id), None);
    Ok(ok())
}

#[derive(Deserialize)]
pub(crate) struct Role {
    role: String,
}

/// `POST /api/remote/accounts/{id}/role`: `member`(읽기·실행) 또는 `viewer`(읽기만)
pub(crate) async fn set_role(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<Role>,
) -> Result<Json<Value>, ApiError> {
    let gate = gate(&state)?;
    check_role(&req.role)?;
    existing(gate, &id)?;
    gate.admin().set_role(&id, &req.role).map_err(failed)?;
    gate.audit("account.role", Some(&id), Some(&format!("role={}", req.role)));
    Ok(ok())
}

/// `POST /api/remote/grants/{id}/revoke`: 연결(토큰 묶음)을 끊는다. authgate 가 감사 기록에 남긴다.
pub(crate) async fn revoke_grant(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let gate = gate(&state)?;
    if !gate.admin().revoke_grant(&id) {
        return Err(api_error(StatusCode::NOT_FOUND, "연결이 없습니다. 이미 끊겼을 수 있습니다."));
    }
    Ok(ok())
}

/// 예시의 `repo_path` 는 Windows 경로라 다른 OS 에서는 절대 경로가 아니다. 그래서 Windows 에서만 시험한다.
#[cfg(all(test, windows))]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// 화면에 보여 주는 예시(`remote.toml.example`)는 그대로 복사해도 읽히는 `remote.toml` 이다.
    #[test]
    fn the_example_is_a_valid_remote_toml() {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let root = std::env::temp_dir().join(format!("nexus-remote-example-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("templates/harness")).unwrap();
        std::fs::copy(project.join("templates/harness/spring-boot.toml"), root.join("templates/harness/spring-boot.toml")).unwrap();
        std::fs::write(root.join(remote::FILE), EXAMPLE).unwrap();
        let config = remote::load(&root).unwrap().expect("예시를 읽어야 한다");
        assert!(config.enabled);
        assert_eq!(config.public_url, "https://forge.example.com");
        assert_eq!(config.projects.len(), 1);
        assert_eq!(config.projects[0].push_remote.as_deref(), Some("origin"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
