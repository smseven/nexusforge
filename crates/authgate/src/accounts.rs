//! 계정: 비밀번호, TOTP, 잠금, 관리 함수.
//!
//! 비밀번호는 argon2id PHC 문자열로만 저장한다. TOTP 는 RFC 6238(SHA-1, 30초, 6자리)이고
//! 앞뒤 한 칸을 받으며, 받은 시간 단계를 저장해 같은 코드를 두 번 받지 않는다.
//! 로그인 실패 횟수와 잠금은 계정 id 기준으로 메모리에만 둔다.
//!
//! argon2 는 한 번에 약 19 MiB 를 쓴다. 비밀번호를 해시하거나 확인하는 일은 프로세스 전체에서
//! [`HASH_SLOTS`] 개까지만 동시에 하고([`HashSlot`]), 자리를 기다리는 시간도 [`HASH_WAIT`] 로 묶는다.
//! 그 가운데 [`NETWORK_HASH_SLOTS`] 개는 네트워크 요청과 계정 본인의 호출이, 나머지는 관리 함수만 쓴다.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha1::Sha1;

use crate::oauth::{GrantView, OAuth};
use crate::secret::{random_token, same, Clock};
use crate::session::Sessions;
use crate::store::{Account, Ledger, Store};

/// 비밀번호의 최소 글자 수.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// 잠금까지의 연속 실패 횟수.
const MAX_FAILURES: u32 = 5;
/// 잠금 시간(초).
const LOCK_SECS: u64 = 900;
/// TOTP 한 칸의 길이(초).
const TOTP_STEP_SECS: u64 = 30;
/// 임시 비밀번호의 글자 수.
const TEMPORARY_PASSWORD_CHARS: usize = 16;
/// 실패 기록이 이만큼 쌓이면 잠기지 않은 기록을 버린다.
const MAX_TRACKED_IDS: usize = 4096;
/// 계정 id 의 최대 길이(바이트). 더 긴 아이디는 실패 기록에 넣지 않는다.
const MAX_ID_LEN: usize = 32;
/// 동시에 할 수 있는 비밀번호 해시·확인의 수(모두 합친 것).
pub const HASH_SLOTS: usize = 4;
/// 그 가운데 네트워크 요청(로그인·비밀번호 변경 페이지)과 계정 본인의 동기 호출이 쓰는 자리. 나머지 하나는
/// 관리 함수(계정 추가, 비밀번호 초기화)만 쓴다. 로그인 요청이 몰려도 관리 작업은 그 자리에서 차례를 기다린다.
pub const NETWORK_HASH_SLOTS: usize = 3;
/// 로그인 페이지가 해시 자리를 기다리는 최대 시간. 넘으면 그 요청은 503 으로 끝난다.
pub const HASH_WAIT: Duration = Duration::from_secs(3);
/// 동기 호출(관리 함수 등)이 해시 자리를 기다리는 최대 시간.
pub const BLOCKING_HASH_WAIT: Duration = Duration::from_secs(60);

/// 네트워크 요청과 계정 본인의 동기 호출이 쓰는 해시 자리.
static HASHING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(NETWORK_HASH_SLOTS);
/// 관리 함수만 쓰는 해시 자리. 네트워크 요청이 닿는 함수는 이 자리를 잡지 않는다.
static RESERVED: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(HASH_SLOTS - NETWORK_HASH_SLOTS);
/// 지금 해시하고 있는 수와 지금까지 가장 많았던 수(시험에서 한도를 확인한다).
static HASHING_NOW: AtomicUsize = AtomicUsize::new(0);
static HASHING_PEAK: AtomicUsize = AtomicUsize::new(0);

/// 비밀번호를 해시하거나 확인할 자리 하나. 쥔 동안만 argon2 를 돌린다.
pub struct HashSlot {
    _permit: tokio::sync::SemaphorePermit<'static>,
}

impl HashSlot {
    /// 네트워크 요청의 자리가 날 때까지 [`HASH_WAIT`] 만큼 기다린다(블로킹 스레드를 쓰지 않는다). 넘으면 `None`.
    pub async fn acquire() -> Option<HashSlot> {
        let permit = tokio::time::timeout(HASH_WAIT, HASHING.acquire()).await.ok()?.ok()?;
        Some(HashSlot { _permit: permit })
    }

    /// 동기 코드에서 네트워크 요청과 같은 자리를 잡는다(계정 본인의 동기 호출). [`BLOCKING_HASH_WAIT`] 가 지나도록
    /// 자리가 나지 않으면 `None`. 관리 함수의 자리는 잡지 않는다.
    pub fn acquire_blocking() -> Option<HashSlot> {
        wait_for(&HASHING, BLOCKING_HASH_WAIT).map(|permit| HashSlot { _permit: permit })
    }

    /// 관리 함수의 자리를 잡는다. [`BLOCKING_HASH_WAIT`] 가 지나도록 나지 않으면 `None`.
    fn acquire_reserved() -> Option<HashSlot> {
        wait_for(&RESERVED, BLOCKING_HASH_WAIT).map(|permit| HashSlot { _permit: permit })
    }
}

/// 동기 코드에서 `slots` 의 자리를 `limit` 만큼 기다린다. tokio 런타임 없이 이 스레드를 재우고 깨우며 기다리고,
/// 기다리는 차례는 세마포어의 줄(먼저 기다린 쪽이 먼저)을 따른다. 시간이 지나면 줄에서 빠진다.
fn wait_for(slots: &'static tokio::sync::Semaphore, limit: Duration) -> Option<tokio::sync::SemaphorePermit<'static>> {
    use std::future::Future as _;
    use std::task::{Context, Poll, Wake, Waker};

    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut acquire = std::pin::pin!(slots.acquire());
    let deadline = Instant::now() + limit;
    loop {
        if let Poll::Ready(permit) = acquire.as_mut().poll(&mut cx) {
            return permit.ok();
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        std::thread::park_timeout(deadline - now);
    }
}

/// 지금까지 동시에 돈 비밀번호 해시·확인의 최대 수. 한도를 시험하는 데만 쓴다.
#[doc(hidden)]
pub fn hashing_peak() -> usize {
    HASHING_PEAK.load(Ordering::SeqCst)
}

/// argon2 를 한 번 돌리는 동안 동시 실행 수를 센다.
fn counted<T>(_slot: &HashSlot, work: impl FnOnce() -> T) -> T {
    let now = HASHING_NOW.fetch_add(1, Ordering::SeqCst) + 1;
    HASHING_PEAK.fetch_max(now, Ordering::SeqCst);
    // 이 크레이트의 시험에서는 argon2 를 가볍게 줄여 두므로, 겹침이 보이게 잠깐 머문다.
    #[cfg(test)]
    std::thread::sleep(Duration::from_millis(20));
    let result = work();
    HASHING_NOW.fetch_sub(1, Ordering::SeqCst);
    result
}

/// 비밀번호를 맞힌 뒤 남은 단계.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStep {
    /// TOTP 코드를 받아야 한다.
    NeedTotp,
    /// 비밀번호 변경이나 TOTP 등록이 남았다.
    NeedSetup,
    /// 남은 단계가 없다. [`Accounts::check_password`] 는 돌려주지 않고, 로그인 절차를
    /// 마친 쪽이 쓴다.
    Done,
}

/// 로그인 실패. 아이디가 없을 때와 비밀번호가 틀릴 때는 같은 [`LoginError::Invalid`] 다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginError {
    Invalid,
    /// 이 시각(unix 초)까지 잠겼다. `started` 면 이 시도의 실패로 잠금이 시작됐다(잠긴 동안의 거절은 false).
    Locked { until: u64, started: bool },
    /// 비밀번호는 맞지만 비활성 계정이다.
    Disabled,
    /// 비밀번호를 확인할 자리가 나지 않았다. 실패로 세지 않는다.
    Busy,
}

