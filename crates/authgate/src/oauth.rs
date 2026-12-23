//! OAuth 2.1 의 규칙: 클라이언트 등록, 인가 코드, 토큰 발급·갱신·폐기·검사. HTTP 는 없다.
//!
//! 토큰과 인가 코드는 SHA-256 해시로만 담는다. 인가 코드는 메모리에만 두고 60초 동안 한 번만
//! 받는다. 갱신 토큰은 쓸 때마다 새 묶음으로 바뀌지만 만료 시각은 처음 로그인한 때부터 센
//! 그대로다. 넘겨준 묶음은 `access_hash` 를 비운 채 갱신 토큰이 만료될 때까지 남겨 둔다. 그 갱신 토큰이 다시 오면 재사용으로 보고 같은
//! `family_id` 의 묶음을 모두 지운다. 토큰을 검사할 때마다 계정을 다시 읽어, 비활성 계정은
//! 거절하고 스코프는 지금 역할이 허용하는 것으로 좁힌다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::secret::{random_token, same, sha256_hex, Clock};
use crate::store::{Account, AuditEntry, Client, Grant, Ledger};
use crate::Config;

/// 인가 코드의 수명(초).
const CODE_TTL: u64 = 60;
/// 접속 주소 하나가 한 시간에 등록할 수 있는 클라이언트 수.
const REGISTRATIONS_PER_HOUR: usize = 20;
/// 등록된 클라이언트의 상한.
const MAX_CLIENTS: usize = 500;
/// 이만큼 토큰을 받지 않은 클라이언트는 다음 등록 때 지운다(초, 30일). 표가 차면 토큰을 한 번도
/// 받지 않은 가장 오래된 클라이언트를 먼저 지운다.
const CLIENT_IDLE_SECS: u64 = 2_592_000;
/// 등록 한 건에 받는 redirect URI 수.
const MAX_REDIRECT_URIS: usize = 10;
/// redirect URI 하나의 최대 길이(바이트).
const MAX_REDIRECT_URI_LEN: usize = 2048;
/// 클라이언트 이름의 최대 글자 수.
const MAX_CLIENT_NAME_CHARS: usize = 100;
/// 토큰 묶음의 `last_used_at` 을 이보다 자주 고쳐 쓰지 않는다(초).
const TOUCH_SECS: u64 = 60;

/// RFC 형식의 오류. `code` 는 RFC 의 오류 이름이고 `description` 에는 비밀값을 넣지 않는다.
#[derive(Debug)]
pub struct OAuthError {
    pub code: &'static str,
    pub description: String,
}

impl OAuthError {
    fn new(code: &'static str, description: &str) -> Self {
        Self { code, description: description.to_string() }
    }

    fn storage() -> Self {
        Self::new("server_error", "storage failed")
    }
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.description)
    }
}

impl std::error::Error for OAuthError {}

/// 인가 요청의 매개변수.
pub struct AuthRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
}

/// 확인을 마친 인가 요청. 동의 화면에 보일 것.
pub struct Checked {
    pub client: Client,
    pub scopes: Vec<String>,
}

/// 토큰 엔드포인트가 돌려줄 토큰.
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub scope: String,
}

/// 유효한 액세스 토큰의 주인과 지금 쓸 수 있는 스코프.
pub struct Verified {
    pub account_id: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub grant_id: String,
}

/// 관리 화면에 보일 토큰 묶음. 토큰과 해시는 담지 않는다.
#[derive(Clone, Serialize)]
pub struct GrantView {
    pub grant_id: String,
    pub account_id: String,
    pub client_name: String,
    pub scopes: Vec<String>,
    pub created_at: u64,
    pub last_used_at: u64,
}

/// 아직 쓰지 않은 인가 코드.
struct Pending {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    account_id: String,
    scopes: Vec<String>,
    expires: u64,
}

/// 한 번 쓴 인가 코드. 다시 오면 그 코드로 나간 묶음(`family_id`)을 지운다.
struct Spent {
    family_id: Option<String>,
    client_id: String,
    account_id: String,
    expires: u64,
}

/// 인가 코드 해시 → 코드. 메모리에만 둔다.
#[derive(Default)]
struct Codes {
    live: HashMap<String, Pending>,
    spent: HashMap<String, Spent>,
}

impl Codes {
    fn prune(&mut self, now: u64) {
        self.live.retain(|_, c| c.expires > now);
        self.spent.retain(|_, c| c.expires > now);
    }
}

/// 등록·인가 코드·토큰의 규칙. 계정과 같은 [`Ledger`] 를 써서 잠금 순서를 함께 지킨다.
pub struct OAuth {
    ledger: Arc<Ledger>,
    clock: Arc<dyn Clock>,
    config: Config,
    /// 계정·클라이언트 잠금보다 뒤에, 토큰 묶음 잠금보다 먼저 쥔다.
    codes: Mutex<Codes>,
    /// 접속 주소 → 지난 한 시간의 등록 시각. 클라이언트 잠금 안에서 쥔다.
    registrations: Mutex<crate::limit::Hits>,
}

impl OAuth {
    /// `ledger` 는 [`crate::accounts::Accounts::ledger`] 가 준 것을 넘긴다. `config` 는
    /// [`Config::validate`] 를 마친 것이어야 한다.
    pub fn new(ledger: Arc<Ledger>, clock: Arc<dyn Clock>, config: Config) -> Self {
        Self {
            ledger,
            clock,
            config,
            codes: Mutex::new(Codes::default()),
            registrations: Mutex::new(crate::limit::Hits::default()),
        }
    }

    /// 공개 클라이언트를 등록한다(RFC 7591). 등록하기 전에 30일 동안 토큰을 받지 않은
    /// 클라이언트를 지운다. 그래도 표가 차 있으면 토큰을 한 번도 받지 않은 가장 오래된
    /// 클라이언트를 지우고, 모든 클라이언트가 토큰을 받은 적이 있을 때만 거절한다.
    /// 주소별 한도는 IPv6 를 /64 로 묶어 센다.
    pub fn register(
        &self,
        client_name: &str,
        redirect_uris: &[String],
        addr: &str,
    ) -> Result<Client, OAuthError> {
        if redirect_uris.is_empty()
            || redirect_uris.len() > MAX_REDIRECT_URIS
            || !redirect_uris.iter().all(|u| redirect_uri_allowed(u))
        {
            return Err(OAuthError::new(
                "invalid_redirect_uri",
                "redirect_uris must be https, loopback http or a private scheme",
            ));
        }
        if client_name.chars().count() > MAX_CLIENT_NAME_CHARS {
            return Err(OAuthError::new("invalid_client_metadata", "client_name is too long"));
        }
        let now = self.clock.now();
        let _held = self.ledger.hold_clients();
        let mut all = self.ledger.store.clients().map_err(|_| OAuthError::storage())?;
        all.retain(|c| {
            now.saturating_sub(c.last_used_at.unwrap_or(c.created_at)) <= CLIENT_IDLE_SECS
        });
        {
            let mut recent = lock(&self.registrations);
            let key = crate::http::limit_key(addr);
            if recent.count(&key, now, 3600) >= REGISTRATIONS_PER_HOUR {
                return Err(OAuthError::new(
                    "temporarily_unavailable",
                    "too many registrations from this address",
                ));
            }
            // 기억하는 주소가 상한에 닿았으면 새 주소의 등록은 받지 않는다(횟수를 적지 못한 채 등록해 주지 않는다).
            if !recent.has_room(&key, now, 3600) {
                return Err(OAuthError::new(
                    "temporarily_unavailable",
                    "too many registrations right now",
                ));
            }
            while all.len() >= MAX_CLIENTS {
                // 토큰을 받은 적이 없는 클라이언트 중 가장 오래된 것. 쓰는 클라이언트는 지우지 않는다.
                let unused = all
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.last_used_at.is_none())
                    .min_by_key(|(_, c)| c.created_at)
                    .map(|(i, _)| i);
                let Some(i) = unused else {
                    return Err(OAuthError::new(
                        "temporarily_unavailable",
                        "too many registered clients",
                    ));
                };
                all.remove(i);
            }
            recent.record(&key, now, 3600);
        }
        let client = Client {
            client_id: random_token(),
            client_name: client_name.to_string(),
            redirect_uris: redirect_uris.to_vec(),
            created_at: now,
            last_used_at: None,
        };
        all.push(client.clone());
        self.ledger.store.save_clients(&all).map_err(|_| OAuthError::storage())?;
        let id = Some(client.client_id.as_str());
        self.audit("client_registered", None, id, Some(addr), Some(client_name));
        Ok(client)
    }

    /// 인가 요청을 확인하고 `role` 에 줄 스코프를 정한다. 스코프 요청이 없으면 역할의 전부,
    /// 있으면 그중 역할이 허용하는 것.
    pub fn check(&self, req: &AuthRequest, role: &str) -> Result<Checked, OAuthError> {
        let clients = self.ledger.store.clients().map_err(|_| OAuthError::storage())?;
        let Some(client) = clients.into_iter().find(|c| c.client_id == req.client_id) else {
            return Err(OAuthError::new("invalid_client", "unknown client_id"));
        };
        if !client.redirect_uris.contains(&req.redirect_uri) {
            return Err(OAuthError::new("invalid_request", "redirect_uri is not registered"));
        }
        if req.code_challenge.is_empty() {
            return Err(OAuthError::new("invalid_request", "code_challenge is required"));
        }
        if req.code_challenge_method != "S256" {
            return Err(OAuthError::new("invalid_request", "code_challenge_method must be S256"));
        }
        if req.code_challenge.len() != 43 || !req.code_challenge.bytes().all(is_base64url) {
            return Err(OAuthError::new("invalid_request", "code_challenge is malformed"));
        }
        self.check_resource(req.resource.as_deref())?;

        let allowed = self.role_scopes(role);
        let scopes: Vec<String> = match req.scope.as_deref().map(str::trim) {
            None | Some("") => allowed.to_vec(),
            Some(asked) => {
                let mut scopes = Vec::new();
                for scope in asked.split_ascii_whitespace() {
                    if !self.config.scopes.iter().any(|(name, _)| name == scope) {
                        return Err(OAuthError::new("invalid_scope", "unknown scope requested"));
                    }
                    if allowed.iter().any(|a| a == scope) && !scopes.iter().any(|s| s == scope) {
                        scopes.push(scope.to_string());
                    }
                }
                scopes
            }
        };
        if scopes.is_empty() {
            return Err(OAuthError::new(
                "invalid_scope",
                "no requested scope is allowed for this account",
            ));
        }
        Ok(Checked { client, scopes })
    }

    /// 동의를 받은 요청에 인가 코드를 내준다. `req` 는 [`OAuth::check`] 를 거친 것이어야 한다.
    pub fn issue_code(&self, req: &AuthRequest, account_id: &str, scopes: &[String]) -> String {
        self.issue_code_while(req, account_id, scopes, || true).unwrap_or_default()
    }

    /// [`OAuth::issue_code`] 와 같고, 인가 코드 잠금을 쥔 채 `still_signed_in()`(동의한 세션이 남았는가. 세션 표
    /// 말고 다른 잠금을 쥐지 않는다)일 때만 코드를 낸다. 관리자가 계정을 멈추거나 재설정하면 같은 잠금 안에서
    /// 세션과 코드를 지우므로, 그 뒤에 지난 세션으로 코드가 새로 생기지 않는다. 내지 않았으면 `None`.
    pub(crate) fn issue_code_while(
        &self,
        req: &AuthRequest,
        account_id: &str,
        scopes: &[String],
        still_signed_in: impl FnOnce() -> bool,
    ) -> Option<String> {
        let now = self.clock.now();
        let code = random_token();
        let scopes: Vec<String> = scopes
            .iter()
            .filter(|s| self.config.scopes.iter().any(|(name, _)| name == *s))
            .cloned()
            .collect();
        let detail = scopes.join(" ");
        {
            let mut codes = lock(&self.codes);
            if !still_signed_in() {
                return None;
            }
            codes.prune(now);
            codes.live.insert(
                sha256_hex(&code),
                Pending {
                    client_id: req.client_id.clone(),
                    redirect_uri: req.redirect_uri.clone(),
                    challenge: req.code_challenge.clone(),
                    account_id: account_id.to_string(),
                    scopes,
                    expires: now + CODE_TTL,
                },
            );
        }
        self.audit("code_issued", Some(account_id), Some(&req.client_id), None, Some(&detail));
        Some(code)
    }

    /// 인가 코드를 토큰으로 바꾼다. 코드는 맞든 틀리든 한 번 보이면 다시 쓸 수 없고, 이미
    /// 토큰으로 바뀐 코드가 다시 오면 그 토큰 묶음을 지운다.
    pub fn exchange_code(
        &self,
        code: &str,
        client_id: &str,
        redirect_uri: &str,
        verifier: &str,
        resource: Option<&str>,
    ) -> Result<TokenSet, OAuthError> {
        let invalid = |why: &str| OAuthError::new("invalid_grant", why);
        let now = self.clock.now();
        let hash = sha256_hex(code);
        // 토큰 묶음을 저장할 때까지 쥔다. 같은 코드가 동시에 와도 하나만 바꾸고, 나머지는
        // 저장이 끝난 묶음을 지운다.
        let mut codes = lock(&self.codes);
        codes.prune(now);
        let Some(pending) = codes.live.remove(&hash) else {
            if let Some(spent) = codes.spent.get(&hash) {
                if let Some(family_id) = &spent.family_id {
                    self.drop_family(family_id).map_err(|_| OAuthError::storage())?;
                }
                let (account_id, client_id) = (&spent.account_id, &spent.client_id);
                self.audit("code_reuse", Some(account_id), Some(client_id), None, None);
            }
            return Err(invalid("authorization code is invalid, expired or already used"));
        };
        codes.spent.insert(
            hash.clone(),
            Spent {
                family_id: None,
                client_id: pending.client_id.clone(),
                account_id: pending.account_id.clone(),
                expires: pending.expires,
            },
        );
        if pending.client_id != client_id || pending.redirect_uri != redirect_uri {
            return Err(invalid("authorization code was issued to another client or redirect_uri"));
        }
        self.check_resource(resource)?;
        if !pkce_matches(verifier, &pending.challenge) {
            return Err(invalid("code_verifier does not match"));
        }

        let family_id = random_token();
        let refresh_expires = now + self.config.refresh_ttl;
        // 계정은 토큰 묶음 잠금을 쥔 채 읽는다. 관리자가 계정을 멈추거나 재설정하면 그 계정의 묶음을
        // 같은 잠금 안에서 지우므로, 그 사이에 끼어든 교환이 살아남지 못한다.
        let (account, set) = {
            let _held = self.ledger.hold_grants();
            let account = self
                .live_account(&pending.account_id)
                .filter(|a| !a.must_change_password && a.totp_secret.is_some())
                .ok_or_else(|| invalid("account is not active"))?;
            let scopes = self.narrow(&pending.scopes, &account.role);
            if scopes.is_empty() {
                return Err(invalid("no scope is allowed for this account"));
            }
            let (grant, set) =
                self.mint(&family_id, &account.id, client_id, scopes, now, now, refresh_expires);
            let mut all = self.ledger.store.grants().map_err(|_| OAuthError::storage())?;
            all.push(grant);
            self.save_grants(all, now)?;
            (account, set)
        };
        if let Some(spent) = codes.spent.get_mut(&hash) {
            spent.family_id = Some(family_id);
        }
        drop(codes);
        self.touch_client(client_id, now);
        self.audit("token_issued", Some(&account.id), Some(client_id), None, Some(&set.scope));
        Ok(set)
    }

    /// 갱신 토큰을 새 토큰으로 바꾼다. 넘겨준 갱신 토큰이 다시 오면 그 묶음을 모두 지운다.
    pub fn refresh(&self, refresh_token: &str, client_id: &str) -> Result<TokenSet, OAuthError> {
        let invalid = |why: &str| OAuthError::new("invalid_grant", why);
        let now = self.clock.now();
        let hash = sha256_hex(refresh_token);
        let (account_id, set) = {
            let _held = self.ledger.hold_grants();
            let mut all = self.ledger.store.grants().map_err(|_| OAuthError::storage())?;
            let Some(i) = all.iter().position(|g| g.refresh_hash == hash) else {
                return Err(invalid("refresh token is invalid"));
            };
            let old = all[i].clone();
            if old.access_hash.is_empty() {
                all.retain(|g| g.family_id != old.family_id);
                self.save_grants(all, now)?;
                self.audit_grant("refresh_reuse", &old, None);
                return Err(invalid("refresh token was already used"));
            }
            if now >= old.refresh_expires {
                return Err(invalid("refresh token has expired"));
            }
            if old.client_id != client_id {
                return Err(invalid("refresh token was issued to another client"));
            }
            let account = self
                .live_account(&old.account_id)
                .ok_or_else(|| invalid("account is not active"))?;
            let scopes = self.narrow(&old.scopes, &account.role);
            if scopes.is_empty() {
                return Err(invalid("no scope is allowed for this account"));
            }
            all[i].access_hash.clear();
            all[i].access_expires = 0;
            // 갱신 토큰의 수명은 처음 로그인한 때부터 센다. 갱신해도 늘지 않는다.
            let (grant, set) = self.mint(
                &old.family_id,
                &account.id,
                client_id,
                scopes,
                old.created_at,
                now,
                old.refresh_expires,
            );
            all.push(grant);
            self.save_grants(all, now)?;
            (account.id, set)
        };
        self.touch_client(client_id, now);
        self.audit("token_refreshed", Some(&account_id), Some(client_id), None, Some(&set.scope));
        Ok(set)
    }

    /// 인가 코드 잠금을 쥔 채 `under` 를 부르고, 성공하면 `account_id` 에게 나간 쓰지 않은 인가
    /// 코드를 모두 지운다. 관리자가 계정을 멈추거나 재설정할 때 쓴다. 잠금 순서(계정 → 클라이언트
    /// → 인가 코드 → 토큰 묶음)에 맞게, 부르는 쪽은 계정 잠금만 쥐고 `under` 안에서 토큰 묶음 잠금을 쥔다.
    pub(crate) fn dropping_codes<T>(
        &self,
        account_id: &str,
        under: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut codes = lock(&self.codes);
        let result = under()?;
        codes.live.retain(|_, c| c.account_id != account_id);
        Ok(result)
    }

    /// 액세스 토큰이나 갱신 토큰의 묶음을 모두 지운다(RFC 7009). 모르는 토큰이면 아무것도 하지 않는다.
    pub fn revoke(&self, token: &str) {
        let hash = sha256_hex(token);
        let now = self.clock.now();
        let _held = self.ledger.hold_grants();
        let Ok(mut all) = self.ledger.store.grants() else { return };
        let Some(found) = all
            .iter()
            .find(|g| {
                g.refresh_hash == hash || (!g.access_hash.is_empty() && g.access_hash == hash)
            })
            .cloned()
        else {
            return;
        };
        all.retain(|g| g.family_id != found.family_id);
        if self.save_grants(all, now).is_ok() {
            self.audit_grant("token_revoked", &found, None);
        }
    }

    /// 액세스 토큰을 검사한다. 만료·폐기된 토큰, 없거나 비활성인 계정, 지금 역할로 쓸 수 있는
    /// 스코프가 남지 않은 토큰이면 `None`.
    pub fn verify(&self, access_token: &str) -> Option<Verified> {
        let now = self.clock.now();
        let hash = sha256_hex(access_token);
        let grant = self
            .ledger
            .store
            .grants()
            .ok()?
            .into_iter()
            .find(|g| !g.access_hash.is_empty() && g.access_hash == hash)?;
        if now >= grant.access_expires {
            return None;
        }
        let account = self.live_account(&grant.account_id)?;
        let scopes = self.narrow(&grant.scopes, &account.role);
        if scopes.is_empty() {
            return None;
        }
        if now.saturating_sub(grant.last_used_at) >= TOUCH_SECS {
            self.touch_grant(&grant.grant_id, now);
        }
        Some(Verified {
            account_id: grant.account_id,
            client_id: grant.client_id,
            scopes,
            grant_id: grant.grant_id,
        })
    }

    /// 갱신할 수 있는 토큰 묶음 목록.
    pub fn grants(&self) -> Vec<GrantView> {
        let now = self.clock.now();
        let clients = self.ledger.store.clients().unwrap_or_default();
        let grants = self.ledger.store.grants().unwrap_or_default();
        grants
            .into_iter()
            .filter(|g| !g.access_hash.is_empty() && g.refresh_expires > now)
            .map(|g| GrantView {
                client_name: clients
                    .iter()
                    .find(|c| c.client_id == g.client_id)
                    .map_or_else(|| g.client_id.clone(), |c| c.client_name.clone()),
                grant_id: g.grant_id,
                account_id: g.account_id,
                scopes: g.scopes,
                created_at: g.created_at,
                last_used_at: g.last_used_at,
            })
            .collect()
    }

    /// 관리자가 고른 묶음과 같은 `family_id` 의 묶음을 모두 지운다. 없으면 거짓.
    pub fn revoke_grant(&self, grant_id: &str) -> bool {
        let now = self.clock.now();
        let _held = self.ledger.hold_grants();
        let Ok(mut all) = self.ledger.store.grants() else { return false };
        let Some(found) = all.iter().find(|g| g.grant_id == grant_id).cloned() else {
            return false;
        };
        all.retain(|g| g.family_id != found.family_id);
        if self.save_grants(all, now).is_err() {
            return false;
        }
        self.audit_grant("token_revoked", &found, Some("admin"));
        true
    }

    /// `resource` 가 있으면 [`Config::resource`] 와 같아야 한다.
    fn check_resource(&self, resource: Option<&str>) -> Result<(), OAuthError> {
        match resource {
            Some(r) if r != self.config.resource() => {
                Err(OAuthError::new("invalid_target", "resource must be this server's resource"))
            }
            _ => Ok(()),
        }
    }

    /// 역할이 가질 수 있는 스코프. 모르는 역할이면 비어 있다.
    fn role_scopes(&self, role: &str) -> &[String] {
        self.config.roles.iter().find(|(r, _)| r == role).map_or(&[], |(_, s)| s.as_slice())
    }

    /// `scopes` 중 `role` 이 지금 허용하는 것.
    fn narrow(&self, scopes: &[String], role: &str) -> Vec<String> {
        let allowed = self.role_scopes(role);
        scopes.iter().filter(|s| allowed.contains(s)).cloned().collect()
    }

    /// 있고 비활성이 아닌 계정.
    fn live_account(&self, id: &str) -> Option<Account> {
        let all = self.ledger.store.accounts().ok()?;
        all.into_iter().find(|a| a.id == id && !a.disabled)
    }

    /// 새 토큰과 그 해시를 담은 묶음.
    #[allow(clippy::too_many_arguments)]
    fn mint(
        &self,
        family_id: &str,
        account_id: &str,
        client_id: &str,
        scopes: Vec<String>,
        created_at: u64,
        now: u64,
        refresh_expires: u64,
    ) -> (Grant, TokenSet) {
        let access_token = random_token();
        let refresh_token = random_token();
        let grant = Grant {
            grant_id: random_token(),
            family_id: family_id.to_string(),
            account_id: account_id.to_string(),
            client_id: client_id.to_string(),
            scopes: scopes.clone(),
            access_hash: sha256_hex(&access_token),
            access_expires: now + self.config.access_ttl,
            refresh_hash: sha256_hex(&refresh_token),
            refresh_expires,
            created_at,
            last_used_at: now,
        };
        let set = TokenSet {
            access_token,
            refresh_token,
            expires_in: self.config.access_ttl,
            scope: scopes.join(" "),
        };
        (grant, set)
    }

    /// 갱신 토큰까지 만료된 묶음을 버리고 저장한다. 토큰 묶음 잠금을 쥔 채 부른다.
    fn save_grants(&self, mut all: Vec<Grant>, now: u64) -> Result<(), OAuthError> {
        all.retain(|g| g.refresh_expires > now);
        self.ledger.store.save_grants(&all).map_err(|_| OAuthError::storage())
    }

    /// 같은 `family_id` 의 묶음을 모두 지운다.
    fn drop_family(&self, family_id: &str) -> anyhow::Result<()> {
        let _held = self.ledger.hold_grants();
        let mut all = self.ledger.store.grants()?;
        all.retain(|g| g.family_id != family_id);
        self.ledger.store.save_grants(&all)
    }

    /// 클라이언트가 토큰을 받은 시각을 남긴다. 실패해도 토큰 발급은 그대로 둔다.
    fn touch_client(&self, client_id: &str, now: u64) {
        let _held = self.ledger.hold_clients();
        let Ok(mut all) = self.ledger.store.clients() else { return };
        if let Some(client) = all.iter_mut().find(|c| c.client_id == client_id) {
            client.last_used_at = Some(now);
            let _ = self.ledger.store.save_clients(&all);
        }
    }

    fn touch_grant(&self, grant_id: &str, now: u64) {
        let _held = self.ledger.hold_grants();
        let Ok(mut all) = self.ledger.store.grants() else { return };
        if let Some(grant) = all.iter_mut().find(|g| g.grant_id == grant_id) {
            grant.last_used_at = now;
            let _ = self.ledger.store.save_grants(&all);
        }
    }

    fn audit_grant(&self, kind: &str, grant: &Grant, detail: Option<&str>) {
        self.audit(kind, Some(&grant.account_id), Some(&grant.client_id), None, detail);
    }

    /// 감사 기록을 남긴다. 토큰·코드·verifier 는 넣지 않는다.
    pub(crate) fn audit(
        &self,
        kind: &str,
        account_id: Option<&str>,
        client_id: Option<&str>,
        addr: Option<&str>,
        detail: Option<&str>,
    ) {
        let written = self.ledger.store.audit(&AuditEntry {
            at: self.clock.now(),
            kind: kind.to_string(),
            account_id: account_id.map(str::to_string),
            client_id: client_id.map(str::to_string),
            addr: addr.map(str::to_string),
            detail: detail.map(str::to_string),
        });
        // 기록하지 못해도 요청은 그대로 처리한다. 운영자가 알 수 있게 한 줄만 남긴다(종류와 이유뿐, 비밀값 없음).
        if let Err(e) = written {
            eprintln!("authgate: 감사 기록({kind})을 남기지 못했다: {e:#}");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_base64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// RFC 7636 S256: verifier 는 43~128자의 unreserved 글자이고, 그 SHA-256 의 base64url 이
/// challenge 와 같아야 한다.
fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    let well_formed = (43..=128).contains(&verifier.len())
        && verifier.bytes().all(|b| is_base64url(b) || b == b'.' || b == b'~');
    well_formed && same(&URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())), challenge)
}