/// 비밀번호를 맞힌 결과. 확인한 해시를 들고 있어, 그 뒤에 만드는 것(세션)을 계정이 그대로일 때만 만들게 한다
/// ([`Accounts::while_unchanged`]). 해시는 화면이나 기록에 싣지 않는다.
pub(crate) struct Verified {
    id: String,
    hash: String,
    pub(crate) step: LoginStep,
}

/// 확인과 해시를 마치고 저장을 기다리는 비밀번호 변경([`Accounts::commit_password_change`]).
pub(crate) struct PasswordChange {
    id: String,
    /// 확인한 때의 비밀번호 해시. 저장할 때 이것과 같아야 한다.
    verified_hash: String,
    new_hash: String,
}

/// 비밀번호 변경이 거절된 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangeError {
    /// 지금 비밀번호가 맞지 않거나 잠겼다.
    Current(LoginError),
    /// 새 비밀번호가 짧다.
    TooShort,
    /// 확인한 뒤로 계정이 바뀌었거나(재설정, 비활성) 세션이 끝났다. 아무것도 쓰지 않았다. 다시 로그인해야 한다.
    Stale,
    /// 해시나 저장에 실패했다.
    Failed,
}

impl std::fmt::Display for ChangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChangeError::Current(_) => write!(f, "지금 비밀번호가 맞지 않는다"),
            ChangeError::TooShort => write!(f, "비밀번호는 {MIN_PASSWORD_CHARS}자 이상이어야 한다"),
            ChangeError::Stale => write!(f, "확인한 뒤로 계정이 바뀌었거나 없거나 비활성이다"),
            ChangeError::Failed => write!(f, "비밀번호를 저장하지 못했다"),
        }
    }
}

/// 화면과 관리 목록에 보일 계정. 비밀값은 담지 않는다.
#[derive(Debug, Clone, Serialize)]
pub struct AccountView {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
    pub disabled: bool,
    pub has_totp: bool,
    /// 다음 로그인에서 비밀번호를 바꿔야 한다(새 계정, 관리자가 재설정한 계정).
    pub must_change_password: bool,
    pub last_login_at: Option<u64>,
}

impl From<&Account> for AccountView {
    fn from(a: &Account) -> Self {
        Self {
            id: a.id.clone(),
            name: a.name.clone(),
            email: a.email.clone(),
            role: a.role.clone(),
            disabled: a.disabled,
            has_totp: a.totp_secret.is_some(),
            must_change_password: a.must_change_password,
            last_login_at: a.last_login_at,
        }
    }
}

/// TOTP 등록을 시작할 때 보여 줄 값. `Debug` 로는 비밀키와 주소를 보이지 않는다.
#[derive(Clone)]
pub struct TotpSetup {
    /// base32 비밀키.
    pub secret: String,
    /// `otpauth://totp/...` 주소(비밀키가 들어 있다).
    pub uri: String,
}

impl std::fmt::Debug for TotpSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpSetup").field("secret", &"<숨김>").field("uri", &"<숨김>").finish()
    }
}

/// 계정 id 의 연속 실패와 잠금.
#[derive(Default)]
struct Failures {
    /// 끝난 시도 중 연속 실패 수.
    count: u32,
    /// 검증 중인 시도 수. 끝나지 않은 시도도 실패로 셈해 동시에 5번을 넘겨 맞혀 보지 못하게 한다.
    pending: u32,
    until: u64,
}

/// 잠금 카운터에 자리를 잡아 둔 시도 하나. 결과 없이 버려지면 자리만 돌려준다.
struct Attempt<'a> {
    accounts: &'a Accounts,
    id: &'a str,
    open: bool,
}

impl Attempt<'_> {
    /// 실패를 센다. 5번째면 15분 잠그고 [`LoginError::Locked`] 를 돌려준다.
    fn fail(mut self, now: u64) -> LoginError {
        self.settle(|f| {
            f.count += 1;
            if f.count < MAX_FAILURES {
                return LoginError::Invalid;
            }
            f.count = 0;
            f.until = now + LOCK_SECS;
            LoginError::Locked { until: f.until, started: true }
        })
    }

    /// 로그인을 마쳤다. 연속 실패를 지운다.
    fn succeed(mut self) {
        self.settle(|f| f.count = 0);
    }

    fn settle<R>(&mut self, change: impl FnOnce(&mut Failures) -> R) -> R {
        self.open = false;
        let now = self.accounts.clock.now();
        let mut failures = self.accounts.failures.lock().unwrap_or_else(|e| e.into_inner());
        let entry = failures.entry(self.id.to_string()).or_default();
        entry.pending = entry.pending.saturating_sub(1);
        let result = change(entry);
        if entry.count == 0 && entry.pending == 0 && entry.until <= now {
            failures.remove(self.id);
        }
        result
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.open {
            self.settle(|_| ());
        }
    }
}

/// 로그인 확인과 본인의 비밀번호·TOTP 변경.
pub struct Accounts {
    ledger: Arc<Ledger>,
    clock: Arc<dyn Clock>,
    failures: Mutex<HashMap<String, Failures>>,
    /// OTP 앱에 보일 발급자 이름. 비어 있으면 `otpauth://` 주소에 넣지 않는다.
    issuer: String,
}

impl Accounts {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>) -> Self {
        Self {
            ledger: Arc::new(Ledger::new(store)),
            clock,
            failures: Mutex::new(HashMap::new()),
            issuer: String::new(),
        }
    }

    /// `otpauth://` 주소의 발급자(OTP 앱에 보일 이름)를 정한다.
    pub fn with_issuer(mut self, issuer: &str) -> Self {
        self.issuer = issuer.to_string();
        self
    }

    /// 계정과 토큰 묶음을 고칠 때 함께 쥐는 저장소와 잠금.
    pub fn ledger(&self) -> Arc<Ledger> {
        self.ledger.clone()
    }

    /// 아이디와 비밀번호를 확인한다. 없는 아이디에도 argon2 검증을 한 번 한다.
    /// 해시 자리를 [`HashSlot::acquire_blocking`] 으로 잡는다. 자리가 나지 않으면 [`LoginError::Busy`].
    /// 익명 요청을 받는 페이지는 자리를 먼저 잡고 [`Accounts::check_password_holding`] 을 쓴다.
    pub fn check_password(&self, id: &str, password: &str) -> Result<LoginStep, LoginError> {
        let slot = HashSlot::acquire_blocking().ok_or(LoginError::Busy)?;
        self.check_password_holding(&slot, id, password)
    }

    /// [`Accounts::check_password`] 와 같고, 해시 자리는 부르는 쪽이 잡아 둔 것을 쓴다.
    /// 32바이트보다 긴 아이디는 실패 기록에 넣지 않고(없는 아이디와 같은 검증을 한 번 한 뒤) 거절한다.
    pub fn check_password_holding(&self, slot: &HashSlot, id: &str, password: &str) -> Result<LoginStep, LoginError> {
        self.verify_login(slot, id, password).map(|verified| verified.step)
    }

    /// 비밀번호를 확인하고, 확인한 해시를 [`Verified`] 에 담아 돌려준다. argon2 는 계정 잠금 밖에서 돌리므로,
    /// 그 결과로 무엇을 만들 때는 [`Accounts::while_unchanged`] 로 계정이 그대로인지 다시 본다.
    pub(crate) fn verify_login(&self, slot: &HashSlot, id: &str, password: &str) -> Result<Verified, LoginError> {
        if id.len() > MAX_ID_LEN {
            verify_password(slot, dummy_hash(slot), password);
            return Err(LoginError::Invalid);
        }
        let now = self.clock.now();
        let attempt = self.reserve(id, now)?;
        let account = self.find(id);
        let matched = match &account {
            Some(a) => verify_password(slot, &a.password_hash, password),
            None => verify_password(slot, dummy_hash(slot), password),
        };
        let Some(account) = account.filter(|_| matched) else {
            return Err(attempt.fail(now));
        };
        if account.disabled {
            return Err(LoginError::Disabled);
        }
        let step = if account.must_change_password || account.totp_secret.is_none() {
            LoginStep::NeedSetup
        } else {
            LoginStep::NeedTotp
        };
        Ok(Verified { id: account.id, hash: account.password_hash, step })
    }

    /// `verified` 를 확인한 뒤로 계정이 그대로일 때(있고, 활성이고, 비밀번호 해시가 같을 때)만 계정 잠금을 쥔 채
    /// `then` 을 부른다. 관리자의 재설정·비활성은 같은 잠금 안에서 그 계정의 세션과 코드를 지우므로, `then` 이 만든
    /// 세션은 그보다 먼저 생겨 함께 지워지거나 아예 생기지 않는다. `then` 안에서는 세션 표 말고 다른 잠금을 쥐지 않는다.
    pub(crate) fn while_unchanged<T>(&self, verified: &Verified, then: impl FnOnce(&Account) -> T) -> Result<T, LoginError> {
        let _held = self.ledger.hold_accounts();
        let account = self.find(&verified.id).ok_or(LoginError::Invalid)?;
        if account.disabled {
            return Err(LoginError::Disabled);
        }
        if account.password_hash != verified.hash {
            return Err(LoginError::Invalid);
        }
        Ok(then(&account))
    }

    /// TOTP 코드를 확인한다. 받으면 그 시간 단계와 로그인 시각을 저장한다.
    pub fn check_totp(&self, id: &str, code: &str) -> Result<(), LoginError> {
        let now = self.clock.now();
        let attempt = self.reserve(id, now)?;
        let _held = self.ledger.hold_accounts();
        let mut all = self.ledger.store.accounts().map_err(|_| LoginError::Invalid)?;
        let Some(account) = all.iter_mut().find(|a| a.id == id) else {
            return Err(attempt.fail(now));
        };
        if account.disabled {
            return Err(LoginError::Disabled);
        }
        let step = account
            .totp_secret
            .as_deref()
            .and_then(|secret| matching_step(secret, code, now, account.totp_last_step));
        let Some(step) = step else {
            return Err(attempt.fail(now));
        };
        account.totp_last_step = step;
        account.last_login_at = Some(now);
        self.ledger.store.save_accounts(&all).map_err(|_| LoginError::Invalid)?;
        attempt.succeed();
        Ok(())
    }

    /// 비밀번호를 바꾸고 첫 로그인 표시를 지운다. 12자 미만이면 오류다.
    pub fn change_password(&self, id: &str, new_password: &str) -> Result<()> {
        let slot = HashSlot::acquire_blocking().ok_or_else(|| anyhow!("비밀번호를 해시할 자리가 나지 않았다"))?;
        self.change_password_holding(&slot, id, new_password)
    }

    /// [`Accounts::change_password`] 와 같고, 해시 자리는 부르는 쪽이 잡아 둔 것을 쓴다.
    /// 해시하는 사이에 비밀번호가 바뀌었으면(관리자의 재설정 등) 덮어쓰지 않는다.
    pub fn change_password_holding(&self, slot: &HashSlot, id: &str, new_password: &str) -> Result<()> {
        let change = self.prepare_password_change(slot, id, None, new_password).map_err(|e| anyhow!("{e}"))?;
        self.commit_password_change(change, || true).map_err(|e| anyhow!("{e}"))
    }

    /// 비밀번호 변경의 앞 절반: `current` 가 있으면 지금 비밀번호를 확인하고, 새 비밀번호를 해시한다. 저장하지 않는다.
    /// 확인한 해시(또는 `current` 가 없으면 지금 저장된 해시)를 담아 두고, [`Accounts::commit_password_change`] 가
    /// 그 해시가 그대로일 때만 저장한다.
    pub(crate) fn prepare_password_change(
        &self,
        slot: &HashSlot,
        id: &str,
        current: Option<&str>,
        new_password: &str,
    ) -> Result<PasswordChange, ChangeError> {
        if new_password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(ChangeError::TooShort);
        }
        let verified_hash = match current {
            Some(current) => self.verify_login(slot, id, current).map_err(ChangeError::Current)?.hash,
            None => self.find(id).filter(|a| !a.disabled).ok_or(ChangeError::Stale)?.password_hash,
        };
        let new_hash = hash_password(slot, new_password).map_err(|_| ChangeError::Failed)?;
        Ok(PasswordChange { id: id.to_string(), verified_hash, new_hash })
    }

    /// 비밀번호 변경의 뒤 절반. 계정 잠금을 쥔 채, 계정이 활성이고 비밀번호 해시가 확인한 것 그대로이며
    /// `claim_session()` 이 참일 때만 저장하고 첫 로그인 표시를 지운다. 아니면 아무것도 쓰지 않고 [`ChangeError::Stale`].
    /// `claim_session` 은 다른 검사를 모두 통과한 뒤 저장 직전에 계정 잠금 안에서 한 번 부른다. 페이지는 "부르는 쪽 세션이
    /// 남았으면 그 계정의 다른 세션을 지우고 참"([`Sessions::keep_only`])을 넘긴다. 그래서 같은 비밀번호로 들어온 다른
    /// 세션은 이 저장 뒤에 남지 않아, 그 세션이 준비해 둔 변경은 저장되지 못한다. 세션 표 말고 다른 잠금을 쥐지 않는다.
    pub(crate) fn commit_password_change(
        &self,
        change: PasswordChange,
        claim_session: impl FnOnce() -> bool,
    ) -> Result<(), ChangeError> {
        let _held = self.ledger.hold_accounts();
        let mut all = self.ledger.store.accounts().map_err(|_| ChangeError::Failed)?;
        let account = all.iter_mut().find(|a| a.id == change.id).ok_or(ChangeError::Stale)?;
        if account.disabled || account.password_hash != change.verified_hash || !claim_session() {
            return Err(ChangeError::Stale);
        }
        account.password_hash = change.new_hash;
        account.must_change_password = false;
        self.ledger.store.save_accounts(&all).map_err(|_| ChangeError::Failed)
    }

    /// 새 비밀키를 만든다. [`Accounts::confirm_totp`] 로 코드를 확인하기 전에는 저장하지 않는다.
    pub fn begin_totp(&self, id: &str) -> Result<TotpSetup> {
        if self.get(id).is_none() {
            bail!("계정이 없거나 비활성이다: {id}");
        }
        let bytes: [u8; 20] = rand::random();
        let secret = base32_encode(&bytes);
        let (label, issuer) = if self.issuer.is_empty() {
            (percent_encode(id), String::new())
        } else {
            let issuer = percent_encode(&self.issuer);
            (format!("{issuer}:{}", percent_encode(id)), format!("&issuer={issuer}"))
        };
        let uri = format!(
            "otpauth://totp/{label}?secret={secret}{issuer}&algorithm=SHA1&digits=6&period={TOTP_STEP_SECS}"
        );
        Ok(TotpSetup { secret, uri })
    }

    /// 비밀키로 만든 코드를 확인한 뒤 저장한다. 이때를 로그인한 때로 본다.
    /// 이미 비밀키가 있으면 거절한다. 지우는 것은 [`Admin::reset_totp`] 뿐이다.
    pub fn confirm_totp(&self, id: &str, secret: &str, code: &str) -> Result<()> {
        self.confirm_totp_while(id, secret, code, || true)
    }

    /// [`Accounts::confirm_totp`] 와 같고, 계정 잠금을 쥔 채 `claim_session()` 이 참일 때만 저장한다. `claim_session` 은
    /// 다른 검사(활성, 비밀키 없음, 코드)를 모두 통과한 뒤 저장 직전에 한 번 부른다. 페이지는 "등록을 시작한 세션이
    /// 남았으면 그 계정의 다른 세션을 지우고 참"을 넘긴다. 관리자가 그 사이 계정을 멈추거나 재설정했으면 그 세션은
    /// 지워졌으므로 등록하지 않는다. 세션 표 말고 다른 잠금을 쥐지 않는다.
    pub(crate) fn confirm_totp_while(
        &self,
        id: &str,
        secret: &str,
        code: &str,
        claim_session: impl FnOnce() -> bool,
    ) -> Result<()> {
        if base32_decode(secret)?.len() < 16 {
            bail!("TOTP 비밀키가 너무 짧다");
        }
        let now = self.clock.now();
        self.edit(id, |account| {
            if account.disabled {
                bail!("비활성 계정이다: {id}");
            }
            if account.totp_secret.is_some() {
                bail!("이미 TOTP 가 등록된 계정이다: {id}");
            }
            let Some(step) = matching_step(secret, code, now, 0) else {
                bail!("OTP 코드가 맞지 않는다");
            };
            // 틀린 코드로는 다른 세션을 지우지 않는다.
            if !claim_session() {
                bail!("등록을 시작한 세션이 끝났다");
            }
            account.totp_secret = Some(secret.to_string());
            account.totp_last_step = step;
            account.last_login_at = Some(now);
            Ok(())
        })?;
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = failures.get_mut(id) {
            entry.count = 0;
        }
        Ok(())
    }

    /// 계정을 본다. 없거나 비활성이면 `None`.
    pub fn get(&self, id: &str) -> Option<AccountView> {
        self.find(id).filter(|a| !a.disabled).map(|a| AccountView::from(&a))
    }

    /// 그 id 의 계정이 있는가(비활성 포함). 감사 기록에 받은 글을 계정 id 로 적을지 정할 때만 쓴다.
    pub(crate) fn exists(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    fn find(&self, id: &str) -> Option<Account> {
        let all = self.ledger.store.accounts().ok()?;
        all.into_iter().find(|a| a.id == id)
    }

    /// 계정 잠금을 쥔 채 계정 하나를 고쳐 저장한다. `change` 가 오류면 저장하지 않는다.
    fn edit(&self, id: &str, change: impl FnOnce(&mut Account) -> Result<()>) -> Result<()> {
        let _held = self.ledger.hold_accounts();
        let mut all = self.ledger.store.accounts()?;
        let account = all
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow!("계정이 없다: {id}"))?;
        change(account)?;
        self.ledger.store.save_accounts(&all)
    }

    /// 잠기지 않았고 끝난 실패와 검증 중인 시도를 합쳐 5번 미만일 때만 자리를 잡는다.
    /// 확인과 자리 잡기를 한 잠금 안에서 해서, 동시에 들어온 요청도 5번까지만 검증한다.
    fn reserve<'a>(&'a self, id: &'a str, now: u64) -> Result<Attempt<'a>, LoginError> {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if failures.len() >= MAX_TRACKED_IDS {
            failures.retain(|_, f| f.until > now || f.pending > 0);
        }
        let entry = failures.entry(id.to_string()).or_default();
        if entry.until > now {
            return Err(LoginError::Locked { until: entry.until, started: false });
        }
        if entry.count + entry.pending >= MAX_FAILURES {
            return Err(LoginError::Locked { until: now + LOCK_SECS, started: false });
        }
        entry.pending += 1;
        Ok(Attempt { accounts: self, id, open: true })
    }
}