/// 등록할 수 있는 redirect URI 인가: `https://`, 호스트가 `127.0.0.1`·`localhost` 인
/// `http://`(포트 임의), 또는 `://` 앞이 `http`·`https`·`javascript`·`data`·`file` 이 아닌
/// 사설 스킴. 조각(`#`), 공백, 제어 문자, 사용자 정보(`@`)가 있으면 받지 않는다.
pub fn redirect_uri_allowed(uri: &str) -> bool {
    if uri.is_empty()
        || uri.len() > MAX_REDIRECT_URI_LEN
        || uri.contains('#')
        || uri.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    let scheme_ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme_ok {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    match scheme.to_ascii_lowercase().as_str() {
        "https" => !authority.is_empty() && !authority.contains('@'),
        "http" => crate::is_loopback(authority),
        "javascript" | "data" | "file" => false,
        _ => !rest.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{Accounts, Admin};
    use crate::secret::TestClock;
    use crate::store::{FileStore, Store};

    const START: u64 = 1_000_000_000;
    const DAY: u64 = 86_400;
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const REDIRECT: &str = "https://app.example/cb";
    const RESOURCE: &str = "https://h.example/mcp";

    struct Fixture {
        dir: tempfile::TempDir,
        store: Arc<FileStore>,
        clock: Arc<TestClock>,
        admin: Admin,
        oauth: OAuth,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(START));
        let accounts = Arc::new(Accounts::new(store.clone(), clock.clone()));
        let admin = Admin::new(accounts.clone(), vec!["member".into(), "viewer".into()]);
        let mut config = Config {
            app_name: "Demo".into(),
            public_url: "https://h.example".into(),
            resource_path: "/mcp".into(),
            data_dir: dir.path().to_path_buf(),
            scopes: vec![("demo:read".into(), "읽기".into()), ("demo:run".into(), "실행".into())],
            roles: vec![
                ("member".into(), vec!["demo:read".into(), "demo:run".into()]),
                ("viewer".into(), vec!["demo:read".into()]),
            ],
            ..Default::default()
        };
        config.validate().unwrap();
        let oauth = OAuth::new(accounts.ledger(), clock.clone(), config);
        admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        admin.add_account("lee", "이", "lee@h.example", "viewer").unwrap();
        // 처음 설정(비밀번호 변경, TOTP 등록)을 마친 계정만 토큰을 받는다.
        for id in ["kim", "lee"] {
            accounts.change_password(id, "correct horse battery").unwrap();
            let setup = accounts.begin_totp(id).unwrap();
            let code = crate::accounts::totp_code(&setup.secret, START / 30).unwrap();
            accounts.confirm_totp(id, &setup.secret, &code).unwrap();
        }
        Fixture { dir, store, clock, admin, oauth }
    }

    fn request(client: &Client) -> AuthRequest {
        AuthRequest {
            client_id: client.client_id.clone(),
            redirect_uri: REDIRECT.into(),
            code_challenge: CHALLENGE.into(),
            code_challenge_method: "S256".into(),
            scope: None,
            state: Some("xyz".into()),
            resource: Some(RESOURCE.into()),
        }
    }

    fn code_of(err: Result<impl Sized, OAuthError>) -> &'static str {
        match err {
            Ok(_) => "ok",
            Err(e) => e.code,
        }
    }

    impl Fixture {
        fn client(&self) -> Client {
            self.oauth.register("앱", &[REDIRECT.into()], "10.0.0.1").unwrap()
        }

        /// `account` 가 역할의 모든 스코프에 동의해 받은 인가 코드.
        fn code(&self, client: &Client, account: &str, role: &str) -> String {
            let req = request(client);
            let checked = self.oauth.check(&req, role).unwrap();
            self.oauth.issue_code(&req, account, &checked.scopes)
        }

        /// 갱신이 거절되면 그 오류 이름.
        fn refused(&self, refresh_token: &str, client: &Client) -> &'static str {
            code_of(self.oauth.refresh(refresh_token, &client.client_id))
        }

        fn tokens(&self, client: &Client, account: &str, role: &str) -> TokenSet {
            let code = self.code(client, account, role);
            self.oauth
                .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, Some(RESOURCE))
                .unwrap()
        }
    }

    #[test]
    fn redirect_uris() {
        for good in [
            "https://a.example/cb",
            "http://127.0.0.1:5123/cb",
            "http://localhost/cb",
            "cursor://auth/cb",
        ] {
            assert!(redirect_uri_allowed(good), "{good:?} 를 거절했다");
        }
        for bad in [
            "http://a.example/cb",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///c:/x",
            "https://a.example/cb#frag",
            "",
            // 사용자 정보로 호스트를 숨기는 주소
            "https://claude.ai@evil.com/cb",
            "https://a.example:443@evil.com/cb",
            "http://127.0.0.1@evil.com/cb",
            "http://localhost:80@evil.com/cb",
            // loopback 이름으로 시작하거나 끝나는 다른 호스트
            "http://localhost.evil.com/cb",
            "http://127.0.0.1.evil.com/cb",
            "http://evil.com/localhost",
            "http://evil-localhost/cb",
            // 조각, 다른 스킴, 대문자 스킴, 빈 호스트, 공백·제어 문자
            "cursor://auth/cb#x",
            "JAVASCRIPT://x/%0aalert(1)",
            "Data://text/html,x",
            "FILE:///c:/x",
            "HTTP://a.example/cb",
            "https:///cb",
            "https://a.example/c b",
            "https://a.example/\u{7}",
            "//a.example/cb",
            "1https://a.example/cb",
        ] {
            assert!(!redirect_uri_allowed(bad), "{bad:?} 를 받아들였다");
        }
        assert!(redirect_uri_allowed("HTTPS://a.example/cb"), "스킴은 대소문자를 가리지 않는다");
        assert!(redirect_uri_allowed("http://LOCALHOST:5123/cb"));
        let f = fixture();
        let bad = f.oauth.register("앱", &["http://a.example/cb".into()], "10.0.0.1");
        assert_eq!(code_of(bad), "invalid_redirect_uri");
        assert_eq!(code_of(f.oauth.register("앱", &[], "10.0.0.1")), "invalid_redirect_uri");
    }

    #[test]
    fn happy_path() {
        let f = fixture();
        let client = f.client();
        assert_eq!(client.redirect_uris, [REDIRECT]);
        let req = request(&client);
        let checked = f.oauth.check(&req, "member").unwrap();
        assert_eq!(checked.client.client_id, client.client_id);
        assert_eq!(checked.scopes, ["demo:read", "demo:run"]);
        let code = f.oauth.issue_code(&req, "kim", &checked.scopes);
        let set = f
            .oauth
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, Some(RESOURCE))
            .unwrap();
        assert_eq!(set.expires_in, 3600);
        assert_eq!(set.scope, "demo:read demo:run");
        assert_ne!(set.access_token, set.refresh_token);

        let v = f.oauth.verify(&set.access_token).unwrap();
        assert_eq!(v.account_id, "kim");
        assert_eq!(v.client_id, client.client_id);
        assert_eq!(v.scopes, ["demo:read", "demo:run"]);
        assert!(f.oauth.verify(&set.refresh_token).is_none());
        assert!(f.oauth.verify("nope").is_none());

        let views = f.oauth.grants();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].grant_id, v.grant_id);
        assert_eq!(views[0].account_id, "kim");
        assert_eq!(views[0].client_name, "앱");
    }

    #[test]
    fn pkce_is_required_and_checked() {
        let f = fixture();
        let client = f.client();

        let mut no_challenge = request(&client);
        no_challenge.code_challenge = String::new();
        assert_eq!(code_of(f.oauth.check(&no_challenge, "member")), "invalid_request");

        let mut plain = request(&client);
        plain.code_challenge = VERIFIER.into();
        plain.code_challenge_method = "plain".into();
        assert_eq!(code_of(f.oauth.check(&plain, "member")), "invalid_request");

        let code = f.code(&client, "kim", "member");
        let wrong = "x".repeat(43);
        let result = f.oauth.exchange_code(&code, &client.client_id, REDIRECT, &wrong, None);
        assert_eq!(code_of(result), "invalid_grant");

        let code = f.code(&client, "kim", "member");
        let result = f.oauth.exchange_code(&code, &client.client_id, REDIRECT, "", None);
        assert_eq!(code_of(result), "invalid_grant");
    }

    #[test]
    fn code_is_single_use_and_expires() {
        let f = fixture();
        let client = f.client();
        let exchange = |code: &str| {
            f.oauth.exchange_code(code, &client.client_id, REDIRECT, VERIFIER, Some(RESOURCE))
        };

        let late = f.code(&client, "kim", "member");
        f.clock.advance(61);
        assert_eq!(code_of(exchange(&late)), "invalid_grant");

        let code = f.code(&client, "kim", "member");
        f.clock.advance(59);
        let first = exchange(&code).unwrap();
        assert!(f.oauth.verify(&first.access_token).is_some());
        assert_eq!(code_of(exchange(&code)), "invalid_grant");
        assert!(f.oauth.verify(&first.access_token).is_none());
        assert_eq!(f.refused(&first.refresh_token, &client), "invalid_grant");
    }

    #[test]
    fn redirect_and_resource_must_match() {
        let f = fixture();
        let client = f.client();
        let other = f.oauth.register("다른 앱", &[REDIRECT.into()], "10.0.0.2").unwrap();

        let mut req = request(&client);
        req.redirect_uri = "https://app.example/cc".into();
        assert_eq!(code_of(f.oauth.check(&req, "member")), "invalid_request");

        let mut req = request(&client);
        req.resource = Some("https://h.example/other".into());
        assert_eq!(code_of(f.oauth.check(&req, "member")), "invalid_target");

        let mut req = request(&client);
        req.client_id = "unknown".into();
        assert_eq!(code_of(f.oauth.check(&req, "member")), "invalid_client");

        let code = f.code(&client, "kim", "member");
        let changed = "https://app.example/cc";
        let result = f.oauth.exchange_code(&code, &client.client_id, changed, VERIFIER, None);
        assert_eq!(code_of(result), "invalid_grant");

        let code = f.code(&client, "kim", "member");
        let result = f.oauth.exchange_code(
            &code,
            &client.client_id,
            REDIRECT,
            VERIFIER,
            Some("https://h.example/other"),
        );
        assert_eq!(code_of(result), "invalid_target");

        let code = f.code(&client, "kim", "member");
        let result = f.oauth.exchange_code(&code, &other.client_id, REDIRECT, VERIFIER, None);
        assert_eq!(code_of(result), "invalid_grant");

        let mut req = request(&client);
        req.resource = None;
        let checked = f.oauth.check(&req, "member").unwrap();
        let code = f.oauth.issue_code(&req, "kim", &checked.scopes);
        let set = f.oauth.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, None);
        let set = set.unwrap();
        assert!(f.oauth.verify(&set.access_token).is_some());
    }

    #[test]
    fn refresh_rotates_and_reuse_revokes_the_family() {
        let f = fixture();
        let client = f.client();
        let first = f.tokens(&client, "kim", "member");

        let second = f.oauth.refresh(&first.refresh_token, &client.client_id).unwrap();
        assert_eq!(second.expires_in, 3600);
        assert_eq!(second.scope, "demo:read demo:run");
        assert_ne!(second.refresh_token, first.refresh_token);
        assert!(f.oauth.verify(&first.access_token).is_none());
        assert!(f.oauth.verify(&second.access_token).is_some());
        assert_eq!(f.oauth.grants().len(), 1);

        let other = f.oauth.register("다른 앱", &[REDIRECT.into()], "10.0.0.2").unwrap();
        assert_eq!(f.refused(&second.refresh_token, &other), "invalid_grant");
        assert!(f.oauth.verify(&second.access_token).is_some());

        assert_eq!(f.refused(&first.refresh_token, &client), "invalid_grant");
        assert!(f.oauth.verify(&second.access_token).is_none());
        assert_eq!(f.refused(&second.refresh_token, &client), "invalid_grant");
        assert!(f.oauth.grants().is_empty());
    }

    #[test]
    fn scopes_are_limited_by_role() {
        let f = fixture();
        let client = f.client();
        let with_scope = |scope: Option<&str>| {
            let mut req = request(&client);
            req.scope = scope.map(str::to_string);
            f.oauth.check(&req, "viewer").map(|c| c.scopes)
        };
        assert_eq!(with_scope(None).unwrap(), ["demo:read"]);
        assert_eq!(with_scope(Some("demo:read demo:run")).unwrap(), ["demo:read"]);
        assert_eq!(code_of(with_scope(Some("demo:run"))), "invalid_scope");
        assert_eq!(code_of(with_scope(Some("demo:other"))), "invalid_scope");

        let mut req = request(&client);
        req.scope = Some("demo:run".into());
        assert_eq!(f.oauth.check(&req, "member").unwrap().scopes, ["demo:run"]);
    }

    #[test]
    fn role_changes_and_disabling_apply_at_once() {
        let f = fixture();
        let client = f.client();
        let set = f.tokens(&client, "kim", "member");

        f.admin.set_role("kim", "viewer").unwrap();
        assert_eq!(f.oauth.verify(&set.access_token).unwrap().scopes, ["demo:read"]);
        let narrowed = f.oauth.refresh(&set.refresh_token, &client.client_id).unwrap();
        assert_eq!(narrowed.scope, "demo:read");
        f.admin.set_role("kim", "member").unwrap();
        assert_eq!(f.oauth.verify(&narrowed.access_token).unwrap().scopes, ["demo:read"]);

        let lee = f.tokens(&client, "lee", "viewer");
        f.admin.set_disabled("lee", true).unwrap();
        assert!(f.oauth.verify(&lee.access_token).is_none());
        assert_eq!(f.refused(&lee.refresh_token, &client), "invalid_grant");

        let code = f.code(&client, "kim", "member");
        f.admin.set_disabled("kim", true).unwrap();
        let result = f.oauth.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, None);
        assert_eq!(code_of(result), "invalid_grant");
    }

    #[test]
    fn expiry() {
        let f = fixture();
        let client = f.client();
        let set = f.tokens(&client, "kim", "member");
        f.clock.advance(3599);
        assert!(f.oauth.verify(&set.access_token).is_some());
        f.clock.advance(2);
        assert!(f.oauth.verify(&set.access_token).is_none());
        let renewed = f.oauth.refresh(&set.refresh_token, &client.client_id).unwrap();
        assert!(f.oauth.verify(&renewed.access_token).is_some());

        let old = f.tokens(&client, "kim", "member");
        f.clock.advance(30 * DAY);
        assert_eq!(f.refused(&old.refresh_token, &client), "invalid_grant");
    }

    #[test]
    fn refresh_lifetime_is_absolute() {
        let f = fixture();
        let client = f.client();
        let first = f.tokens(&client, "kim", "member");
        f.clock.advance(29 * DAY);
        let second = f.oauth.refresh(&first.refresh_token, &client.client_id).unwrap();
        let hash = sha256_hex(&second.refresh_token);
        let grants = f.store.grants().unwrap();
        let renewed = grants.iter().find(|g| g.refresh_hash == hash).unwrap();
        assert_eq!(renewed.refresh_expires, START + 30 * DAY);
        f.clock.advance(DAY + 1);
        assert_eq!(f.refused(&second.refresh_token, &client), "invalid_grant");
    }

    #[test]
    fn registration_limits() {
        let f = fixture();
        let uris = [REDIRECT.to_string()];
        for _ in 0..20 {
            f.oauth.register("앱", &uris, "10.0.0.1").unwrap();
        }
        let refused = f.oauth.register("앱", &uris, "10.0.0.1");
        assert_eq!(code_of(refused), "temporarily_unavailable");
        f.oauth.register("앱", &uris, "10.0.0.2").unwrap();

        f.clock.advance(20 * DAY);
        let kept = f.oauth.register("앱", &uris, "10.0.0.1").unwrap();
        f.tokens(&kept, "kim", "member");
        let mut registered = 22;
        let mut addr = 100;
        while registered < 500 {
            for _ in 0..20.min(500 - registered) {
                f.oauth.register("앱", &uris, &format!("10.0.1.{addr}")).unwrap();
                registered += 1;
            }
            addr += 1;
        }
        assert_eq!(f.store.clients().unwrap().len(), 500);
        // 표가 차도 토큰을 받지 않은 가장 오래된 클라이언트를 지우고 받는다. 쓰는 클라이언트는 남는다.
        f.oauth.register("앱", &uris, "10.0.2.1").unwrap();
        let left = f.store.clients().unwrap();
        assert_eq!(left.len(), 500);
        assert!(left.iter().any(|c| c.client_id == kept.client_id));

        f.clock.advance(11 * DAY);
        f.oauth.register("앱", &uris, "10.0.2.1").unwrap();
        let left = f.store.clients().unwrap();
        assert_eq!(left.len(), 500 - 20 + 1);
        assert!(left.iter().any(|c| c.client_id == kept.client_id));
    }

    #[test]
    fn a_full_table_evicts_the_oldest_unused_client() {
        let f = fixture();
        let uris = [REDIRECT.to_string()];
        let used = f.oauth.register("쓰는 앱", &uris, "10.0.0.1").unwrap();
        f.tokens(&used, "kim", "member");
        f.clock.advance(1);
        let oldest_unused = f.oauth.register("안 쓰는 앱", &uris, "10.0.0.1").unwrap();
        f.clock.advance(1);
        // 한 주소에서 시간당 20개씩, 여러 시간에 걸쳐 표를 채운다(시간이 지나도 30일 안이라 지워지지 않는다).
        let mut registered = 2;
        while registered < 500 {
            for _ in 0..20.min(500 - registered) {
                f.oauth.register("채우기", &uris, "10.0.9.9").unwrap();
                registered += 1;
            }
            f.clock.advance(3600);
        }
        assert_eq!(f.store.clients().unwrap().len(), 500);
        let newest = f.oauth.register("새 앱", &uris, "10.0.9.9").expect("표가 차도 받아야 한다");
        let left = f.store.clients().unwrap();
        assert_eq!(left.len(), 500);
        assert!(left.iter().any(|c| c.client_id == used.client_id), "토큰을 받은 클라이언트를 지웠다");
        assert!(!left.iter().any(|c| c.client_id == oldest_unused.client_id), "가장 오래된 안 쓰는 클라이언트가 남았다");
        assert!(left.iter().any(|c| c.client_id == newest.client_id));

        // 모든 클라이언트가 토큰을 받은 적이 있을 때만 거절한다.
        let all: Vec<Client> = f
            .store
            .clients()
            .unwrap()
            .into_iter()
            .map(|mut c| {
                c.last_used_at = Some(f.clock.now());
                c
            })
            .collect();
        f.store.save_clients(&all).unwrap();
        let refused = f.oauth.register("앱", &uris, "10.0.9.8");
        assert_eq!(code_of(refused), "temporarily_unavailable");
    }

    #[test]
    fn resets_drop_live_codes_and_must_change_password_is_refused() {
        let f = fixture();
        let client = f.client();
        let exchange = |code: &str| {
            f.oauth.exchange_code(code, &client.client_id, REDIRECT, VERIFIER, Some(RESOURCE))
        };
        // 관리자가 비밀번호를 재설정하기 전에 나간 코드
        let code = f.code(&client, "kim", "member");
        f.admin.reset_password("kim").unwrap();
        assert_eq!(code_of(exchange(&code)), "invalid_grant");
        // 재설정 뒤(비밀번호를 아직 바꾸지 않은 계정)에 나간 코드도 받지 않는다.
        let code = f.code(&client, "kim", "member");
        assert_eq!(code_of(exchange(&code)), "invalid_grant");
    }

    /// 동의한 세션이 그 사이 지워졌으면(관리자가 계정을 멈추거나 재설정했으면) 코드를 내지 않는다.
    #[test]
    fn codes_are_issued_only_while_the_consenting_session_lives() {
        let f = fixture();
        let client = f.client();
        let req = request(&client);
        let checked = f.oauth.check(&req, "member").unwrap();
        let before = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap_or_default();
        assert_eq!(f.oauth.issue_code_while(&req, "kim", &checked.scopes, || false), None);
        assert!(lock(&f.oauth.codes).live.is_empty(), "끝난 세션으로 코드가 생겼다");
        let after = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap_or_default();
        assert_eq!(before.matches("code_issued").count(), after.matches("code_issued").count());

        let code = f.oauth.issue_code_while(&req, "kim", &checked.scopes, || true).unwrap();
        let tokens = f.oauth.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, Some(RESOURCE));
        assert_eq!(code_of(tokens), "ok");
    }

    #[test]
    fn tokens_are_stored_hashed() {
        let f = fixture();
        let client = f.client();
        let code = f.code(&client, "kim", "member");
        let first = f
            .oauth
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, None)
            .unwrap();
        let second = f.oauth.refresh(&first.refresh_token, &client.client_id).unwrap();
        let grants = std::fs::read_to_string(f.dir.path().join("grants.json")).unwrap();
        let audit = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap();
        for secret in [
            &first.access_token,
            &first.refresh_token,
            &second.access_token,
            &second.refresh_token,
        ] {
            assert!(!grants.contains(secret.as_str()));
            assert!(!audit.contains(secret.as_str()));
        }
        assert!(!audit.contains(&code));
        assert!(!audit.contains(VERIFIER));
        for kind in ["client_registered", "code_issued", "token_issued", "token_refreshed"] {
            assert!(audit.contains(kind), "{kind} 기록이 없다");
        }
    }

    /// 8개 스레드가 한꺼번에 `attempt` 를 부른 결과.
    fn burst<T: Send>(attempt: impl Fn() -> T + Sync) -> Vec<T> {
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        attempt()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    }

    #[test]
    fn concurrent_uses_let_exactly_one_win() {
        let f = fixture();
        let client = f.client();
        let code = f.code(&client, "kim", "member");
        let results = burst(|| {
            f.oauth.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER, None)
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let won = results.into_iter().find_map(Result::ok).unwrap();
        assert!(f.oauth.verify(&won.access_token).is_none());

        let set = f.tokens(&client, "kim", "member");
        let results = burst(|| f.oauth.refresh(&set.refresh_token, &client.client_id));
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let won = results.into_iter().find_map(Result::ok).unwrap();
        assert!(f.oauth.verify(&won.access_token).is_none());
    }

    #[test]
    fn revoke_drops_the_family() {
        let f = fixture();
        let client = f.client();
        let a = f.tokens(&client, "kim", "member");
        let b = f.tokens(&client, "kim", "member");
        let a2 = f.oauth.refresh(&a.refresh_token, &client.client_id).unwrap();

        f.oauth.revoke(&a2.refresh_token);
        assert!(f.oauth.verify(&a2.access_token).is_none());
        assert!(f.oauth.verify(&b.access_token).is_some());
        f.oauth.revoke("not a token");

        let id = f.oauth.verify(&b.access_token).unwrap().grant_id;
        assert!(f.oauth.revoke_grant(&id));
        assert!(!f.oauth.revoke_grant(&id));
        assert!(f.oauth.verify(&b.access_token).is_none());
        assert_eq!(f.refused(&b.refresh_token, &client), "invalid_grant");
        let audit = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap();
        assert!(audit.contains("token_revoked"));
    }
}