/// 관리자의 계정·연결 관리. 임시 비밀번호는 돌려줄 뿐 어디에도 남기지 않는다.
///
/// 계정을 멈추거나 비밀번호·TOTP 를 재설정하면 그 계정의 브라우저 세션과 아직 쓰지 않은 인가 코드를
/// 모두 지운다. 잠금은 계정 → (클라이언트) → 인가 코드 → 토큰 묶음 순서로 쥐고, 세션 표는 그 안에서
/// 마지막에 잠깐만 쥔다(세션 표를 쥔 채 다른 잠금을 쥐는 곳은 없다).
///
/// 로그인 쪽은 이 잠금으로 끼어들 틈을 막는다: 비밀번호를 맞힌 뒤 세션을 만들 때, 비밀번호를 바꾸거나 TOTP 를
/// 등록할 때는 계정 잠금 안에서 계정이 그대로인지(와 세션이 남았는지) 보고 만들거나 쓰고, 세션을 바꿀 때는 바꿀
/// 세션이 남았을 때만 바꾸며([`Sessions::replace`]), 인가 코드는 인가 코드 잠금 안에서 세션이 남았을 때만 낸다.
pub struct Admin {
    accounts: Arc<Accounts>,
    roles: Vec<String>,
    oauth: Option<Arc<OAuth>>,
    sessions: Option<Arc<Sessions>>,
}

impl Admin {
    /// `roles` 는 계정에 줄 수 있는 역할 이름이다.
    pub fn new(accounts: Arc<Accounts>, roles: Vec<String>) -> Self {
        Self { accounts, roles, oauth: None, sessions: None }
    }

    /// 계정을 멈추거나 재설정할 때 지울 브라우저 세션 표.
    pub(crate) fn with_sessions(mut self, sessions: Arc<Sessions>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// 토큰 묶음 관리([`Admin::grants`], [`Admin::revoke_grant`])를 `oauth` 에 맡긴다.
    pub fn with_oauth(mut self, oauth: Arc<OAuth>) -> Self {
        self.oauth = Some(oauth);
        self
    }

    /// 갱신할 수 있는 토큰 묶음 목록. [`Admin::with_oauth`] 가 없으면 비어 있다.
    pub fn grants(&self) -> Vec<GrantView> {
        self.oauth.as_ref().map(|o| o.grants()).unwrap_or_default()
    }

    /// 고른 묶음과 같은 갱신 사슬의 묶음을 모두 지운다. 없으면 거짓.
    pub fn revoke_grant(&self, grant_id: &str) -> bool {
        self.oauth.as_ref().is_some_and(|o| o.revoke_grant(grant_id))
    }

    /// 계정을 더하고 임시 비밀번호를 돌려준다. 첫 로그인에서 바꿔야 한다.
    pub fn add_account(&self, id: &str, name: &str, email: &str, role: &str) -> Result<String> {
        if !valid_id(id) {
            bail!("계정 id 는 영문 소문자·숫자·`.`·`_`·`-` 2~32자여야 한다: {id:?}");
        }
        self.check_role(role)?;
        let temporary = temporary_password();
        let password_hash = hash_with_wait(&temporary)?;
        let ledger = &self.accounts.ledger;
        let _held = ledger.hold_accounts();
        let mut all = ledger.store.accounts()?;
        if all.iter().any(|a| a.id == id) {
            bail!("이미 있는 계정 id 다: {id}");
        }
        all.push(Account {
            id: id.to_string(),
            name: name.to_string(),
            email: email.to_string(),
            password_hash,
            totp_secret: None,
            totp_last_step: 0,
            role: role.to_string(),
            disabled: false,
            must_change_password: true,
            created_at: self.accounts.clock.now(),
            last_login_at: None,
        });
        ledger.store.save_accounts(&all)?;
        Ok(temporary)
    }

    /// 임시 비밀번호로 바꾸고 그 계정의 토큰 묶음, 브라우저 세션, 쓰지 않은 인가 코드를 모두 지운다.
    pub fn reset_password(&self, id: &str) -> Result<String> {
        let temporary = temporary_password();
        let password_hash = hash_with_wait(&temporary)?;
        self.edit_dropping_grants(id, true, true, |account| {
            account.password_hash = password_hash;
            account.must_change_password = true;
        })?;
        Ok(temporary)
    }

    /// TOTP 를 지운다. 다음 로그인에서 다시 등록한다. 그 계정의 브라우저 세션과 쓰지 않은 인가 코드도 지운다.
    pub fn reset_totp(&self, id: &str) -> Result<()> {
        self.edit_dropping_grants(id, false, true, |account| {
            account.totp_secret = None;
            account.totp_last_step = 0;
        })
    }

    /// 비활성으로 바꾸면 그 계정의 토큰 묶음, 브라우저 세션, 쓰지 않은 인가 코드를 모두 지운다.
    pub fn set_disabled(&self, id: &str, disabled: bool) -> Result<()> {
        self.edit_dropping_grants(id, disabled, disabled, |account| account.disabled = disabled)
    }

    pub fn set_role(&self, id: &str, role: &str) -> Result<()> {
        self.check_role(role)?;
        self.accounts.edit(id, |account| {
            account.role = role.to_string();
            Ok(())
        })
    }

    /// 비활성 계정을 포함한 모든 계정.
    pub fn accounts(&self) -> Result<Vec<AccountView>> {
        let all = self.accounts.ledger.store.accounts()?;
        Ok(all.iter().map(AccountView::from).collect())
    }

    fn check_role(&self, role: &str) -> Result<()> {
        if !self.roles.iter().any(|r| r == role) {
            bail!("없는 역할이다: {role:?}");
        }
        Ok(())
    }

    /// 계정을 고친 뒤 `drop_grants` 면 그 계정의 토큰 묶음을, `drop_sign_ins` 면 그 계정의 쓰지 않은
    /// 인가 코드와 브라우저 세션을 지운다. 잠금은 계정 → 인가 코드 → 토큰 묶음 순서로 끝까지 쥐고,
    /// 세션은 인가 코드 잠금 안에서 지운다(세션이 남았을 때만 코드를 내는 쪽이 같은 잠금을 쥐므로,
    /// 세션을 지운 뒤에 코드가 새로 생기지 않는다). 세션 표는 마지막 잠금이다.
    fn edit_dropping_grants(
        &self,
        id: &str,
        drop_grants: bool,
        drop_sign_ins: bool,
        change: impl FnOnce(&mut Account),
    ) -> Result<()> {
        let ledger = &self.accounts.ledger;
        let _accounts = ledger.hold_accounts();
        let mut all = ledger.store.accounts()?;
        let account = all
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow!("계정이 없다: {id}"))?;
        change(account);
        let save = || -> Result<()> {
            let _grants = ledger.hold_grants();
            ledger.store.save_accounts(&all)?;
            if drop_grants {
                let mut grants = ledger.store.grants()?;
                grants.retain(|g| g.account_id != id);
                ledger.store.save_grants(&grants)?;
            }
            if drop_sign_ins {
                if let Some(sessions) = &self.sessions {
                    sessions.remove_account(id);
                }
            }
            Ok(())
        };
        match (&self.oauth, drop_sign_ins) {
            (Some(oauth), true) => oauth.dropping_codes(id, save)?,
            _ => save()?,
        }
        Ok(())
    }
}

/// RFC 6238 TOTP 코드(SHA-1, 6자리). `step` 은 unix 초를 30으로 나눈 값이다.
pub fn totp_code(secret_base32: &str, step: u64) -> Result<String> {
    let key = base32_decode(secret_base32)?;
    let mut mac =
        Hmac::<Sha1>::new_from_slice(&key).map_err(|e| anyhow!("TOTP 키를 쓰지 못했다: {e}"))?;
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let value = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    Ok(format!("{:06}", value % 1_000_000))
}

/// `code`(공백은 무시)가 지금의 앞·지금·뒤 칸 중 `after` 보다 뒤인 칸의 코드면 그 칸을 돌려준다.
fn matching_step(secret: &str, code: &str, now: u64, after: u64) -> Option<u64> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = now / TOTP_STEP_SECS;
    [current.saturating_sub(1), current, current + 1]
        .into_iter()
        .filter(|step| *step > after)
        .find(|step| totp_code(secret, *step).is_ok_and(|expected| same(&expected, &code)))
}

/// `[a-z0-9._-]{2,32}`.
fn valid_id(id: &str) -> bool {
    (2..=32).contains(&id.len())
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// RFC 3986 의 unreserved 글자 말고는 모두 `%XX` 로 적는다.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn temporary_password() -> String {
    random_token()[..TEMPORARY_PASSWORD_CHARS].to_string()
}

/// argon2id 기본 매개변수. 이 크레이트의 단위 테스트에서만 가볍게 줄인다.
fn hasher() -> Argon2<'static> {
    #[cfg(not(test))]
    {
        Argon2::default()
    }
    #[cfg(test)]
    {
        Argon2::from(argon2::Params::new(1024, 1, 1, None).expect("시험용 argon2 매개변수"))
    }
}

fn hash_password(slot: &HashSlot, password: &str) -> Result<String> {
    counted(slot, || {
        hasher()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
            .map_err(|e| anyhow!("비밀번호를 해시하지 못했다: {e}"))
    })
}

/// 관리 함수의 자리를 기다려 잡은 뒤 해시한다(계정 추가, 비밀번호 초기화).
fn hash_with_wait(password: &str) -> Result<String> {
    let slot = HashSlot::acquire_reserved().ok_or_else(|| anyhow!("비밀번호를 해시할 자리가 나지 않았다"))?;
    hash_password(&slot, password)
}

fn verify_password(slot: &HashSlot, hash: &str, password: &str) -> bool {
    counted(slot, || PasswordVerifier::<str>::verify_password(&hasher(), password.as_bytes(), hash).is_ok())
}

/// 없는 아이디에도 같은 시간을 쓰려고 검증하는 고정 해시. 처음 쓸 때 한 번 만든다(잡아 둔 자리에서).
fn dummy_hash(slot: &HashSlot) -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| hash_password(slot, &random_token()).unwrap_or_default())
}

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// RFC 4648 base32, 패딩 없이.
fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(BASE32[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// RFC 4648 base32. 소문자와 끝의 `=` 도 받는다.
fn base32_decode(text: &str) -> Result<Vec<u8>> {
    let text = text.trim_end_matches('=');
    if text.is_empty() {
        bail!("TOTP 비밀키가 비었다");
    }
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let value = BASE32
            .iter()
            .position(|&b| b == c.to_ascii_uppercase())
            .context("TOTP 비밀키가 base32 가 아니다")?;
        buffer = (buffer << 5) | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::TestClock;
    use crate::store::{FileStore, Grant, Store};

    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    const START: u64 = 1_000_000_020;
    const NEW_PASSWORD: &str = "correct horse battery";

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Arc<FileStore>,
        clock: Arc<TestClock>,
        accounts: Arc<Accounts>,
        admin: Admin,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(START));
        let accounts = Arc::new(Accounts::new(store.clone(), clock.clone()));
        let admin = Admin::new(accounts.clone(), vec!["member".into(), "viewer".into()]);
        Fixture { _dir: dir, store, clock, accounts, admin }
    }

    impl Fixture {
        fn step(&self) -> u64 {
            self.clock.now() / 30
        }

        /// 비밀번호를 바꾸고 TOTP 를 등록한 계정을 만들고 비밀키를 돌려준다.
        fn ready(&self, id: &str) -> String {
            self.admin.add_account(id, "이름", "a@h.example", "member").unwrap();
            self.accounts.change_password(id, NEW_PASSWORD).unwrap();
            let setup = self.accounts.begin_totp(id).unwrap();
            let code = totp_code(&setup.secret, self.step()).unwrap();
            self.accounts.confirm_totp(id, &setup.secret, &code).unwrap();
            setup.secret
        }
    }

    fn grant(id: &str, account_id: &str) -> Grant {
        Grant {
            grant_id: id.into(),
            family_id: id.into(),
            account_id: account_id.into(),
            client_id: "c1".into(),
            scopes: vec!["demo:read".into()],
            access_hash: "aa".into(),
            access_expires: 100,
            refresh_hash: "bb".into(),
            refresh_expires: 200,
            created_at: 1,
            last_used_at: 1,
        }
    }

    #[test]
    fn totp_matches_rfc6238_vectors() {
        assert_eq!(totp_code(RFC_SECRET, 59 / 30).unwrap(), "287082");
        assert_eq!(totp_code(RFC_SECRET, 1_111_111_109 / 30).unwrap(), "081804");
    }

    #[test]
    fn totp_accepts_neighbor_steps_and_spaces_and_rejects_replay() {
        let f = fixture();
        let secret = f.ready("kim");
        f.clock.advance(300);
        let s = f.step();
        let code = |step: u64| totp_code(&secret, step).unwrap();

        assert_eq!(f.accounts.check_totp("kim", &code(s - 1)), Ok(()));
        assert_eq!(f.accounts.check_totp("kim", &code(s)), Ok(()));
        assert_eq!(f.accounts.check_totp("kim", &code(s + 1)), Ok(()));
        assert_eq!(f.accounts.check_totp("kim", &code(s + 1)), Err(LoginError::Invalid));

        f.clock.advance(90);
        let s = f.step();
        assert_eq!(f.accounts.check_totp("kim", &code(s - 2)), Err(LoginError::Invalid));
        assert_eq!(f.accounts.check_totp("kim", &code(s + 2)), Err(LoginError::Invalid));
        let current = code(s);
        let spaced = format!(" {} {} ", &current[..3], &current[3..]);
        assert_eq!(f.accounts.check_totp("kim", &spaced), Ok(()));
        assert_eq!(f.accounts.check_totp("kim", &current), Err(LoginError::Invalid));
    }

    #[test]
    fn first_login_requires_setup() {
        let f = fixture();
        let temporary = f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        assert_eq!(temporary.len(), 16);
        assert_eq!(f.accounts.check_password("kim", &temporary), Ok(LoginStep::NeedSetup));

        f.accounts.change_password("kim", NEW_PASSWORD).unwrap();
        assert_eq!(f.accounts.check_password("kim", &temporary), Err(LoginError::Invalid));
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), Ok(LoginStep::NeedSetup));

        let setup = f.accounts.begin_totp("kim").unwrap();
        assert_eq!(setup.secret.len(), 32);
        assert!(setup.uri.starts_with("otpauth://totp/"));
        assert!(setup.uri.contains(&format!("secret={}", setup.secret)));
        assert!(!f.accounts.get("kim").unwrap().has_totp);

        let wrong = totp_code(&setup.secret, f.step() + 5).unwrap();
        assert!(f.accounts.confirm_totp("kim", &setup.secret, &wrong).is_err());
        let code = totp_code(&setup.secret, f.step()).unwrap();
        f.accounts.confirm_totp("kim", &setup.secret, &code).unwrap();
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), Ok(LoginStep::NeedTotp));

        let view = f.accounts.get("kim").unwrap();
        assert!(view.has_totp);
        assert_eq!(view.last_login_at, Some(START));
        assert_eq!(f.accounts.check_totp("kim", &code), Err(LoginError::Invalid));
    }

    #[test]
    fn totp_uri_carries_the_issuer() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        let plain = f.accounts.begin_totp("kim").unwrap();
        assert!(plain.uri.starts_with("otpauth://totp/kim?secret="), "{}", plain.uri);
        assert!(!plain.uri.contains("issuer="));

        let named = Accounts::new(f.store.clone(), f.clock.clone()).with_issuer("데모 앱");
        let setup = named.begin_totp("kim").unwrap();
        let issuer = "%EB%8D%B0%EB%AA%A8%20%EC%95%B1";
        assert!(setup.uri.starts_with(&format!("otpauth://totp/{issuer}:kim?")), "{}", setup.uri);
        assert!(setup.uri.contains(&format!("&issuer={issuer}&")), "{}", setup.uri);
        assert!(setup.uri.contains(&format!("secret={}", setup.secret)));
    }

    #[test]
    fn five_failures_lock_for_fifteen_minutes() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        f.accounts.change_password("kim", NEW_PASSWORD).unwrap();

        for _ in 0..4 {
            let wrong = f.accounts.check_password("kim", "wrong password!");
            assert_eq!(wrong, Err(LoginError::Invalid));
        }
        // 다섯 번째 실패가 잠금을 시작하고, 잠긴 동안의 거절은 시작이 아니다.
        let started = Err(LoginError::Locked { until: START + 900, started: true });
        let locked = Err(LoginError::Locked { until: START + 900, started: false });
        assert_eq!(f.accounts.check_password("kim", "wrong password!"), started);
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), locked);
        f.clock.advance(899);
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), locked);
        f.clock.advance(1);
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), Ok(LoginStep::NeedSetup));
    }

    #[test]
    fn unknown_and_wrong_look_the_same() {
        let f = fixture();
        f.ready("kim");
        let unknown = f.accounts.check_password("ghost", NEW_PASSWORD);
        let wrong = f.accounts.check_password("kim", "wrong password!");
        assert_eq!(unknown, Err(LoginError::Invalid));
        assert_eq!(unknown, wrong);
        assert_eq!(f.accounts.check_totp("ghost", "123456"), Err(LoginError::Invalid));
        assert!(f.accounts.get("ghost").is_none());
    }

    #[test]
    fn short_passwords_are_refused() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        assert!(f.accounts.change_password("kim", &"a".repeat(11)).is_err());
        assert!(f.accounts.change_password("kim", "가나다라마바사아자차카").is_err());
        f.accounts.change_password("kim", &"a".repeat(12)).unwrap();
        assert_eq!(f.accounts.check_password("kim", &"a".repeat(12)), Ok(LoginStep::NeedSetup));
    }

    #[test]
    fn bad_ids_and_unknown_roles_are_refused() {
        let f = fixture();
        let long = "a".repeat(33);
        for bad in ["a", "Kim", "a b", "김철수", "../x", "a/b", "", long.as_str()] {
            assert!(f.admin.add_account(bad, "이름", "x@h.example", "member").is_err(), "{bad:?}");
        }
        assert!(f.admin.add_account("kim", "김", "kim@h.example", "admin").is_err());
        f.admin.add_account("k.i-m_9", "김", "kim@h.example", "viewer").unwrap();
        f.admin.add_account(&"b".repeat(32), "이름", "b@h.example", "member").unwrap();
        assert!(f.admin.set_role("k.i-m_9", "owner").is_err());
        f.admin.set_role("k.i-m_9", "member").unwrap();
        assert_eq!(f.accounts.get("k.i-m_9").unwrap().role, "member");
        assert_eq!(f.admin.accounts().unwrap().len(), 2);
    }

    #[test]
    fn duplicate_id_is_refused() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        assert!(f.admin.add_account("kim", "김2", "kim2@h.example", "viewer").is_err());
        let all = f.admin.accounts().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "김");
    }

    #[test]
    fn disabling_drops_grants_and_hides_the_account() {
        let f = fixture();
        f.ready("kim");
        f.ready("lee");
        f.store
            .save_grants(&[grant("g1", "kim"), grant("g2", "lee"), grant("g3", "kim")])
            .unwrap();

        f.admin.set_disabled("kim", true).unwrap();
        let left: Vec<String> = f.store.grants().unwrap().into_iter().map(|g| g.grant_id).collect();
        assert_eq!(left, ["g2"]);
        assert!(f.accounts.get("kim").is_none());
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), Err(LoginError::Disabled));
        let listed = f.admin.accounts().unwrap();
        assert!(listed.iter().any(|a| a.id == "kim" && a.disabled));

        f.admin.set_disabled("kim", false).unwrap();
        assert!(f.accounts.get("kim").is_some());

        let temporary = f.admin.reset_password("lee").unwrap();
        assert!(f.store.grants().unwrap().is_empty());
        assert_eq!(f.accounts.check_password("lee", &temporary), Ok(LoginStep::NeedSetup));
        assert_eq!(f.accounts.check_password("lee", NEW_PASSWORD), Err(LoginError::Invalid));

        f.admin.reset_totp("kim").unwrap();
        assert!(!f.accounts.get("kim").unwrap().has_totp);
        assert_eq!(f.accounts.check_password("kim", NEW_PASSWORD), Ok(LoginStep::NeedSetup));
    }

    /// 16개 스레드가 한꺼번에 `attempt` 를 부른 결과.
    fn burst<T: Send>(attempt: impl Fn() -> T + Sync) -> Vec<T> {
        let barrier = std::sync::Barrier::new(16);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..16)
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

    fn assert_at_most_five_invalid<T: std::fmt::Debug>(results: &[Result<T, LoginError>]) {
        let invalid = results.iter().filter(|r| matches!(r, Err(LoginError::Invalid))).count();
        assert!(invalid <= 5, "{invalid} 번 검증했다: {results:?}");
        let rest_locked = results
            .iter()
            .all(|r| matches!(r, Err(LoginError::Invalid | LoginError::Locked { .. })));
        assert!(rest_locked, "{results:?}");
    }

    #[test]
    fn concurrent_wrong_passwords_are_checked_at_most_five_times() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        f.accounts.change_password("kim", NEW_PASSWORD).unwrap();

        let results = burst(|| f.accounts.check_password("kim", "wrong password!"));
        assert_at_most_five_invalid(&results);
        let after = f.accounts.check_password("kim", NEW_PASSWORD);
        assert!(matches!(after, Err(LoginError::Locked { .. })), "{after:?}");
    }

    #[test]
    fn concurrent_wrong_totp_codes_are_checked_at_most_five_times() {
        let f = fixture();
        let secret = f.ready("kim");
        f.clock.advance(300);
        let s = f.step();
        let near: Vec<String> =
            (s - 1..=s + 1).map(|step| totp_code(&secret, step).unwrap()).collect();
        let wrong = (0..1_000_000)
            .map(|n| format!("{n:06}"))
            .find(|c| !near.contains(c))
            .unwrap();

        let results = burst(|| f.accounts.check_totp("kim", &wrong));
        assert_at_most_five_invalid(&results);
        let correct = f.accounts.check_totp("kim", &near[1]);
        assert!(matches!(correct, Err(LoginError::Locked { .. })), "{correct:?}");
    }

    #[test]
    fn hashing_never_runs_more_than_the_slots_at_once() {
        let f = fixture();
        let next = AtomicUsize::new(0);
        // 아이디마다 따로 세므로 잠금에 걸리지 않고 16번 모두 argon2 를 돌린다.
        let results = burst(|| {
            let n = next.fetch_add(1, Ordering::SeqCst);
            f.accounts.check_password(&format!("ghost{n}"), "wrong password!")
        });
        assert!(results.iter().all(|r| *r == Err(LoginError::Invalid)), "{results:?}");
        let peak = hashing_peak();
        assert!(peak <= HASH_SLOTS, "비밀번호 확인이 동시에 {peak}개 돌았다(한도 {HASH_SLOTS})");
    }

    #[test]
    fn overlong_ids_are_not_tracked() {
        let f = fixture();
        let long = "a".repeat(MAX_ID_LEN + 1);
        for _ in 0..10 {
            assert_eq!(f.accounts.check_password(&long, "wrong password!"), Err(LoginError::Invalid));
        }
        assert!(f.accounts.failures.lock().unwrap().is_empty(), "긴 아이디의 실패를 기록했다");
    }

    #[test]
    fn totp_setup_debug_hides_the_secret() {
        let setup = TotpSetup { secret: RFC_SECRET.into(), uri: format!("otpauth://totp/x?secret={RFC_SECRET}") };
        let shown = format!("{setup:?}");
        assert!(!shown.contains(RFC_SECRET), "{shown}");
    }

    fn stored(f: &Fixture, id: &str) -> Account {
        f.store.accounts().unwrap().into_iter().find(|a| a.id == id).unwrap()
    }

    fn slot() -> HashSlot {
        HashSlot::acquire_blocking().unwrap()
    }

    /// 확인·해시를 마친 비밀번호 변경과 저장 사이에 관리자가 끼어들면 저장하지 않는다(덮어쓰지 않는다).
    #[test]
    fn a_password_change_verified_before_an_admin_action_is_not_saved() {
        let f = fixture();
        f.ready("kim");

        // 지금 비밀번호를 확인하고 해시한 뒤, 저장 전에 관리자가 재설정한다.
        let change = f.accounts.prepare_password_change(&slot(), "kim", Some(NEW_PASSWORD), "another long password").unwrap();
        let temporary = f.admin.reset_password("kim").unwrap();
        assert_eq!(f.accounts.commit_password_change(change, || true), Err(ChangeError::Stale));
        assert!(stored(&f, "kim").must_change_password, "재설정의 첫 로그인 표시가 지워졌다");
        assert_eq!(f.accounts.check_password("kim", &temporary), Ok(LoginStep::NeedSetup), "임시 비밀번호가 살아 있어야 한다");
        assert_eq!(f.accounts.check_password("kim", "another long password"), Err(LoginError::Invalid));

        // 처음 설정(지금 비밀번호를 묻지 않는 변경)도 같다: 그 사이 다시 재설정되면 쓰지 않는다.
        let change = f.accounts.prepare_password_change(&slot(), "kim", None, "another long password").unwrap();
        let second = f.admin.reset_password("kim").unwrap();
        assert_eq!(f.accounts.commit_password_change(change, || true), Err(ChangeError::Stale));
        assert_eq!(f.accounts.check_password("kim", &second), Ok(LoginStep::NeedSetup));

        // 그 사이 멈춘 계정, 세션이 끝난 경우에도 쓰지 않는다.
        let change = f.accounts.prepare_password_change(&slot(), "kim", None, "another long password").unwrap();
        f.admin.set_disabled("kim", true).unwrap();
        assert_eq!(f.accounts.commit_password_change(change, || true), Err(ChangeError::Stale));
        f.admin.set_disabled("kim", false).unwrap();
        let change = f.accounts.prepare_password_change(&slot(), "kim", None, "another long password").unwrap();
        assert_eq!(f.accounts.commit_password_change(change, || false), Err(ChangeError::Stale));
        assert!(stored(&f, "kim").must_change_password);
        assert_eq!(f.accounts.check_password("kim", &second), Ok(LoginStep::NeedSetup));

        // 끼어든 것이 없으면 바뀐다.
        let change = f.accounts.prepare_password_change(&slot(), "kim", Some(&second), "another long password").unwrap();
        f.accounts.commit_password_change(change, || true).unwrap();
        assert!(!stored(&f, "kim").must_change_password);
        assert_eq!(f.accounts.check_password("kim", "another long password"), Ok(LoginStep::NeedTotp));
    }

    /// 비밀번호를 맞힌 뒤 세션을 만들기 전에 관리자가 재설정하거나 멈추면 아무것도 만들지 않는다.
    #[test]
    fn a_login_verified_before_a_reset_creates_nothing() {
        let f = fixture();
        f.ready("kim");
        let made = std::cell::Cell::new(0);

        let verified = f.accounts.verify_login(&slot(), "kim", NEW_PASSWORD).unwrap();
        f.admin.reset_password("kim").unwrap();
        assert_eq!(f.accounts.while_unchanged(&verified, |_| made.set(made.get() + 1)), Err(LoginError::Invalid));

        let temporary = f.admin.reset_password("kim").unwrap();
        let verified = f.accounts.verify_login(&slot(), "kim", &temporary).unwrap();
        f.admin.set_disabled("kim", true).unwrap();
        assert_eq!(f.accounts.while_unchanged(&verified, |_| made.set(made.get() + 1)), Err(LoginError::Disabled));
        assert_eq!(made.get(), 0, "바뀐 계정으로 세션을 만들었다");

        // 그대로면 그때의 계정을 보고 만든다.
        f.admin.set_disabled("kim", false).unwrap();
        let verified = f.accounts.verify_login(&slot(), "kim", &temporary).unwrap();
        let seen = f.accounts.while_unchanged(&verified, |account| account.must_change_password).unwrap();
        assert!(seen);
    }

    /// TOTP 등록은 등록을 시작한 세션이 남았을 때만 저장한다.
    #[test]
    fn totp_confirmation_needs_the_session_that_started_it() {
        let f = fixture();
        f.admin.add_account("kim", "김", "kim@h.example", "member").unwrap();
        f.accounts.change_password("kim", NEW_PASSWORD).unwrap();
        let setup = f.accounts.begin_totp("kim").unwrap();
        let code = totp_code(&setup.secret, f.step()).unwrap();
        assert!(f.accounts.confirm_totp_while("kim", &setup.secret, &code, || false).is_err());
        assert_eq!(stored(&f, "kim").totp_secret, None, "끝난 세션으로 TOTP 가 등록됐다");
        f.accounts.confirm_totp_while("kim", &setup.secret, &code, || true).unwrap();
        assert_eq!(stored(&f, "kim").totp_secret, Some(setup.secret));
    }

    #[test]
    fn confirm_totp_refuses_to_replace_an_existing_secret() {
        let f = fixture();
        let secret = f.ready("kim");
        let stored = |f: &Fixture| {
            let all = f.store.accounts().unwrap();
            all.into_iter().find(|a| a.id == "kim").unwrap().totp_secret
        };

        let other = f.accounts.begin_totp("kim").unwrap();
        let code = totp_code(&other.secret, f.step()).unwrap();
        assert!(f.accounts.confirm_totp("kim", &other.secret, &code).is_err());
        assert_eq!(stored(&f), Some(secret));

        f.admin.reset_totp("kim").unwrap();
        f.accounts.confirm_totp("kim", &other.secret, &code).unwrap();
        assert_eq!(stored(&f), Some(other.secret));
    }
}
