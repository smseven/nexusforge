//! 기존 git 저장소를 작업 폴더로 연결하고, 결과를 브랜치로 돌려보낸다.
//!
//! - 가져오기: 원본 저장소의 현재 커밋을 분리된(detached) worktree 로 꺼낸다. 원본 작업 트리와
//!   현재 브랜치는 건드리지 않는다.
//! - 돌려보내기: 사람이 변경 내용을 확인하고 요청했을 때만 worktree 에서 커밋하고, 원본 저장소의
//!   `nexus/<실행 id>` 브랜치가 그 커밋을 가리키게 한다. 병합은 사람이 한다.
//! - 올리기: 원격 팀원이 변경을 확인하고 요청했을 때만 결과 브랜치 하나를 정해 둔 remote 로 올린다
//!   (`push_result`). 다른 브랜치, 태그, 강제 push 는 하지 않는다. PR 은 팀원이 직접 연다.
//!
//! 여기서 실행하는 git 은 하네스 자신의 동작이다. 인자는 모두 고정돼 있고 셸을 거치지 않으며,
//! 에이전트가 고친 스크립트가 호스트에서 실행되지 않도록 저장소의 git 훅을 끈다.
//!
//! 작업 폴더는 에이전트가 컨테이너 안에서 마음대로 바꿀 수 있다. 그래서 작업 폴더에서 저장소를 찾지 않는다
//! (작업 폴더의 `.git` 을 에이전트가 만든 저장소로 바꾸면 그 설정의 필터가 호스트에서 실행된다).
//! 연결할 때 worktree 관리 폴더(`<원본>/.git/worktrees/<이름>`)를 실행 기록 폴더에 고정하고, 작업 폴더를 다루는
//! git 은 언제나 `--git-dir=<관리 폴더> --work-tree=<작업 폴더>` 로 부른다. 작업 폴더 안의 다른 저장소(gitlink,
//! 에이전트가 만든 저장소)는 스테이징하지 않아, git 이 그 저장소의 설정으로 하위 git 을 띄우지 않는다.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::config::HarnessConfig;

/// 화면에 싣는 diff 의 최대 크기(바이트)
const DIFF_LIMIT: usize = 200_000;

/// 화면에 싣는 시크릿 경고의 최대 개수. 전체 개수는 따로 알려 준다.
const SECRET_LIMIT: usize = 50;

/// 저장소를 연결한 실행에서 에이전트가 쓸 수 없는 git 명령. 커밋과 브랜치 조작은 하네스만 한다.
const AGENT_BLOCKED_GIT: [&str; 14] = [
    "git commit",
    "git push",
    "git reset",
    "git checkout",
    "git switch",
    "git branch",
    "git worktree",
    "git config",
    "git remote",
    "git merge",
    "git rebase",
    "git stash",
    "git tag",
    "git update-ref",
];

/// 실행에 연결된 저장소
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoLink {
    /// 원본 저장소의 최상위 폴더
    pub source: String,
    /// 가져온 시점의 커밋
    pub base: String,
    /// 가져온 시점에 원본이 있던 브랜치. 분리된 HEAD 였으면 없다.
    pub base_branch: Option<String>,
    /// 결과를 돌려보낼 브랜치
    pub branch: String,
    /// 가져온 시점에 원본 작업 트리에 있던 커밋되지 않은 변경 수. 작업 폴더에는 들어 있지 않다.
    pub dirty: usize,
    /// 비어 있는 폴더. git 의 훅 경로로 지정해 저장소의 훅을 끈다.
    #[serde(skip)]
    hooks_off: PathBuf,
    /// 이 실행의 worktree 관리 폴더. 찾지 못했으면 그 이유. 작업 폴더를 다루는 git 은 이 폴더로만 부른다.
    #[serde(skip)]
    admin: Result<PathBuf, String>,
}

/// 실행 기록 폴더에 worktree 관리 폴더의 경로를 남기는 파일. 작업 폴더 밖이라 에이전트가 바꿀 수 없다.
pub const ADMIN_FILE: &str = "worktree-admin";

/// 실행 기록 폴더에 하네스가 이 실행에서 만든 커밋 번호를 한 줄씩 남기는 파일. 커밋 객체를 만든 뒤, 참조를 옮기기 전에 적는다.
/// 작업 폴더 밖이라 에이전트가 바꿀 수 없다. 결과 브랜치를 올릴 때 실행 기록의 `repo.committed` 와 함께 근거가 된다.
pub const COMMITS_FILE: &str = "harness-commits";

/// 하네스의 git 이 물려받지 않는 환경 변수. 저장소·작업 트리·인덱스·설정을 다른 곳으로 돌리거나, 고정한 명령의 뜻을
/// 바꾼다: 경로 패턴 해석(`:(exclude,literal)` 로 빼는 자리를 글자 그대로의 파일 이름으로 읽게 한다), 속성을 읽는 곳,
/// 허용할 전송 방식(`protocol.ext.allow=never` 를 덮어쓴다), Windows 에서 표준 입출력을 파일로 돌리기, 추적 출력의
/// 자격 증명 가리기. 소유자 자신의 설정 파일(`GIT_CONFIG_GLOBAL` 등), 작성자, ssh·자격 증명 도우미는 그대로 쓴다.
const GIT_ENV_CLEARED: [&str; 28] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_PAGER",
    "GIT_QUARANTINE_PATH",
    "GIT_SHALLOW_FILE",
    "GIT_PREFIX",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_ATTR_SOURCE",
    "GIT_ALLOW_PROTOCOL",
    "GIT_REDIRECT_STDIN",
    "GIT_REDIRECT_STDOUT",
    "GIT_REDIRECT_STDERR",
    "GIT_TRACE_REDACT",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    /// git 의 상태 글자: A(추가), M(수정), D(삭제), T(종류 변경)
    pub status: String,
}

/// 아직 커밋하지 않은 변경
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub files: Vec<ChangedFile>,
    pub diff: String,
    pub truncated: bool,
    /// 지금 작업 폴더 내용의 식별자. 커밋을 요청할 때 그대로 돌려보내, 확인한 내용과 커밋할 내용이 같은지 검사한다.
    pub tree: String,
    /// 작업 폴더의 현재 커밋
    pub head: String,
    /// 이 실행에서 이미 커밋한 것이 있는지
    pub committed: bool,
    /// 커밋할 변경에서 새로 들어온 줄 가운데 시크릿으로 보이는 곳(앞에서 `SECRET_LIMIT` 개까지).
    /// 하나라도 있으면 사람이 확인했다고 표시해야 커밋할 수 있다.
    pub secrets: Vec<SecretFinding>,
    /// 시크릿으로 보이는 곳의 전체 개수
    pub secrets_total: usize,
}

/// 커밋할 변경에서 시크릿으로 보이는 한 줄. 값 자체는 싣지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretFinding {
    pub path: String,
    /// 바뀐 뒤 파일에서의 줄 번호(1부터)
    pub line: usize,
    /// 걸린 패턴의 이름(`guardrails::scan_secrets`)
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Committed {
    pub branch: String,
    pub commit: String,
    pub files: usize,
    /// 사람이 확인하고 넘어간 시크릿 경고 수. 경고가 없었으면 0.
    pub secrets: usize,
}

/// 커밋의 작성자(author). 원격 팀원이 올릴 때 그 팀원으로 적는다. 커밋한 사람(committer)은 저장소 설정 그대로다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub email: String,
}

impl Author {
    /// git 의 `이름 <이메일>` 형식을 깨뜨릴 수 있는 값은 받지 않는다.
    fn validate(&self) -> Result<()> {
        for (what, value) in [("이름", &self.name), ("이메일", &self.email)] {
            if value.trim().is_empty() {
                bail!("커밋 작성자의 {what}이 비어 있습니다");
            }
            if value.contains(['<', '>', '\n', '\r', '\0']) {
                bail!("커밋 작성자의 {what}에 쓸 수 없는 글자(<, >, 줄바꿈)가 있습니다");
            }
        }
        Ok(())
    }
}

/// 결과 브랜치를 올린 결과
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pushed {
    pub remote: String,
    pub branch: String,
    /// 올린 결과 브랜치의 커밋
    pub commit: String,
    /// GitHub·GitLab 이면 기준 브랜치와 비교하는 페이지 주소. 자격 증명은 들어 있지 않다.
    pub compare_url: Option<String>,
}

/// `push_result` 의 시간 제한
const PUSH_LIMIT: Duration = Duration::from_secs(60);

/// remote 이름. 인자로 넘기므로 옵션이나 주소·경로로 읽힐 수 있는 값은 받지 않는다.
fn check_remote(remote: &str) -> Result<()> {
    let ok = !remote.is_empty()
        && !remote.starts_with('-')
        && !remote.chars().all(|c| c == '.')
        && remote.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        bail!("remote 이름으로 쓸 수 없는 값입니다: {remote:?}");
    }
    Ok(())
}

/// 주소에 든 `user:password@` 와 쿼리(`?...`, 토큰을 싣는 곳)를 지운다. 오류 메시지에 자격 증명이 실리지 않게 한다.
/// 비밀번호에 `/` 가 들어 있어도 지운다: 주소 조각에서 마지막 `@` 앞이 `/` 없이 이어지거나 첫 `/` 앞에 `:` 가 있으면
/// 사용자 정보로 본다(경로에 `@` 가 든 드문 주소는 호스트까지 지워질 수 있지만 자격 증명은 남지 않는다).
fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>')).unwrap_or(tail.len());
        let mut url = &tail[..end];
        if let Some(user_end) = url.rfind('@') {
            let before = &url[..user_end];
            let userinfo = match before.find('/') {
                None => true,
                Some(slash) => before[..slash].contains(':'),
            };
            if userinfo {
                url = &url[user_end + 1..];
            }
        }
        out.push_str(url.split('?').next().unwrap_or_default());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// git 의 메시지에서 remote 주소를 지운다. 주소가 이 PC 의 경로일 수 있어, 원격 팀원에게 보이는 이유에 싣지 않는다.
/// 적힌 그대로, 자격 증명을 뺀 꼴, `\`·`/` 표기를 모두 지운다. 그 밖의 주소에 든 자격 증명도 지운다.
fn hide_url(text: &str, url: &str, remote: &str) -> String {
    let mut text = text.to_string();
    let plain = redact(url);
    let mut forms = vec![url.to_string(), plain.clone(), url.replace('\\', "/"), url.replace('/', "\\"), plain.replace('\\', "/"), plain.replace('/', "\\")];
    forms.retain(|form| form.chars().count() >= 4);
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    for form in forms {
        text = text.replace(&form, &format!("<{remote} 의 주소>"));
    }
    redact(&text)
}

/// URL 에 넣는 브랜치 이름. 경로에 그대로 둘 수 있는 글자 밖은 퍼센트 인코딩한다.
fn url_part(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// remote 주소가 GitHub·GitLab 형식이면 `base_branch` 와 `branch` 를 비교하는 페이지 주소를 만든다.
/// `https://host/owner/repo(.git)`, `git@host:owner/repo(.git)`, `ssh://git@host/owner/repo` 를 받는다.
/// 주소의 자격 증명(`user:password@`)은 버린다. 그 밖의 호스트나 형식이면 없다.
pub fn compare_url(remote_url: &str, base_branch: &str, branch: &str) -> Option<String> {
    if base_branch.is_empty() || branch.is_empty() {
        return None;
    }
    let url = remote_url.trim();
    let (host, path) = if let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) {
        let (authority, path) = rest.split_once('/')?;
        // 웹 주소이므로 포트는 남긴다.
        (authority.rsplit('@').next()?.to_string(), path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        // ssh 포트는 웹 주소와 상관없다.
        (host.split(':').next()?.to_string(), path)
    } else if !url.contains("://") {
        // scp 형식: [user@]host:owner/repo
        let (authority, path) = url.split_once(':')?;
        if path.starts_with('/') || authority.contains('/') {
            return None;
        }
        (authority.rsplit('@').next()?.to_string(), path)
    } else {
        return None;
    };
    let host = host.to_ascii_lowercase();
    let name = host.split(':').next()?;
    let valid_host = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    if !valid_host || !(name == "github.com" || name.contains("gitlab")) {
        return None;
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<&str> = path.split('/').collect();
    let valid_path = segments.len() >= 2
        && segments.iter().all(|s| !s.is_empty() && *s != "." && *s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
    if !valid_path {
        return None;
    }
    Some(format!("https://{host}/{path}/compare/{}...{}", url_part(base_branch), url_part(branch)))
}

/// 명령을 실행하고 `limit` 이 지나면 끝낸다. 끝나면 (성공 여부, 표준 오류), 시간이 넘으면 `None`.
fn run_limited(mut cmd: Command, limit: Duration) -> Result<Option<(bool, String)>> {
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("git 을 실행하지 못했습니다. git 이 설치돼 있는지 확인하세요")?;
    let mut stderr = child.stderr.take().context("git 의 출력을 받지 못했습니다")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        let _ = tx.send(String::from_utf8_lossy(&text).into_owned());
    });
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            // git 이 띄운 도우미가 출력을 쥐고 남아 있어도 오래 기다리지 않는다.
            let text = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
            return Ok(Some((status.success(), text)));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 문맥 없는(`-U0`) diff 에서 새로 들어온 줄만 시크릿 스캔한다. 원래 있던 줄은 보지 않는다.
fn scan_added_lines(diff: &str) -> Vec<SecretFinding> {
    let mut found = Vec::new();
    let mut path: Option<String> = None;
    let mut in_hunk = false;
    let mut line_no = 0usize;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            path = None;
            in_hunk = false;
        } else if !in_hunk && line.starts_with("+++ ") {
            // 삭제된 파일은 `/dev/null` 이다. 특수 문자가 든 경로는 따옴표로 감싸 나온다.
            let target = line[4..].trim_end_matches('\t').trim_matches('"');
            // 접두사를 고정해 부르지만, 접두사가 없는 줄을 만나도 그 파일의 줄을 건너뛰지 않는다.
            // 건너뛰면 시크릿 경고가 조용히 0건이 된다.
            path = match target.strip_prefix("b/") {
                Some(path) => Some(path.to_string()),
                None if target == "/dev/null" => None,
                None => Some(target.to_string()),
            };
        } else if line.starts_with("@@ ") {
            // @@ -a,b +c,d @@
            in_hunk = true;
            line_no = line
                .split(' ')
                .find(|part| part.starts_with('+'))
                .and_then(|part| part[1..].split(',').next())
                .and_then(|start| start.parse().ok())
                .unwrap_or(1);
        } else if in_hunk {
            if let Some(added) = line.strip_prefix('+') {
                if let (Some(path), Some((_, kind))) = (&path, crate::guardrails::scan_secrets(added).first()) {
                    found.push(SecretFinding { path: path.clone(), line: line_no, kind: kind.to_string() });
                }
                line_no += 1;
            } else if line.starts_with(' ') {
                line_no += 1;
            }
        }
    }
    found
}

/// 실행마다 따로 두는 잠금. 열쇠는 실행 기록 폴더 아래의 경로다(작업 폴더의 표기가 달라도 같은 실행이면 같은 잠금이다).
/// 전역 잠금 하나로 모든 실행을 줄 세우지 않는다: 큰 저장소의 변경 조회가 다른 실행의 조회와 커밋을 기다리게 하지 않는다.
static RUN_LOCKS: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>> =
    std::sync::Mutex::new(None);

/// `key` 의 잠금. 처음 부르면 만든다.
fn run_lock(key: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    let mut locks = RUN_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.get_or_insert_with(Default::default).entry(key.to_path_buf()).or_default().clone()
}

/// 실행을 지울 때 그 실행의 잠금을 버린다. 누가 쥐고 있어도 그쪽 일은 끝까지 간다.
fn forget_run_locks(keys: &[PathBuf]) {
    let mut locks = RUN_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(locks) = locks.as_mut() {
        for key in keys {
            locks.remove(key);
        }
    }
}

/// 원본 저장소(`dir`)에서 실행하는 git. 작업 폴더에는 쓰지 않는다(`RepoLink::git`).
fn git(dir: &Path, hooks_off: Option<&Path>) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir);
    with_options(&mut c, hooks_off);
    c
}

/// 모든 git 호출에 붙이는 설정과 환경
fn with_options(c: &mut Command, hooks_off: Option<&Path>) {
    for name in GIT_ENV_CLEARED {
        c.env_remove(name);
    }
    if let Some(dir) = hooks_off {
        c.arg("-c").arg(format!("core.hooksPath={}", dir.display()));
    }
    // core.symlinks=false: 저장소에 추적된 심볼릭 링크를 링크가 아닌 일반 파일로 꺼낸다.
    // 링크로 꺼내면 작업 폴더 밖을 가리킬 수 있다(하네스는 컨테이너 밖에서 파일을 읽고 쓴다).
    c.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotepath=false",
        "-c",
        "core.symlinks=false",
        "-c",
        "diff.external=",
        "-c",
        "core.pager=cat",
        // 서브모듈 안으로 들어가지 않는다. 하위 git 은 그 저장소의 설정(필터, fsmonitor, diff 드라이버)을 읽는다.
        // 소유자 설정(전역 설정 포함)이 켜 두었어도 명령줄 값이 이긴다. 서브모듈 변경은 커밋 번호 한 줄로만
        // 보인다(diff.submodule=short): log·diff 꼴은 서브모듈 저장소를 열거나 그 안에서 git diff 를 띄운다.
        "-c",
        "diff.ignoreSubmodules=all",
        "-c",
        "diff.submodule=short",
        "-c",
        "submodule.recurse=false",
        "-c",
        "status.submoduleSummary=false",
        "-c",
        "fetch.recurseSubmodules=false",
        "-c",
        "push.recurseSubmodules=no",
    ]);
    c.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

/// 원본 저장소의 공용 git 폴더(`.git`). worktree 관리 폴더는 그 아래 `worktrees/` 에 있다.
fn common_dir(source: &Path) -> Result<PathBuf> {
    let mut cmd = git(source, None);
    cmd.args(["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let dir = line(cmd).map_err(|_| anyhow!("원본 저장소를 찾을 수 없습니다: {}", source.display()))?;
    Ok(PathBuf::from(dir))
}

/// worktree 관리 폴더가 가리키는 작업 폴더가 `workspace` 인지. 관리 폴더의 `gitdir` 파일만 읽고,
/// 작업 폴더의 `.git` 은 읽지 않는다(에이전트가 바꿀 수 있다).
fn admin_points_to(admin: &Path, workspace: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(admin.join("gitdir")) else { return false };
    let target = PathBuf::from(text.trim());
    if target.file_name().is_none_or(|name| name != ".git") {
        return false;
    }
    match (target.parent().map(std::fs::canonicalize), std::fs::canonicalize(workspace)) {
        (Some(Ok(found)), Ok(expected)) => found == expected,
        _ => false,
    }
}

/// `source` 저장소에서 `workspace` 를 작업 폴더로 쓰는 worktree 의 관리 폴더를 찾는다.
/// `recorded` 가 있으면 그 폴더가 맞는지만 본다. 원본 저장소의 `worktrees/` 아래가 아니거나
/// 다른 작업 폴더를 가리키면 거절한다. 작업 폴더에서 저장소를 찾는 쪽으로 넘어가지 않는다.
fn find_admin(source: &Path, workspace: &Path, recorded: Option<&Path>) -> Result<PathBuf> {
    let not_found = || {
        anyhow!(
            "이 실행의 작업 폴더를 원본 저장소({})의 worktree 로 찾을 수 없습니다. 원본 저장소가 옮겨졌거나 worktree 가 정리됐을 수 있습니다. 안전을 위해 git 을 실행하지 않습니다",
            source.display()
        )
    };
    let worktrees = common_dir(source)?.join("worktrees");
    let worktrees = std::fs::canonicalize(&worktrees).map_err(|_| not_found())?;
    let candidates: Vec<PathBuf> = match recorded {
        Some(path) => vec![path.to_path_buf()],
        None => std::fs::read_dir(&worktrees).map_err(|_| not_found())?.flatten().map(|e| e.path()).collect(),
    };
    for candidate in candidates {
        let Ok(admin) = std::fs::canonicalize(&candidate) else { continue };
        if admin.parent() == Some(worktrees.as_path()) && admin.join("commondir").is_file() && admin_points_to(&admin, workspace) {
            return Ok(without_verbatim(admin));
        }
    }
    Err(not_found())
}

/// `canonicalize` 가 붙이는 Windows 의 `\\?\` 접두사를 뗀다(드라이브 경로일 때만). git 은 그 꼴을 읽지 못한다.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') && !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// `git` 에 넘길 `<이름>=<경로>` 인자
fn path_arg(name: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(name);
    arg.push(path);
    arg
}

/// 명령을 실행하고 표준 출력을 바이트 그대로 돌려준다. 실패하면 git 이 낸 메시지를 오류로 돌려준다.
fn output_bytes(mut cmd: Command) -> Result<Vec<u8>> {
    let out = cmd.output().context("git 을 실행하지 못했습니다. git 이 설치돼 있는지 확인하세요")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim());
    }
    Ok(out.stdout)
}

/// 명령을 실행하고 표준 출력을 글로 돌려준다. 경로 목록에는 쓰지 않는다(`paths`): UTF-8 이 아닌 바이트를
/// 바꿔 넣으므로, 바뀐 경로로 확인·제외하면 git 이 본 경로와 어긋난다. 화면에 싣는 diff 와 한 줄 답에만 쓴다.
fn output(cmd: Command) -> Result<String> {
    Ok(String::from_utf8_lossy(&output_bytes(cmd)?).into_owned())
}

/// `-z` 로 받은 git 의 경로 출력(NUL 로 나뉜 조각). 조각 하나라도 UTF-8 이 아니면 거절한다.
/// 바꿔 쓴 이름으로 `.git` 을 확인하거나 스테이징에서 빼면 실제 경로와 어긋나, 작업 폴더 안의 저장소가
/// gitlink 로 스테이징되고 그다음 git 이 그 저장소의 설정으로 하위 git 을 띄운다.
fn split_paths(raw: &[u8]) -> Result<Vec<String>> {
    raw.split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| std::str::from_utf8(part).map(str::to_string).map_err(|_| not_utf8(part)))
        .collect()
}

fn not_utf8(path: &[u8]) -> anyhow::Error {
    anyhow!(
        "작업 폴더에 이름이 UTF-8 이 아닌 경로({})가 있어 안전을 위해 git 을 진행하지 않습니다. 그 이름을 바꾸거나 지운 뒤 다시 시도하세요",
        path.escape_ascii()
    )
}

/// 명령에 `input` 을 표준 입력으로 주고 표준 출력을 바이트 그대로 돌려준다. 늘어날 수 있는 경로 목록은 이것으로
/// 넘긴다(Windows 의 명령줄 길이 한도, os error 206).
fn output_with_input(mut cmd: Command, input: Vec<u8>) -> Result<Vec<u8>> {
    use std::io::Write as _;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("git 을 실행하지 못했습니다. git 이 설치돼 있는지 확인하세요")?;
    let mut stdin = child.stdin.take().context("git 에 입력을 넘기지 못했습니다")?;
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output()?;
    let written = writer.join().map_err(|_| anyhow!("git 에 입력을 넘기지 못했습니다"))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    written.context("git 에 입력을 넘기지 못했습니다")?;
    Ok(out.stdout)
}

/// NUL 로 끝나는 조각들
fn nul_list<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        out.extend_from_slice(item.as_bytes());
        out.push(0);
    }
    out
}

/// git 경로 출력을 받는 명령
fn paths(cmd: Command) -> Result<Vec<String>> {
    split_paths(&output_bytes(cmd)?)
}

/// 인덱스 항목 하나(`ls-files --stage`)
struct IndexEntry {
    mode: String,
    oid: String,
    path: String,
}

const GITLINK_MODE: &str = "160000";

/// `<mode> <oid> <stage>\t<path>` 조각들
fn parse_index(entries: Vec<String>) -> Vec<IndexEntry> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let mut meta = meta.split(' ');
            let (mode, oid) = (meta.next()?.to_string(), meta.next()?.to_string());
            Some(IndexEntry { mode, oid, path: path.to_string() })
        })
        .collect()
}

/// `diff-tree -z --raw` 조각들에서 바뀐 뒤가 gitlink 인 경로(새로 들어오거나 바뀐 gitlink). 지워진 gitlink 는 뺀다.
fn gitlinks_added(raw: Vec<String>) -> Vec<String> {
    let mut found = Vec::new();
    let mut parts = raw.into_iter();
    while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
        // :<old mode> <new mode> <old oid> <new oid> <status>
        if meta.trim_start_matches(':').split(' ').nth(1) == Some(GITLINK_MODE) {
            found.push(path);
        }
    }
    found
}

fn line(cmd: Command) -> Result<String> {
    Ok(output(cmd)?.trim().to_string())
}

/// 종료 코드로 답하는 명령(예/아니오)
fn succeeds(mut cmd: Command) -> bool {
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// 연결하기 전에 확인한 저장소 상태. 아무것도 바꾸지 않는다.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    /// 저장소의 최상위 폴더
    pub source: String,
    /// 지금 가져오면 기준이 될 커밋
    pub base: String,
    pub base_branch: Option<String>,
    /// 커밋되지 않은 변경 수. 가져와도 작업 폴더에는 들어가지 않는다.
    pub dirty: usize,
}

/// `source` 가 연결할 수 있는 저장소인지 확인하고 현재 상태를 돌려준다.
pub fn inspect(source: &Path) -> Result<RepoInfo> {
    crate::folders::reject_unc(source)?;
    if !source.is_dir() {
        bail!("저장소 폴더를 찾을 수 없습니다: {}", source.display());
    }
    let mut cmd = git(source, None);
    cmd.args(["rev-parse", "--show-toplevel"]);
    let top = line(cmd).map_err(|_| anyhow!("git 저장소가 아닙니다: {}", source.display()))?;
    let top_dir = PathBuf::from(&top);
    // 하위 폴더를 주면 바깥 저장소 전체가 조용히 연결된다. 무엇을 가져오는지 분명하도록 최상위 폴더만 받는다.
    let same = match (std::fs::canonicalize(source), std::fs::canonicalize(&top_dir)) {
        (Ok(given), Ok(found)) => given == found,
        _ => false,
    };
    if !same {
        bail!("저장소의 최상위 폴더를 지정하세요. '{}' 은(는) 저장소 '{top}' 의 하위 폴더입니다", source.display());
    }

    let mut cmd = git(&top_dir, None);
    cmd.args(["rev-parse", "--verify", "HEAD"]);
    let base = line(cmd).map_err(|_| anyhow!("저장소에 커밋이 하나도 없습니다. 먼저 커밋을 만드세요"))?;

    let mut cmd = git(&top_dir, None);
    cmd.args(["symbolic-ref", "--short", "-q", "HEAD"]);
    let base_branch = line(cmd).ok().filter(|b| !b.is_empty());

    let mut cmd = git(&top_dir, None);
    cmd.args(["config", "--local", "--name-only", "--get-regexp", r"^filter\..*\.(smudge|clean|process)$"]);
    if let Ok(filters) = output(cmd) {
        if let Some(first) = filters.lines().find(|l| !l.trim().is_empty()) {
            bail!("저장소에 사용자 정의 git 필터('{first}')가 설정되어 있어 안전을 위해 연결할 수 없습니다");
        }
    }

    let mut cmd = git(&top_dir, None);
    cmd.args(["status", "--porcelain"]);
    let dirty = output(cmd)?.lines().filter(|l| !l.trim().is_empty()).count();
    Ok(RepoInfo { source: top, base, base_branch, dirty })
}

/// `source` 저장소의 현재 커밋을 `run_dir/workspace` 에 worktree 로 꺼낸다.
pub fn attach(source: &Path, run_dir: &Path, run_id: &str) -> Result<RepoLink> {
    let RepoInfo { source: top, base, base_branch, dirty } = inspect(source)?;
    let top_dir = PathBuf::from(&top);

    let hooks_off = run_dir.join("git-hooks-off");
    std::fs::create_dir_all(&hooks_off)?;
    let workspace = run_dir.join("workspace");
    let mut cmd = git(&top_dir, Some(&hooks_off));
    cmd.args(["worktree", "add", "--detach"]).arg(&workspace).arg(&base);
    output(cmd).context("저장소를 작업 폴더로 꺼내지 못했습니다")?;

    // 방금 만든 worktree 의 관리 폴더를 고정한다. 이 뒤로 작업 폴더를 다루는 git 은 이 폴더로만 부른다.
    let admin = find_admin(&top_dir, &workspace, None)?;
    crate::fsutil::write_atomic(&run_dir.join(ADMIN_FILE), admin.to_string_lossy().as_bytes())
        .context("worktree 관리 폴더를 실행 기록에 남기지 못했습니다")?;
    Ok(RepoLink { source: top, base, base_branch, branch: format!("nexus/{run_id}"), dirty, hooks_off, admin: Ok(admin) })
}

/// 하네스가 이 실행에서 만든 커밋: 실행 기록에 남은 `repo.committed` 의 커밋 번호. 결과 브랜치를 올릴 때
/// (`RepoLink::push_result`) 이 밖의 커밋이 함께 올라가지 않게 하는 근거다. 되돌리기와 상관없이 기록 전체를 본다
/// (체크포인트 되돌리기는 커밋을 건드리지 않는다).
pub fn harness_commits(events: &[crate::model::RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match &event.body {
            crate::model::EventBody::RepoCommitted { commit, .. } => Some(commit.clone()),
            _ => None,
        })
        .collect()
}

/// 저장소를 연결한 실행의 하네스 설정에 반드시 있어야 하는 규칙을 더한다.
/// `.git` 은 읽기·쓰기 모두 막고, 커밋·브랜치를 바꾸는 git 명령을 차단 목록에 넣는다.
pub fn harden(config: &mut HarnessConfig) {
    let guard = &mut config.guardrails;
    if !guard.blocked_paths.iter().any(|p| p.eq_ignore_ascii_case(".git")) {
        guard.blocked_paths.push(".git".into());
    }
    for command in AGENT_BLOCKED_GIT {
        if !guard.blocked_commands.iter().any(|c| c.eq_ignore_ascii_case(command)) {
            guard.blocked_commands.push(command.into());
        }
    }
}

impl RepoLink {
    /// 기록(`repo.attached` 이벤트)에 남은 정보로 지난 실행의 저장소 연결을 다시 만든다.
    /// 새로 꺼내지 않는다. 그 실행의 작업 폴더(worktree)가 남아 있어야 쓸 수 있다.
    /// worktree 관리 폴더는 실행 기록 폴더에 남긴 것(`ADMIN_FILE`)을 쓰고, 그 기록이 없는 예전 실행이면
    /// 원본 저장소의 `worktrees/*/gitdir` 에서 이 작업 폴더를 가리키는 것을 찾는다. 찾지 못하면 작업 폴더를
    /// 다루는 동작은 모두 거절한다.
    pub fn restore(source: String, base: String, base_branch: Option<String>, branch: String, dirty: usize, run_dir: &Path) -> Self {
        let hooks_off = run_dir.join("git-hooks-off");
        let _ = std::fs::create_dir_all(&hooks_off);
        let recorded = std::fs::read_to_string(run_dir.join(ADMIN_FILE)).ok().map(|text| PathBuf::from(text.trim()));
        let admin = find_admin(Path::new(&source), &run_dir.join("workspace"), recorded.as_deref()).map_err(|e| e.to_string());
        Self { source, base, base_branch, branch, dirty, hooks_off, admin }
    }

    /// 이 실행의 작업 폴더를 다루는 git(스테이징, 커밋, 변경 조회, 되돌리기)을 한 번에 하나씩만 돌게 하는 잠금.
    /// 작업 폴더마다 인덱스가 따로 있어(`index.lock`) 다른 실행과는 부딪히지 않는다. 함께 쓰는 객체 저장소와 참조는
    /// git 이 스스로 잠그고, 실행마다 옮기는 참조(결과 브랜치, 작업 폴더의 HEAD)가 다르다.
    fn worktree_lock(&self) -> std::sync::Arc<std::sync::Mutex<()>> {
        run_lock(&self.hooks_off)
    }

    /// 이 실행의 결과 브랜치 올리기를 한 번에 하나씩만 돌게 하는 잠금. 겹친 요청이 원격 추적 브랜치를 엇갈려 적지 않게 한다.
    /// 올리기는 오래 걸릴 수 있어(시간 제한까지) 작업 폴더 잠금과 따로 둔다: 올리는 동안에도 변경 조회는 된다.
    fn push_lock(&self) -> std::sync::Arc<std::sync::Mutex<()>> {
        run_lock(&self.hooks_off.join("push"))
    }

    /// 고정한 worktree 관리 폴더. 지금도 이 작업 폴더를 가리키는지 매번 확인한다.
    fn admin(&self, workspace: &Path) -> Result<&Path> {
        let admin = self.admin.as_ref().map_err(|e| anyhow!("{e}"))?;
        if !admin_points_to(admin, workspace) {
            bail!("worktree 관리 폴더({})가 더는 이 실행의 작업 폴더를 가리키지 않습니다. 안전을 위해 git 을 실행하지 않습니다", admin.display());
        }
        Ok(admin)
    }

    /// 작업 폴더 맨 위의 `.git` 이 연결할 때 git 이 만든 그대로인지: 링크가 아닌 파일이고, `gitdir:` 가 고정한
    /// worktree 관리 폴더를 가리킨다. 편집기로 열기 전에 에이전트가 만든 저장소가 없는지 볼 때 쓴다(git 은 부르지 않는다).
    /// 에이전트는 그 뒤에도 바꿀 수 있으므로 지금 이 순간의 확인일 뿐이다.
    pub fn pinned_dot_git(&self, workspace: &Path) -> bool {
        let Ok(admin) = self.admin(workspace) else { return false };
        let dot_git = workspace.join(".git");
        if !std::fs::symlink_metadata(&dot_git).is_ok_and(|m| m.is_file()) {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&dot_git) else { return false };
        let Some(target) = text.trim().strip_prefix("gitdir:").map(str::trim) else { return false };
        let target = workspace.join(target);
        match (std::fs::canonicalize(target), std::fs::canonicalize(admin)) {
            (Ok(found), Ok(expected)) => found == expected,
            _ => false,
        }
    }

    /// 작업 폴더를 다루는 git. 저장소를 작업 폴더에서 찾지 않고 고정한 관리 폴더와 작업 폴더를 직접 준다.
    fn git(&self, workspace: &Path) -> Result<Command> {
        let admin = self.admin(workspace)?;
        let mut c = Command::new("git");
        // `-C` 는 경로 인자(`.`)의 기준일 뿐이다. `--git-dir` 이 있으면 git 은 저장소를 찾지 않는다.
        c.arg("-C").arg(workspace).arg(path_arg("--git-dir=", admin)).arg(path_arg("--work-tree=", workspace));
        with_options(&mut c, Some(&self.hooks_off));
        Ok(c)
    }

    /// 인덱스의 항목. 경로가 UTF-8 이 아니면 거절한다.
    fn index_entries(&self, workspace: &Path) -> Result<Vec<IndexEntry>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["ls-files", "-z", "--stage"]);
        Ok(parse_index(paths(cmd)?))
    }

    /// 인덱스의 항목. 인덱스에 이름이 UTF-8 이 아닌 경로가 있으면(새 폴더의 파일을 `add -A` 가 넣었다) 인덱스를
    /// HEAD 로 다시 만든 뒤 읽는다(작업 폴더는 건드리지 않는다). 그래서 거절은 지금 작업 폴더와 HEAD 에 그런 이름이
    /// 있을 때만 일어나고, 그 파일을 지우거나 이름을 바꾸면 다음 호출은 된다. 인덱스를 고치므로 잠금 안에서 부른다.
    fn readable_index(&self, workspace: &Path) -> Result<Vec<IndexEntry>> {
        if let Ok(entries) = self.index_entries(workspace) {
            return Ok(entries);
        }
        let mut cmd = self.git(workspace)?;
        cmd.args(["read-tree", "HEAD"]);
        output(cmd)?;
        self.index_entries(workspace)
    }

    /// 작업 폴더의 HEAD 커밋에 기록된 gitlink(원본 저장소의 서브모듈): 경로 → 커밋
    fn head_gitlinks(&self, workspace: &Path) -> Result<std::collections::HashMap<String, String>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["ls-tree", "-r", "-z", "--full-tree", "HEAD"]);
        Ok(paths(cmd)?
            .into_iter()
            .filter_map(|entry| {
                // <mode> <type> <oid>\t<path>
                let (meta, path) = entry.split_once('\t')?;
                let mut meta = meta.split(' ');
                (meta.next()? == GITLINK_MODE).then_some(())?;
                Some((path.to_string(), meta.nth(1)?.to_string()))
            })
            .collect())
    }

    /// 인덱스의 gitlink 가 HEAD 에 기록된 것과 같게 한다. HEAD 에 같은 자리의 gitlink 가 있으면 그 커밋으로 돌리고,
    /// 없으면 인덱스에서 뺀다(그 자리에 HEAD 의 파일이 있었으면 지워진 것으로 보인다). 예전 하네스가 남긴 gitlink 와,
    /// 확인한 뒤 `add` 하기 전에 생긴 저장소가 들어간 경우를 치운다. 인덱스만 고치고 작업 폴더는 읽지 않는다.
    /// 고친 것이 있으면 참.
    fn drop_foreign_gitlinks(&self, workspace: &Path, index: &[IndexEntry], head: &std::collections::HashMap<String, String>) -> Result<bool> {
        let mut remove = Vec::new();
        let mut restore = Vec::new();
        for entry in index.iter().filter(|e| e.mode == GITLINK_MODE) {
            match head.get(&entry.path) {
                Some(oid) if *oid == entry.oid => {}
                Some(oid) => restore.push(format!("{GITLINK_MODE} {oid}\t{}", entry.path)),
                None => remove.push(entry.path.as_str()),
            }
        }
        self.force_remove(workspace, &remove)?;
        if !restore.is_empty() {
            let mut cmd = self.git(workspace)?;
            cmd.args(["update-index", "-z", "--index-info"]);
            output_with_input(cmd, nul_list(restore.iter().map(String::as_str)))?;
        }
        Ok(!remove.is_empty() || !restore.is_empty())
    }

    /// 인덱스에서 경로를 뺀다(작업 폴더는 건드리지도 읽지도 않는다). 경로는 패턴이 아니라 글자 그대로이고, 표준 입력으로 넘긴다.
    fn force_remove(&self, workspace: &Path, paths: &[&str]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut cmd = self.git(workspace)?;
        cmd.args(["update-index", "-z", "--force-remove", "--stdin"]);
        output_with_input(cmd, nul_list(paths.iter().copied()))?;
        Ok(())
    }

    /// 추적하지 않는 폴더 가운데 빌드 캐시로 표시된 폴더(`CACHEDIR.TAG`)와 저장소(`.git` 이 있는 폴더)의 경로.
    /// 끝에 `/` 가 붙는다. `.gitignore` 에 없어도 캐시는 작업 결과가 아니므로 파일 목록, 변경, 커밋에서 뺀다.
    /// 작업 폴더 안의 저장소도 스테이징하지 않는다(gitlink 로 들어가면 git 이 그 저장소의 설정으로 하위 git 을 띄운다).
    /// 추적 중인 파일이 든 폴더는 대상이 아니다(git 이 통째로 추적하지 않는 폴더만 본다. 추적 중인 자리는 `replaced_by_repos`).
    fn cache_dirs(&self, workspace: &Path) -> Result<Vec<String>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["ls-files", "-z", "--others", "--exclude-standard", "--directory"]);
        let mut found = Vec::new();
        for entry in paths(cmd)?.iter().filter(|p| p.ends_with('/')) {
            find_cache_dirs(workspace, entry, &mut found)?;
        }
        Ok(found)
    }

    /// 작업 폴더의 파일 목록. `.gitignore` 로 무시되는 파일(의존성, 빌드 산출물)과 빌드 캐시 폴더, 링크는 빠진다.
    pub fn files(&self, workspace: &Path) -> Result<Vec<String>> {
        let caches = self.cache_dirs(workspace)?;
        let listed = || {
            let mut cmd = self.git(workspace)?;
            cmd.args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]);
            paths(cmd)
        };
        let listed = match listed() {
            Ok(listed) => listed,
            Err(_) => {
                // 인덱스에 남은 UTF-8 이 아닌 이름 때문이면 인덱스를 HEAD 로 다시 만들고 한 번 더 본다.
                let lock = self.worktree_lock();
                let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
                self.readable_index(workspace)?;
                listed()?
            }
        };
        let mut files: Vec<String> = listed
            .into_iter()
            .filter(|p| {
                !caches.iter().any(|c| p.starts_with(c.as_str()))
                    && crate::guardrails::resolve_within(workspace, p)
                        .is_ok_and(|full| std::fs::symlink_metadata(full).is_ok_and(|m| m.is_file()))
            })
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    /// 작업 폴더의 변경을 모두 스테이징하고 그 내용의 식별자(tree)를 돌려준다. 빌드 캐시 폴더는 넣지 않는다.
    fn stage(&self, workspace: &Path) -> Result<String> {
        Ok(self.stage_listing_excluded(workspace)?.0)
    }

    /// `stage` 와 같고, 스테이징에서 뺀 자리(빌드 캐시·작업 폴더 안 저장소 폴더, 저장소로 바뀐 파일 자리)도 돌려준다.
    ///
    /// 지키는 것은 "gitlink 는 새로 들어가거나 바뀌지 않고, 보이는 것이 커밋되는 것이다" 이다:
    /// - 추적하지 않는 폴더 안의 저장소는 `cache_dirs` 가 찾아 뺀다.
    /// - 추적하던 파일(또는 링크) 자리가 저장소 폴더가 됐으면 그 자리를 빼고 인덱스에서 지운다. 지워진 것으로 보이고
    ///   커밋된다. 링크는 저장소로 보지 않는다.
    /// - 아래에 인덱스 항목이 있는 폴더(추적하던 폴더를 저장소로 바꾸거나 그 안에서 `git init` 한 경우)는 git 이
    ///   보통 폴더로 본다. 그 파일은 보통 파일로 보이고 커밋된다. `.git` 은 git 이 어디서도 스테이징하지 않는다.
    /// - 인덱스의 gitlink 는 HEAD 에 기록된 것(원본 저장소의 서브모듈)만 남기고(`drop_foreign_gitlinks`), `add`
    ///   에서 뺀다. `add` 앞뒤로 한 번씩 해, 확인한 뒤 `add` 전에 생긴 저장소가 들어갔어도 남지 않게 한다.
    ///
    /// 늘어날 수 있는 경로 목록(뺄 자리, 지울 항목)은 명령줄이 아니라 표준 입력으로 넘긴다.
    fn stage_listing_excluded(&self, workspace: &Path) -> Result<(String, Vec<String>)> {
        let head = self.head_gitlinks(workspace)?;
        let mut index = self.readable_index(workspace)?;
        if self.drop_foreign_gitlinks(workspace, &index, &head)? {
            index = self.index_entries(workspace)?;
        }
        let caches = self.cache_dirs(workspace)?;
        let replaced = replaced_files(workspace, &index);
        let caches: Vec<&str> = caches.iter().map(|dir| dir.trim_end_matches('/')).collect();
        let excluded: Vec<&str> = caches.iter().copied().chain(replaced.iter().copied()).collect();
        let gitlinks = index.iter().filter(|e| e.mode == GITLINK_MODE).map(|e| e.path.as_str());
        let mut pathspecs = vec![".".to_string()];
        for path in excluded.iter().copied().chain(gitlinks) {
            // 위 폴더가 링크나 파일이면 Linux 의 git 이 `:(exclude,literal)` 에서 pathspec 오류로 멈춘다.
            // git 은 링크·파일 너머로 내려가지 않으므로 뺄 목록에 넣지 않아도 된다.
            if non_dir_ancestor(workspace, path)?.is_some() {
                continue;
            }
            pathspecs.push(format!(":(exclude,literal){path}"));
        }
        let mut cmd = self.git(workspace)?;
        cmd.args(["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"]);
        output_with_input(cmd, nul_list(pathspecs.iter().map(String::as_str)))?;
        if !caches.is_empty() {
            // 표시가 붙기 전에 들어간 것이 있으면 뺀다. 캐시 폴더는 통째로 추적되지 않는 폴더라 추적 중인 파일은 없다.
            let literal: Vec<String> = caches.iter().map(|dir| format!(":(literal){dir}/")).collect();
            let mut cmd = self.git(workspace)?;
            cmd.args(["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"]);
            output_with_input(cmd, nul_list(literal.iter().map(String::as_str)))?;
        }
        self.force_remove(workspace, &replaced)?;
        let after = self.index_entries(workspace)?;
        self.drop_foreign_gitlinks(workspace, &after, &head)?;
        let mut cmd = self.git(workspace)?;
        cmd.arg("write-tree");
        let tree = line(cmd)?;
        Ok((tree, excluded.into_iter().map(String::from).collect()))
    }

    /// `from` 에서 `to` 로 가며 새로 들어오거나 바뀐 gitlink 의 경로. 트리만 비교하고 작업 폴더는 보지 않는다.
    fn gitlink_changes(&self, workspace: &Path, from: &str, to: &str) -> Result<Vec<String>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff-tree", "-r", "-z", "--raw", "--no-renames", "--ignore-submodules=none", "--submodule=short", from, to]);
        Ok(gitlinks_added(paths(cmd)?))
    }

    /// 커밋의 마지막 방어선: `parent` 에서 `tree` 로 가며 gitlink 를 새로 넣거나 바꾸면 거절한다.
    /// 원본 저장소의 서브모듈이 그대로면(부모 커밋과 같으면) 걸리지 않는다. 지운 gitlink 도 걸리지 않는다.
    fn refuse_new_gitlinks(&self, workspace: &Path, parent: &str, tree: &str) -> Result<()> {
        let gitlinks = self.gitlink_changes(workspace, parent, tree)?;
        if let Some(first) = gitlinks.first() {
            bail!(
                "커밋할 내용에 작업 폴더 안의 다른 git 저장소(gitlink) '{first}' 이(가) 들어 있어 커밋하지 않습니다(모두 {}곳). \
그 폴더를 지우거나 작업 폴더 밖으로 옮긴 뒤 변경 내용을 다시 확인하세요",
                gitlinks.len()
            );
        }
        Ok(())
    }

    fn head(&self, workspace: &Path) -> Result<String> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["rev-parse", "HEAD"]);
        line(cmd)
    }

    /// 스테이징된 내용과 `against` 커밋의 차이(파일 단위)
    fn changed_since(&self, workspace: &Path, against: &str) -> Result<Vec<ChangedFile>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--cached", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--name-status", "-z", against]);
        let mut parts = paths(cmd)?.into_iter();
        let mut files = Vec::new();
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            files.push(ChangedFile { path, status: status.chars().take(1).collect() });
        }
        Ok(files)
    }

    /// 체크포인트용: (작업 폴더 내용의 해시 앞 12자리, 가져온 뒤 바뀐 파일 수)
    pub fn checkpoint(&self, workspace: &Path) -> Result<(String, usize)> {
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let tree = self.stage(workspace)?;
        let changed = self.changed_since(workspace, &self.base)?.len();
        Ok((tree.chars().take(12).collect(), changed))
    }

    /// 가져온 뒤 바뀐 파일 중 지금 있는 것(삭제된 것 제외)
    pub fn changed_paths(&self, workspace: &Path) -> Result<Vec<String>> {
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stage(workspace)?;
        Ok(self
            .changed_since(workspace, &self.base)?
            .into_iter()
            .filter(|f| f.status != "D")
            .map(|f| f.path)
            .collect())
    }

    /// 두 트리(또는 커밋) 사이의 파일 변경
    fn changed_between(&self, workspace: &Path, from: &str, to: &str) -> Result<usize> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--name-only", "-z", from, to]);
        Ok(paths(cmd)?.len())
    }

    /// `from` 에서 `to` 로 새로 들어온 줄의 시크릿 경고
    fn secrets_between(&self, workspace: &Path, from: &str, to: &str) -> Result<Vec<SecretFinding>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "-U0", from, to]);
        Ok(scan_added_lines(&output(cmd)?))
    }

    /// 스테이징된 변경(커밋할 내용)에서 새로 들어온 줄의 시크릿 경고.
    /// 에이전트의 쓰기는 가드레일이 스캔하지만, 실행한 명령이 만들어 낸 파일은 여기서 처음 걸러진다.
    fn staged_secrets(&self, workspace: &Path) -> Result<Vec<SecretFinding>> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--cached", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "-U0", "HEAD"]);
        Ok(scan_added_lines(&output(cmd)?))
    }

    /// 이 실행의 작업 폴더(worktree)를 원본 저장소에서 떼어 낸다. 실행을 지울 때만 부른다.
    /// 작업 폴더의 커밋하지 않은 변경은 함께 사라진다. 결과 브랜치와 그 커밋은 원본 저장소에 그대로 남긴다.
    /// 원본 저장소가 없어졌거나 이 작업 폴더를 더는 worktree 로 알지 못하면 아무것도 하지 않는다
    /// (남은 폴더는 부르는 쪽이 지운다).
    ///
    /// `git worktree remove` 는 작업 폴더의 `.git` 을 따라가 그 안에서 `git status` 를 띄우므로 쓰지 않는다.
    /// 고정한 관리 폴더가 이 작업 폴더를 가리키는 것을 확인한 뒤, git 이 하는 그대로 작업 폴더와 관리 폴더를 지운다.
    pub fn detach(&self, workspace: &Path) -> Result<()> {
        if !workspace.exists() {
            return Ok(());
        }
        let Ok(admin) = self.admin(workspace) else { return Ok(()) };
        if admin.join("locked").exists() {
            bail!("작업 폴더(worktree)가 원본 저장소에서 잠겨 있어 떼어 내지 않았습니다(git worktree unlock 으로 풀 수 있습니다)");
        }
        std::fs::remove_dir_all(workspace).context("작업 폴더를 지우지 못했습니다")?;
        std::fs::remove_dir_all(admin).context("작업 폴더(worktree)를 원본 저장소에서 떼어 내지 못했습니다")?;
        forget_run_locks(&[self.hooks_off.clone(), self.hooks_off.join("push")]);
        Ok(())
    }

    /// 작업 폴더를 앞서 남긴 체크포인트의 트리(`stage` 가 만든 객체)로 되돌린다. 커밋과 브랜치는 그대로 둔다.
    /// `.gitignore` 로 무시되는 파일과 빌드 캐시는 건드리지 않는다.
    pub fn restore_tree(&self, workspace: &Path, tree: &str) -> Result<()> {
        if tree.len() < 12 || !tree.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("체크포인트 식별자가 아닙니다");
        }
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut cmd = self.git(workspace)?;
        cmd.args(["rev-parse", "--verify", "-q", &format!("{tree}^{{tree}}")]);
        let full = line(cmd).map_err(|_| anyhow!("이 체크포인트의 내용이 저장소에 더는 없습니다(git 이 오래된 객체를 정리했습니다)"))?;
        // 서브모듈(gitlink)의 위 폴더가 링크나 파일이면 스테이징 단계에서 git 이 pathspec 오류로 먼저 멈출 수 있다.
        // 작업 폴더와 인덱스를 건드리기 전에 먼저 거절한다.
        for (path, _) in self.head_gitlinks(workspace)? {
            if let Some(place) = non_dir_ancestor(workspace, &path)? {
                bail!(
                    "이 체크포인트로 되돌리면 '{path}' 때문에 지금 작업 폴더의 '{place}' 을(를) 지우거나 덮어쓰거나, 그것이 링크면 링크 너머를 바꾸게 됩니다. \
그것은 '되돌리기 전' 체크포인트로 되살릴 수 없어(작업 폴더 안의 다른 git 저장소, 빌드 캐시, .gitignore 로 무시되는 파일, 서브모듈 자리의 파일, 링크 등) \
되돌리지 않았습니다. 작업 폴더는 그대로입니다. 그것을 작업 폴더 밖으로 옮기거나 지운 뒤 다시 되돌리세요"
                );
            }
        }
        // 지금 있는 파일을 모두 인덱스에 올려야, 체크포인트 뒤에 생긴 파일까지 지워진다. 이 트리가 "되돌리기 전" 체크포인트다.
        let (safety, excluded) = self.stage_listing_excluded(workspace)?;
        // git 은 체크포인트의 파일을 쓰려고 그 자리에 있는 것(무시되는 파일, 작업 폴더 안의 다른 저장소, 빌드 캐시까지)을
        // 지우거나 덮어쓴다. 그 가운데 "되돌리기 전" 체크포인트에 담기지 않은 것이 하나라도 있으면 되살릴 수 없으므로,
        // 작업 폴더를 바꾸기 전에 거절한다.
        if let Some((place, path)) = self.restore_hazard(workspace, &safety, &full, &excluded)? {
            bail!(
                "이 체크포인트로 되돌리면 '{path}' 때문에 지금 작업 폴더의 '{place}' 을(를) 지우거나 덮어쓰거나, 그것이 링크면 링크 너머를 바꾸게 됩니다. \
그것은 '되돌리기 전' 체크포인트로 되살릴 수 없어(작업 폴더 안의 다른 git 저장소, 빌드 캐시, .gitignore 로 무시되는 파일, 서브모듈 자리의 파일, 링크 등) \
되돌리지 않았습니다. 작업 폴더는 그대로입니다. 그것을 작업 폴더 밖으로 옮기거나 지운 뒤 다시 되돌리세요"
            );
        }
        let mut cmd = self.git(workspace)?;
        cmd.args(["read-tree", "--reset", "-u", &full]);
        output(cmd).context("작업 폴더를 되돌리지 못했습니다")?;
        Ok(())
    }

    /// 되돌리기(`read-tree --reset -u`)가 `target` 을 쓰려고 지우거나 덮어쓸 것 가운데 `safety`(지금 스테이징한 트리,
    /// "되돌리기 전" 체크포인트)에 담기지 않은 첫 자리: (자리, `target` 의 경로).
    ///
    /// `safety` 와 같지 않은 `target` 의 경로마다 본다(같은 경로는 git 이 건드리지 않는다):
    /// - 스테이징에서 뺀 자리(`excluded`: 작업 폴더 안의 저장소, 빌드 캐시)와 같거나 그 아래면 쓰지 않는다.
    /// - 위 폴더 자리에 파일이나 링크가 있으면(git 이 지우고 폴더를 만든다) 그것이 `safety` 에 있어야 한다.
    /// - 그 자리에 폴더가 있으면(git 이 폴더를 통째로 지운다) 그 아래의 파일·링크가 모두 `safety` 에 있어야 하고,
    ///   `.git` 이 있으면 안 된다(빈 폴더는 세지 않는다). 그 자리에 파일이나 링크가 있으면 그것이 `safety` 에 있어야 한다.
    ///
    /// `target` 에서 빠지는 경로는 git 이 `safety` 의 파일을 지우고 빈 폴더만 치운다(무시되는 파일이나 저장소가 남은
    /// 폴더는 남는다). 그래서 위 폴더 자리가 링크인지만 본다(링크 너머의 파일을 지우지 않게 한다).
    /// `safety` 의 gitlink 자리(와 그 위 폴더 자리)에 폴더가 아닌 것이 있어도 거절한다(차이에 나오지 않아도 git 이
    /// 그 자리를 지우고 빈 폴더를 만든다). 링크는 따라가지 않는다. Windows 에서는 대소문자를 가리지 않는다.
    fn restore_hazard(&self, workspace: &Path, safety: &str, target: &str, excluded: &[String]) -> Result<Option<(String, String)>> {
        let fold = |text: &str| if cfg!(windows) { text.to_lowercase() } else { text.to_string() };
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff-tree", "-r", "-z", "--raw", "--no-renames", "--ignore-submodules=none", "--submodule=short", safety, target]);
        let mut written = Vec::new();
        let mut removed = Vec::new();
        let mut parts = paths(cmd)?.into_iter();
        while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
            // :<old mode> <new mode> <old oid> <new oid> <status>
            let new_mode = meta.trim_start_matches(':').split(' ').nth(1).unwrap_or_default().to_string();
            if new_mode == "000000" {
                removed.push(path);
            } else {
                written.push((path, new_mode == GITLINK_MODE));
            }
        }
        // `safety` 에 담긴 파일·링크(접은 경로)와 gitlink 자리. gitlink 는 커밋 번호만 담으므로 그 자리의 내용은 담긴 것이 아니다.
        let mut cmd = self.git(workspace)?;
        cmd.args(["ls-tree", "-r", "-z", "--full-tree", safety]);
        let mut held = std::collections::HashSet::new();
        let mut gitlinks = Vec::new();
        for entry in paths(cmd)? {
            // <mode> <type> <oid>\t<path>
            let Some((meta, path)) = entry.split_once('\t') else { continue };
            if meta.starts_with(GITLINK_MODE) {
                gitlinks.push(path.to_string());
            } else {
                held.insert(fold(path));
            }
        }
        // 위 폴더 자리(접은 경로)에 디스크에서 무엇이 있는지. 한 번 본 자리는 다시 보지 않는다.
        let mut seen: std::collections::HashMap<String, Place> = std::collections::HashMap::new();
        let mut place_of = |rel: &str| -> Result<Place> {
            let key = fold(rel);
            if let Some(known) = seen.get(&key) {
                return Ok(*known);
            }
            let place = match on_disk(workspace, rel)? {
                Some(meta) if meta.is_dir() => Place::Folder,
                Some(_) => Place::Other,
                None => Place::Missing,
            };
            seen.insert(key, place);
            Ok(place)
        };
        // gitlink 자리에 폴더가 아닌 것(파일, 링크)이 있으면 git 이 지우고 빈 폴더를 만든다. 자리가 비어 있으면 빈 폴더를
        // 만든다. `safety` 와 `target` 이 같아 차이에 나오지 않아도 그렇다. 그 파일은 `safety` 에 없고(gitlink 자리는
        // 스테이징하지 않는다), 위 폴더 자리가 링크면 링크 너머에 폴더가 생긴다. 둘 다 거절한다.
        'gitlinks: for path in gitlinks {
            let segments: Vec<&str> = path.split('/').collect();
            for depth in 1..segments.len() {
                let ancestor = segments[..depth].join("/");
                match place_of(&ancestor)? {
                    Place::Folder => {}
                    Place::Other => return Ok(Some((ancestor, path))),
                    Place::Missing => continue 'gitlinks,
                }
            }
            if on_disk(workspace, &path)?.is_some_and(|meta| !meta.is_dir()) {
                return Ok(Some((path.clone(), path)));
            }
        }
        // 지워질 경로: git 은 `safety` 의 파일만 지운다. 다만 위 폴더 자리가 링크면(Windows 의 git 은 디렉터리 연결을
        // 폴더로 보고 그 너머를 스테이징한다) 링크 너머의 파일을 지우게 되므로 거절한다.
        for path in removed {
            let segments: Vec<&str> = path.split('/').collect();
            for depth in 1..segments.len() {
                let ancestor = segments[..depth].join("/");
                match place_of(&ancestor)? {
                    Place::Folder => {}
                    Place::Other => return Ok(Some((ancestor, path))),
                    Place::Missing => break,
                }
            }
        }
        let places: Vec<(String, String)> = excluded.iter().map(|place| (fold(place), place.clone())).collect();
        let under = |inner: &str, outer: &str| inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'));
        'written: for (path, gitlink) in written {
            let folded = fold(&path);
            if let Some((_, place)) = places.iter().find(|(place, _)| folded == *place || under(&folded, place)) {
                return Ok(Some((place.clone(), path)));
            }
            let segments: Vec<&str> = path.split('/').collect();
            for depth in 1..segments.len() {
                let ancestor = segments[..depth].join("/");
                match place_of(&ancestor)? {
                    Place::Folder => {}
                    // 파일이나 링크: git 이 지우고 폴더를 만든다. 그것이 `safety` 에 있어야 한다.
                    // 그 아래는 디스크에서 보지 않는다(링크를 따라가지 않는다).
                    Place::Other if held.contains(&fold(&ancestor)) => continue 'written,
                    Place::Other => return Ok(Some((ancestor, path))),
                    Place::Missing => continue 'written,
                }
            }
            match on_disk(workspace, &path)? {
                // gitlink 자리의 폴더는 git 이 그대로 둔다.
                Some(meta) if meta.is_dir() => {
                    if !gitlink {
                        if let Some(found) = unheld_below(workspace, &path, &held, &fold)? {
                            return Ok(Some((found, path)));
                        }
                    }
                }
                Some(_) if !held.contains(&folded) => return Ok(Some((path.clone(), path))),
                _ => {}
            }
        }
        Ok(None)
    }

    /// 앞서 남긴 체크포인트의 트리와 지금 작업 폴더의 차이(파일 목록, diff)
    pub fn diff_from_tree(&self, workspace: &Path, tree: &str) -> Result<String> {
        if tree.len() < 12 || !tree.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("체크포인트 식별자가 아닙니다");
        }
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.stage(workspace)?;
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", tree, &now]);
        output(cmd)
    }

    /// 아직 커밋하지 않은 변경 파일 수. 목록에 표시할 때 쓴다(diff 는 만들지 않는다).
    pub fn uncommitted(&self, workspace: &Path) -> Result<usize> {
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stage(workspace)?;
        Ok(self.changed_since(workspace, "HEAD")?.len())
    }

    /// 아직 커밋하지 않은 변경과 그 diff
    pub fn changes(&self, workspace: &Path) -> Result<Changes> {
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let tree = self.stage(workspace)?;
        let head = self.head(workspace)?;
        let files = self.changed_since(workspace, "HEAD")?;
        let mut secrets = self.staged_secrets(workspace)?;
        let secrets_total = secrets.len();
        secrets.truncate(SECRET_LIMIT);
        let mut cmd = self.git(workspace)?;
        cmd.args(["diff", "--cached", "--no-renames", "--ignore-submodules=none", "--submodule=short", "--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "HEAD"]);
        let mut diff = output(cmd)?;
        let truncated = diff.len() > DIFF_LIMIT;
        if truncated {
            let mut cut = DIFF_LIMIT;
            while !diff.is_char_boundary(cut) {
                cut -= 1;
            }
            diff.truncate(cut);
        }
        Ok(Changes { files, diff, truncated, tree, committed: head != self.base, head, secrets, secrets_total })
    }

    /// 확인한 내용(`expected_tree`)을 커밋하고, 원본 저장소의 결과 브랜치가 그 커밋을 가리키게 한다.
    /// 사람의 요청으로만 호출한다.
    /// 커밋할 변경에 시크릿으로 보이는 값이 있으면, 사람이 확인했다고 표시했을 때(`secrets_reviewed`)만 커밋한다.
    pub fn commit(&self, workspace: &Path, message: &str, expected_tree: &str, secrets_reviewed: bool) -> Result<Committed> {
        self.commit_as(workspace, message, expected_tree, secrets_reviewed, None, &[])
    }

    /// `commit` 과 같고, `author` 가 있으면 커밋의 작성자를 그 사람으로 적는다(원격 팀원이 올릴 때).
    /// 커밋한 사람(committer)은 저장소 설정 그대로다. `recorded` 는 실행 기록에 남은 하네스의 커밋(`harness_commits`)이다.
    ///
    /// 하네스는 자기가 만든 커밋(`recorded` 와 실행 기록 폴더의 `COMMITS_FILE`) 위에만 쌓는다. 작업 폴더의 HEAD 까지의
    /// 사슬(`base..HEAD`)에 하네스가 만들지 않은 커밋(예: 소유자가 작업 폴더에서 직접 한 커밋)이 있으면 그 위에 커밋하거나
    /// 결과 브랜치를 그리로 옮기지 않는다. 만든 커밋은 참조를 옮기기 전에 `COMMITS_FILE` 에 적고, 결과 브랜치를 먼저
    /// 옮긴 뒤(앞으로만, 확인한 tip 그대로일 때만) 작업 폴더의 HEAD 를 옮긴다. 그래서 기록 없이 옮겨진 커밋이 남지 않는다.
    pub fn commit_as(
        &self,
        workspace: &Path,
        message: &str,
        expected_tree: &str,
        secrets_reviewed: bool,
        author: Option<&Author>,
        recorded: &[String],
    ) -> Result<Committed> {
        if let Some(author) = author {
            author.validate()?;
        }
        let lock = self.worktree_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let message = message.trim();
        if message.is_empty() {
            bail!("커밋 메시지를 입력하세요");
        }
        let tree = self.stage(workspace)?;
        if tree != expected_tree {
            bail!("확인한 뒤에 작업 폴더가 바뀌었습니다. 변경 내용을 다시 확인하세요");
        }
        // HEAD 를 한 번만 고정해 읽고, 사슬 검사·시크릿 검사·트리 비교·커밋 생성에 같은 커밋(`before`)을 쓴다.
        let before = self.head(workspace)?;
        self.refuse_attached_head(workspace, &before)?;
        let own = self.own_commits(recorded);
        self.refuse_foreign_head(workspace, &before, &own)?;
        self.refuse_new_gitlinks(workspace, &before, &tree)?;
        let secrets = self.secrets_between(workspace, &before, &tree)?;
        if let (Some(first), false) = (secrets.first(), secrets_reviewed) {
            // 작성자를 따로 적는 커밋은 원격 팀원이 올리기 페이지에서 하는 것이다. 그 사람에게는 Studio 의 변경 탭이 없다.
            let place = if author.is_some() { "올리기 페이지의 시크릿 경고를" } else { "변경 탭에서" };
            bail!(
                "커밋할 변경에 시크릿으로 보이는 값이 {}곳 있습니다({}:{} 등). {place} 확인하고, 시크릿이 아니면 확인했다고 표시한 뒤 커밋하세요",
                secrets.len(),
                first.path,
                first.line
            );
        }
        let mut cmd = self.git(workspace)?;
        cmd.args(["rev-parse", &format!("{before}^{{tree}}")]);
        let head_tree = line(cmd)?;
        let branch_ref = format!("refs/heads/{}", self.branch);
        let mut cmd = self.git(workspace)?;
        cmd.args(["rev-parse", "--verify", "-q", &branch_ref]);
        let tip = line(cmd).ok().filter(|t| !t.is_empty());

        let files = self.changed_between(workspace, &before, &tree)?;
        if tree == head_tree {
            // 새로 커밋할 내용은 없다. 하네스가 만든 HEAD 를 브랜치에 반영하지 못한 경우(예전 하네스)만 이어서 처리한다.
            // HEAD 까지의 사슬은 위에서 하네스의 커밋뿐임을 확인했다.
            if before == self.base || tip.as_deref() == Some(before.as_str()) {
                bail!("커밋할 변경이 없습니다");
            }
            self.move_branch(workspace, &branch_ref, tip.as_deref(), &before)?;
            return Ok(Committed { branch: self.branch.clone(), commit: before, files, secrets: secrets.len() });
        }
        // 확인한 트리 그대로 커밋 객체를 만들고, 참조를 옮기기 전에 하네스의 커밋으로 적는다.
        let mut cmd = self.git(workspace)?;
        cmd.args(["commit-tree", &tree, "-p", &before, "-m", message]);
        // commit-tree 는 `--author` 를 받지 않는다. 작성자는 git 이 정한 환경 변수로 값 하나씩 넘긴다.
        if let Some(author) = author {
            cmd.env("GIT_AUTHOR_NAME", author.name.trim()).env("GIT_AUTHOR_EMAIL", author.email.trim());
        }
        let created = line(cmd).context("커밋하지 못했습니다")?;
        self.record_commit(&created)?;
        // 결과 브랜치를 먼저 옮긴다. 거절되면 작업 폴더의 HEAD 는 그대로다.
        self.move_branch(workspace, &branch_ref, tip.as_deref(), &created)?;
        let mut cmd = self.git(workspace)?;
        cmd.args(["update-ref", "-m", "nexusforge: commit", "HEAD", &created, &before]);
        if output(cmd).is_err() {
            // 그사이 작업 폴더의 HEAD 가 바뀌었다. 결과 브랜치를 옮기기 전으로 되돌리고 아무것도 바꾸지 않는다.
            let mut cmd = self.git(workspace)?;
            let old = tip.clone().unwrap_or_else(|| "0000000000000000000000000000000000000000".into());
            if tip.is_some() {
                cmd.args(["update-ref", "-m", "nexusforge: undo", &branch_ref, &old, &created]);
            } else {
                cmd.args(["update-ref", "-d", &branch_ref, &created]);
            }
            let _ = output(cmd);
            bail!("커밋하는 사이에 작업 폴더의 커밋이 바뀌어 커밋하지 않았습니다. 변경 내용을 다시 확인한 뒤 커밋하세요");
        }
        Ok(Committed { branch: self.branch.clone(), commit: created, files, secrets: secrets.len() })
    }

    /// 결과 브랜치를 `commit` 으로 옮긴다. 앞으로만(`tip` 이 `commit` 의 조상일 때만), 확인한 `tip` 그대로일 때만 옮긴다.
    fn move_branch(&self, workspace: &Path, branch_ref: &str, tip: Option<&str>, commit: &str) -> Result<()> {
        let short = |c: &str| c[..c.len().min(12)].to_string();
        match tip {
            Some(tip) if tip == commit => Ok(()),
            Some(tip) => {
                let mut cmd = self.git(workspace)?;
                cmd.args(["merge-base", "--is-ancestor", tip, commit]);
                let head = self.head(workspace)?;
                if !succeeds(cmd) {
                    bail!(
                        "결과 브랜치 '{}' 가 이 실행 밖에서 바뀌어 덮어쓰지 않았습니다. 작업 폴더와 브랜치는 그대로입니다. \
이 PC 의 운영자가 원본 저장소에서 `git branch -f {} {head}` 로 결과 브랜치를 이 실행의 마지막 커밋({})으로 되돌린 뒤 다시 커밋하세요",
                        self.branch,
                        self.branch,
                        short(&head)
                    );
                }
                let mut cmd = self.git(workspace)?;
                cmd.args(["update-ref", "-m", "nexusforge: commit", branch_ref, commit, tip]);
                output(cmd).map(|_| ()).with_context(|| {
                    format!(
                        "결과 브랜치 '{}' 를 갱신하지 못했습니다. 작업 폴더는 그대로입니다. 원본 저장소에서 그 브랜치를 체크아웃해 두었다면 다른 브랜치로 바꾼 뒤 다시 커밋하세요",
                        self.branch
                    )
                })
            }
            None => {
                let zero = "0000000000000000000000000000000000000000";
                let mut cmd = self.git(workspace)?;
                cmd.args(["update-ref", "-m", "nexusforge: commit", branch_ref, commit, zero]);
                output(cmd).map(|_| ()).with_context(|| format!("결과 브랜치 '{}' 를 만들지 못했습니다. 작업 폴더는 그대로입니다", self.branch))
            }
        }
    }

    /// 실행 기록 폴더(작업 폴더 밖)
    fn run_dir(&self) -> &Path {
        self.hooks_off.parent().unwrap_or(&self.hooks_off)
    }

    /// 하네스가 이 실행에서 만든 커밋을 실행 기록 폴더의 `COMMITS_FILE` 에 한 줄 더한다. 참조를 옮기기 전에 부른다.
    fn record_commit(&self, commit: &str) -> Result<()> {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.run_dir().join(COMMITS_FILE))
            .context("만든 커밋을 실행 기록에 남기지 못해 커밋하지 않았습니다")?;
        writeln!(file, "{commit}").and_then(|()| file.sync_all()).context("만든 커밋을 실행 기록에 남기지 못해 커밋하지 않았습니다")
    }

    /// 하네스가 이 실행에서 만든 커밋: `recorded`(실행 기록의 `repo.committed`)와 `COMMITS_FILE` 을 합친 것.
    fn own_commits(&self, recorded: &[String]) -> Vec<String> {
        let mut own: Vec<String> = recorded.to_vec();
        if let Ok(text) = std::fs::read_to_string(self.run_dir().join(COMMITS_FILE)) {
            own.extend(text.lines().map(str::trim).filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_hexdigit())).map(String::from));
        }
        own
    }

    /// `from` 의 기록에서 `base` 위에 하네스의 커밋만으로 이어진 가장 최근 커밋. 없으면 `base`.
    /// 거절할 때 "여기로 되돌리면 된다"고 알려 줄 커밋이다.
    fn last_own(&self, git: impl Fn() -> Result<Command>, from: &str, own: &[String]) -> Result<String> {
        let mut cmd = git()?;
        cmd.args(["rev-list", from, &format!("^{}", self.base)]);
        for candidate in output(cmd)?.split_whitespace().filter(|c| own.iter().any(|o| o == c)) {
            let mut cmd = git()?;
            cmd.args(["rev-list", candidate, &format!("^{}", self.base)]);
            if output(cmd)?.split_whitespace().all(|c| own.iter().any(|o| o == c)) {
                return Ok(candidate.to_string());
            }
        }
        Ok(self.base.clone())
    }

    /// 작업 폴더의 HEAD 가 브랜치를 가리키면(누군가 작업 폴더에서 브랜치를 바꿨다) 거절한다. 하네스는 분리된 HEAD 에서만
    /// 커밋한다: HEAD 를 옮기면 그 브랜치가 함께 옮겨지고, 결과 브랜치를 가리키면 브랜치를 먼저 옮긴 뒤의 HEAD 갱신이
    /// 언제나 실패한다. 안내한 명령은 브랜치는 그대로 두고 HEAD 만 지금 커밋에 분리해 둔다.
    fn refuse_attached_head(&self, workspace: &Path, before: &str) -> Result<()> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["symbolic-ref", "-q", "HEAD"]);
        if succeeds(cmd) {
            let admin = self.admin(workspace)?.to_string_lossy().replace('\\', "/");
            bail!(
                "작업 폴더의 HEAD 가 브랜치를 가리키고 있어 커밋하지 않았습니다(하네스는 브랜치를 옮기지 않고, 분리된 HEAD 에서만 커밋합니다). \
이 PC 의 운영자가 `git --git-dir=\"{admin}\" update-ref --no-deref HEAD {before}` 를 실행하면 그 브랜치와 작업 폴더의 내용은 그대로 두고 HEAD 만 분리됩니다. \
작업 폴더의 .git 은 에이전트가 바꿀 수 있으므로 작업 폴더 안에서 git 을 실행하지 마세요. 그 뒤에 변경 내용을 다시 확인하고 커밋하세요"
            );
        }
        Ok(())
    }

    /// 작업 폴더의 HEAD 까지의 사슬(`base..before`)에 하네스가 만들지 않은 커밋이 있으면 거절한다.
    fn refuse_foreign_head(&self, workspace: &Path, before: &str, own: &[String]) -> Result<()> {
        let mut cmd = self.git(workspace)?;
        cmd.args(["rev-list", before, &format!("^{}", self.base)]);
        let foreign = output(cmd)?.split_whitespace().filter(|c| !own.iter().any(|o| o == c)).count();
        if foreign > 0 {
            let target = self.last_own(|| self.git(workspace), before, own)?;
            // 작업 폴더의 `.git` 은 에이전트가 바꿀 수 있으므로 그것을 따라가는 명령(작업 폴더에서의 `git reset`)을 알려 주지 않는다.
            // 고정한 관리 폴더를 `--git-dir` 로 주고 HEAD 만 옮긴다(지금 HEAD 가 `before` 일 때만). 작업 폴더의 파일은 읽지 않는다.
            // `--no-deref`: HEAD 가 브랜치를 가리키더라도 그 브랜치를 따라가 옮기지 않는다.
            let admin = self.admin(workspace)?.to_string_lossy().replace('\\', "/");
            bail!(
                "작업 폴더의 커밋(HEAD)에 하네스가 이 실행에서 만들지 않은 커밋이 {foreign}개 있어 커밋하지 않았습니다(그 위에 쌓거나 결과 브랜치로 옮기지 않습니다). \
이 PC 의 운영자가 `git --git-dir=\"{admin}\" update-ref --no-deref HEAD {target} {before}` 를 실행하면 그 커밋의 내용은 커밋하지 않은 변경으로 남습니다. \
그 커밋 자체는 어느 브랜치에도 남지 않으니, 남겨야 하면 먼저 원본 저장소에서 브랜치로 만들어 두세요. 작업 폴더의 .git 은 에이전트가 바꿀 수 있으므로 작업 폴더 안에서 git 을 실행하지 마세요. 변경 내용을 다시 확인한 뒤 커밋하세요"
            );
        }
        Ok(())
    }

    /// 결과 브랜치의 참조 이름. `nexus/<실행 id>` 가 아니면 올리지 않는다.
    fn result_ref(&self) -> Result<String> {
        let id = self.branch.strip_prefix("nexus/").unwrap_or("");
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            bail!("결과 브랜치(nexus/<실행 id>)가 아니어서 올리지 않습니다: {}", self.branch);
        }
        Ok(format!("refs/heads/{}", self.branch))
    }

    /// 원본 저장소에서 실행하는 git(결과 브랜치는 원본 저장소에 있다)
    fn source_git(&self) -> Command {
        git(Path::new(&self.source), Some(&self.hooks_off))
    }

    /// 원본 저장소에서 `name` 이 가리키는 커밋. 없으면 `None`.
    fn source_rev(&self, name: &str) -> Option<String> {
        let mut cmd = self.source_git();
        cmd.args(["rev-parse", "--verify", "-q", &format!("{name}^{{commit}}")]);
        line(cmd).ok().filter(|c| !c.is_empty())
    }

    /// `remote` 로 올릴 때 쓰는 주소(`pushurl` 이 있으면 그것). 오류에도 주소를 싣지 않는다.
    fn push_url(&self, remote: &str) -> Result<String> {
        let mut cmd = self.source_git();
        cmd.args(["remote", "get-url", "--push", "--"]).arg(remote);
        line(cmd).map_err(|_| anyhow!("원격 저장소 '{remote}' 이(가) 원본 저장소에 설정돼 있지 않습니다"))
    }

    /// 결과 브랜치를 `remote` 로 올렸을 때의 비교 페이지 주소(`compare_url`). 자격 증명은 들어 있지 않다.
    /// remote 가 없거나, GitHub·GitLab 형식이 아니거나, 기준 브랜치가 없으면 없다.
    pub fn compare_url_for(&self, remote: &str) -> Option<String> {
        check_remote(remote).ok()?;
        let url = self.push_url(remote).ok()?;
        compare_url(&url, self.base_branch.as_deref()?, &self.branch)
    }

    /// 이 실행이 시작된 커밋(`base`)까지의 기록 가운데 `remote` 에 아직 없는 커밋 수. 네트워크에 닿지 않고
    /// 원본 저장소의 원격 추적 브랜치(`refs/remotes/<remote>/*`)와 비교한다. 0 이 아니면 결과 브랜치를 올릴 때
    /// 소유자가 아직 올리지 않은 커밋이 함께 올라간다(누구에게도 보이거나 시크릿 검사를 거치지 않은 채로).
    pub fn base_unpushed(&self, remote: &str) -> Result<usize> {
        check_remote(remote)?;
        let mut cmd = self.source_git();
        cmd.args(["rev-list", "--count", &self.base, "--not"]).arg(format!("--remotes={remote}"));
        let count = line(cmd).context("원본 저장소의 커밋을 세지 못했습니다")?;
        count.parse().map_err(|_| anyhow!("원본 저장소의 커밋 수를 읽지 못했습니다"))
    }

    /// `base_unpushed` 가 0 이 아니면 올리지 않는다. 소유자의 커밋 제목은 싣지 않고 수만 알려 준다.
    pub fn check_base_pushed(&self, remote: &str) -> Result<()> {
        let count = self.base_unpushed(remote)?;
        if count > 0 {
            bail!(
                "이 실행이 시작된 커밋에 원격 저장소 '{remote}' 에 아직 없는 커밋이 {count}개 있어 올리지 않습니다(결과 브랜치와 함께 올라가게 됩니다). \
이 PC 의 운영자에게 원본 저장소를 먼저 '{remote}' 로 push 하거나 fetch 해 달라고 하세요"
            );
        }
        Ok(())
    }

    /// 결과 브랜치 `tip` 에서 `remote` 에 아직 없는 커밋 가운데 하네스가 이 실행에서 만든 것(`harness_commits` 와
    /// `COMMITS_FILE`, [`Self::own_commits`])이 아닌 것의 수. 네트워크에 닿지 않고 원격 추적 브랜치(`refs/remotes/<remote>/*`)와
    /// 비교한다. 커밋의 작성자나 메시지는 보지 않는다(누구나 같게 적을 수 있다).
    fn foreign_in(&self, remote: &str, tip: &str, harness_commits: &[String]) -> Result<usize> {
        let own = self.own_commits(harness_commits);
        let mut cmd = self.source_git();
        cmd.args(["rev-list", tip, "--not"]).arg(format!("--remotes={remote}"));
        let listed = output(cmd).context("결과 브랜치의 커밋을 세지 못했습니다")?;
        Ok(listed.split_whitespace().filter(|commit| !own.iter().any(|own| own == commit)).count())
    }

    /// 결과 브랜치에서 `remote` 로 올라갈 커밋 가운데 하네스가 이 실행에서 커밋하지 않은 것의 수.
    /// 결과 브랜치에 커밋한 것이 없으면 0.
    pub fn foreign_unpushed(&self, remote: &str, harness_commits: &[String]) -> Result<usize> {
        check_remote(remote)?;
        let branch_ref = self.result_ref()?;
        let Some(tip) = self.source_rev(&branch_ref) else { return Ok(0) };
        self.foreign_in(remote, &tip, harness_commits)
    }

    /// 지금 결과 브랜치에서 `remote` 로 올라갈 커밋이 모두 하네스가 이 실행에서 만든 것인지 확인한다(올리기 페이지가
    /// 커밋하기 전에 본다). 결과 브랜치에 커밋한 것이 없으면 통과다. `push_result` 도 보낼 커밋으로 다시 본다.
    pub fn check_harness_commits(&self, remote: &str, harness_commits: &[String]) -> Result<()> {
        check_remote(remote)?;
        let branch_ref = self.result_ref()?;
        let Some(tip) = self.source_rev(&branch_ref) else { return Ok(()) };
        self.check_only_harness_commits(remote, &tip, harness_commits)
    }

    /// `tip` 에서 `remote` 로 올라갈 커밋이 모두 하네스가 이 실행에서 만든 것이 아니면 올리지 않는다.
    /// 커밋의 내용과 제목은 싣지 않고 수만 알려 준다.
    fn check_only_harness_commits(&self, remote: &str, tip: &str, harness_commits: &[String]) -> Result<()> {
        let count = self.foreign_in(remote, tip, harness_commits)?;
        if count > 0 {
            let record = if self.own_commits(harness_commits).is_empty() {
                " 이 실행의 기록에는 하네스가 커밋한 기록이 없습니다(커밋 기록을 남기기 전에 만든 실행일 수 있습니다)."
            } else {
                ""
            };
            bail!(
                "결과 브랜치 '{}' 에 원격 저장소 '{remote}' 에 없는 커밋 가운데 하네스가 이 실행에서 커밋하지 않은 것이 {count}개 있어 올리지 않습니다.{record} \
이 PC 의 운영자에게 결과 브랜치를 이 실행의 커밋으로 되돌려 달라고 하거나, 운영자가 직접 확인하고 올려 달라고 하세요",
                self.branch
            );
        }
        Ok(())
    }

    /// 결과 브랜치를 `remote` 의 같은 이름 브랜치로 올린다. 사람의 요청으로만 호출한다.
    /// 강제로 덮어쓰지 않고(앞으로만 나아간다), 다른 브랜치나 태그는 보내지 않는다. 60초 안에 끝나지 않으면 멈춘다.
    /// 시작한 커밋까지의 기록이 `remote` 에 다 있지 않거나(`check_base_pushed`), 올라갈 커밋 가운데 하네스가 이 실행에서
    /// 만든 커밋(`harness_commits`: 실행 기록의 `repo.committed`, [`harness_commits`], 그리고 `COMMITS_FILE`)이 아닌 것이 있으면
    /// 올리지 않는다.
    /// 실패해도 커밋은 결과 브랜치에 그대로 남는다.
    pub fn push_result(&self, remote: &str, harness_commits: &[String]) -> Result<Pushed> {
        self.push_result_within(remote, harness_commits, PUSH_LIMIT)
    }

    /// `push_result` 의 시간 제한을 정해 부른다. 시간 제한을 시험하는 데만 쓴다.
    #[doc(hidden)]
    pub fn push_result_within(&self, remote: &str, harness_commits: &[String], limit: Duration) -> Result<Pushed> {
        check_remote(remote)?;
        // 같은 실행의 올리기가 겹치면 뒤의 것은 앞의 것이 끝난 뒤에 결과 브랜치를 다시 읽고 올린다.
        let lock = self.push_lock();
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let branch_ref = self.result_ref()?;
        let url = self.push_url(remote)?;
        let commit = self.source_rev(&branch_ref).ok_or_else(|| anyhow!("아직 결과 브랜치 '{}' 에 커밋한 것이 없습니다", self.branch))?;
        self.check_base_pushed(remote)?;
        // 확인하는 것은 보낼 커밋(`commit`) 그대로다.
        self.check_only_harness_commits(remote, &commit, harness_commits)?;

        let mut cmd = self.source_git();
        // 자격 증명을 묻는 창이나 프롬프트를 띄우지 않는다. 자격 증명이 없으면 기다리지 않고 실패한다.
        cmd.env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_TERMINAL_PROMPT", "0");
        // 답이 없는 HTTP 원격이면 git 이 띄운 도우미도 스스로 끝나게 한다(시간 제한에 걸려 git 을 끝낸 뒤).
        let low_speed = limit.as_secs() + 5;
        cmd.args(["-c", "http.lowSpeedLimit=1", "-c"]).arg(format!("http.lowSpeedTime={low_speed}"));
        // `ext::` 원격(주소 대신 명령을 실행하는 전송)은 쓰지 않는다.
        cmd.args(["-c", "credential.interactive=never", "-c", "protocol.ext.allow=never"]);
        cmd.args(["push", "--no-verify", "--no-follow-tags", "--no-signed", "--recurse-submodules=no", "--"]);
        // 보내는 쪽은 앞에서 읽은 커밋 그대로다. 그사이 결과 브랜치가 바뀌어도 확인한 커밋만 보낸다.
        cmd.arg(remote).arg(format!("{commit}:{branch_ref}"));
        let Some((ok, stderr)) = run_limited(cmd, limit)? else {
            bail!("원격 저장소 '{remote}' 로 올리는 데 시간 제한({}초)을 넘겨 멈췄습니다. 커밋은 결과 브랜치에 남아 있습니다", limit.as_secs());
        };
        if !ok {
            let reason: Vec<String> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| hide_url(l, &url, remote)).collect();
            bail!("원격 저장소 '{remote}' 로 올리지 못했습니다. 커밋은 결과 브랜치에 남아 있습니다: {}", reason.join(" / "));
        }

        // 올린 커밋을 원격 추적 브랜치에 적어 둔다(`unpushed` 가 네트워크 없이 비교한다).
        // fetch 설정이 없는 remote 라도 같은 자리를 쓰게 직접 적는다.
        let mut cmd = self.source_git();
        cmd.args(["update-ref", "-m", "nexusforge: push", &format!("refs/remotes/{remote}/{}", self.branch), &commit]);
        output(cmd).context("올린 커밋을 원격 추적 브랜치에 적지 못했습니다")?;

        let compare = self.base_branch.as_deref().and_then(|base| compare_url(&url, base, &self.branch));
        Ok(Pushed { remote: remote.to_string(), branch: self.branch.clone(), commit, compare_url: compare })
    }

    /// 결과 브랜치에 `remote` 로 아직 올리지 않은 커밋이 있는지. 네트워크에 닿지 않고,
    /// 마지막으로 올렸을 때 적어 둔 원격 추적 브랜치(`refs/remotes/<remote>/<branch>`)와 비교한다.
    pub fn unpushed(&self, remote: &str) -> Result<bool> {
        check_remote(remote)?;
        let branch_ref = self.result_ref()?;
        let Some(tip) = self.source_rev(&branch_ref) else { return Ok(false) };
        let Some(pushed) = self.source_rev(&format!("refs/remotes/{remote}/{}", self.branch)) else { return Ok(true) };
        if tip == pushed {
            return Ok(false);
        }
        let mut cmd = self.source_git();
        cmd.args(["merge-base", "--is-ancestor", &tip, &pushed]);
        Ok(!succeeds(cmd))
    }
}

/// `rel`(작업 폴더 기준, `/` 로 끝나는 폴더) 아래에서 빌드 캐시 폴더를 찾는다. 캐시 폴더 안으로는 들어가지 않는다.
/// 이름이 UTF-8 이 아닌 폴더를 만나면 거절한다(바꾼 이름으로는 그 안의 `.git` 을 확인할 수 없다).
fn find_cache_dirs(workspace: &Path, rel: &str, found: &mut Vec<String>) -> Result<()> {
    let dir = workspace.join(rel);
    // `.git` 이 있는 폴더는 저장소다(파일이든 폴더든). 캐시처럼 통째로 뺀다.
    if crate::checkpoint::is_cache_dir(&dir) || std::fs::symlink_metadata(dir.join(".git")).is_ok() {
        found.push(rel.to_string());
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        // 링크는 따라가지 않는다. `.git` 은 볼 필요가 없다.
        if !kind.is_dir() {
            continue;
        }
        let raw = entry.file_name();
        let Some(name) = raw.to_str() else {
            return Err(not_utf8(&[rel.as_bytes(), raw.as_encoded_bytes()].concat()));
        };
        if name != ".git" {
            find_cache_dirs(workspace, &format!("{rel}{name}/"), found)?;
        }
    }
    Ok(())
}

/// 작업 폴더의 한 자리에 디스크에서 있는 것(링크는 따라가지 않는다)
#[derive(Clone, Copy)]
enum Place {
    /// 진짜 폴더
    Folder,
    /// 파일이나 링크(디렉터리 연결 포함)
    Other,
    Missing,
}

/// 작업 폴더의 `rel` 자리에 있는 것(링크는 따라가지 않는다). 없으면 `None`. 있는지 확인하지 못하면 거절한다.
fn on_disk(workspace: &Path, rel: &str) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(workspace.join(rel)) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(anyhow!("작업 폴더의 '{rel}' 을(를) 확인하지 못해 되돌리지 않았습니다. 작업 폴더는 그대로입니다: {e}")),
    }
}

/// 경로의 위 폴더 자리에 링크나 파일(폴더가 아닌 것)이 있으면 그 첫 자리를 돌려준다.
fn non_dir_ancestor(workspace: &Path, rel: &str) -> Result<Option<String>> {
    let segments: Vec<&str> = rel.split('/').collect();
    for depth in 1..segments.len() {
        let ancestor = segments[..depth].join("/");
        match on_disk(workspace, &ancestor)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return Ok(Some(ancestor)),
            None => break,
        }
    }
    Ok(None)
}

/// 폴더 `rel`(작업 폴더 기준) 아래에서 `held`(접은 경로들)에 없는 첫 파일·링크, 또는 `.git` 의 경로. 없으면 `None`.
/// 링크는 따라가지 않고(링크 자체를 본다), 빈 폴더는 세지 않는다. 이름이 UTF-8 이 아니거나 폴더·항목을 읽지 못하면
/// 거절한다(안에 무엇이 있는지 모르면 지워도 되는지 알 수 없다).
fn unheld_below(workspace: &Path, rel: &str, held: &std::collections::HashSet<String>, fold: &dyn Fn(&str) -> String) -> Result<Option<String>> {
    let unreadable = || format!("'{rel}' 의 내용을 읽지 못해 되돌리지 않았습니다. 작업 폴더는 그대로입니다");
    for entry in std::fs::read_dir(workspace.join(rel)).with_context(unreadable)? {
        let entry = entry.with_context(unreadable)?;
        let raw = entry.file_name();
        let Some(name) = raw.to_str() else {
            return Err(not_utf8(&[rel.as_bytes(), b"/", raw.as_encoded_bytes()].concat()));
        };
        let child = format!("{rel}/{name}");
        let is_dir = entry.file_type().with_context(|| format!("'{child}' 을(를) 읽지 못해 되돌리지 않았습니다. 작업 폴더는 그대로입니다"))?.is_dir();
        let dot_git = if cfg!(windows) { name.eq_ignore_ascii_case(".git") } else { name == ".git" };
        if dot_git {
            return Ok(Some(child));
        }
        if is_dir {
            if let Some(found) = unheld_below(workspace, &child, held, fold)? {
                return Ok(Some(found));
            }
        } else if !held.contains(&fold(&child)) {
            return Ok(Some(child));
        }
    }
    Ok(None)
}

/// 추적하던 파일·링크 자리(gitlink 가 아닌 인덱스 항목) 가운데 지금 작업 폴더에서 저장소 폴더(`.git` 이 파일이든
/// 폴더든)가 된 곳. 링크는 따라가지 않는다(링크는 저장소가 아니다). 위 폴더는 보지 않는다: 아래에 인덱스 항목이 있는
/// 폴더는 git 이 보통 폴더로 다룬다.
fn replaced_files<'a>(workspace: &Path, index: &'a [IndexEntry]) -> Vec<&'a str> {
    index
        .iter()
        .filter(|e| e.mode != GITLINK_MODE)
        .map(|e| e.path.as_str())
        .filter(|path| {
            let place = workspace.join(path);
            std::fs::symlink_metadata(&place).is_ok_and(|m| m.is_dir()) && std::fs::symlink_metadata(place.join(".git")).is_ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_only_added_lines_and_reports_new_line_numbers() {
        let diff = [
            "diff --git a/src/config.js b/src/config.js",
            "index 111..222 100644",
            "--- a/src/config.js",
            "+++ b/src/config.js",
            "@@ -2 +2,2 @@ export const a = 1;",
            "-const password = \"oldpassword123\";",
            "+const region = \"ap-northeast-2\";",
            "+const apiKey = \"abcdefgh12345678\";",
            "@@ -10,0 +12 @@",
            "++++ b/not-a-header",
            "diff --git a/gone.env b/gone.env",
            "--- a/gone.env",
            "+++ /dev/null",
            "@@ -1 +0,0 @@",
            "-TOKEN=\"abcdefgh12345678\"",
            "diff --git a/keys/id_rsa b/keys/id_rsa",
            "--- /dev/null",
            "+++ b/keys/id_rsa",
            "@@ -0,0 +1,2 @@",
            "+-----BEGIN OPENSSH PRIVATE KEY-----",
            "+AKIAABCDEFGHIJKLMNOP",
        ]
        .join("\n");
        let found: Vec<String> = scan_added_lines(&diff).iter().map(|f| format!("{}:{} {}", f.path, f.line, f.kind)).collect();
        assert_eq!(found, ["src/config.js:3 hardcoded_secret", "keys/id_rsa:1 private_key", "keys/id_rsa:2 aws_access_key"]);
        assert!(scan_added_lines("").is_empty());
        // 사용자 git 설정(diff.noprefix)으로 접두사가 없어져도 경고를 놓치지 않는다.
        let bare = ["diff --git src/a.js src/a.js", "--- src/a.js", "+++ src/a.js", "@@ -0,0 +1 @@", "+AKIAABCDEFGHIJKLMNOP"].join("\n");
        let found: Vec<String> = scan_added_lines(&bare).iter().map(|f| format!("{}:{} {}", f.path, f.line, f.kind)).collect();
        assert_eq!(found, ["src/a.js:1 aws_access_key"]);
    }

    #[test]
    fn compare_urls() {
        let expected = Some("https://github.com/o/r/compare/main...nexus/0123456789ab".to_string());
        for url in ["https://github.com/o/r.git", "https://github.com/o/r", "git@github.com:o/r.git", "ssh://git@github.com/o/r", "ssh://git@github.com:22/o/r.git/"] {
            assert_eq!(compare_url(url, "main", "nexus/0123456789ab"), expected, "{url}");
        }
        // 주소의 자격 증명은 버린다.
        let url = compare_url("https://user:tok@github.com/o/r.git", "main", "nexus/1").unwrap();
        assert_eq!(url, "https://github.com/o/r/compare/main...nexus/1");
        assert!(!url.contains("tok") && !url.contains("user"));
        // GitLab(자체 호스팅 포함)과 하위 그룹
        assert_eq!(
            compare_url("git@gitlab.example.com:group/sub/r.git", "dev", "nexus/1").as_deref(),
            Some("https://gitlab.example.com/group/sub/r/compare/dev...nexus/1")
        );
        assert_eq!(
            compare_url("https://gitlab.example.com:8443/g/r.git", "main", "nexus/1").as_deref(),
            Some("https://gitlab.example.com:8443/g/r/compare/main...nexus/1")
        );
        // 브랜치 이름의 특수 문자는 인코딩한다.
        assert_eq!(compare_url("https://github.com/o/r", "feat#1", "nexus/1").as_deref(), Some("https://github.com/o/r/compare/feat%231...nexus/1"));
        // 그 밖의 호스트·형식, 기준 브랜치가 없을 때는 만들지 않는다.
        for url in ["https://example.com/o/r.git", "file:///c/repo", "C:/repos/origin", "/srv/git/r.git", "https://github.com/o", "https://github.com/o/r?x=1", "https://evil.com/github.com/o/r"] {
            assert_eq!(compare_url(url, "main", "nexus/1"), None, "{url}");
        }
        assert_eq!(compare_url("https://github.com/o/r.git", "", "nexus/1"), None);
    }

    #[test]
    fn redacts_credentials_in_urls() {
        assert_eq!(redact("fatal: unable to access 'https://user:tok@github.com/o/r.git/': x"), "fatal: unable to access 'https://github.com/o/r.git/': x");
        assert_eq!(redact("http://a@b@host:1/x and ssh://git@h/x"), "http://host:1/x and ssh://h/x");
        assert_eq!(redact("no url here"), "no url here");
        // 비밀번호에 `/` 가 있어도, 쿼리에 토큰이 있어도 남기지 않는다.
        assert_eq!(redact("fatal: 'https://user:pa/ss@github.com/o/r.git' x"), "fatal: 'https://github.com/o/r.git' x");
        assert_eq!(redact("see https://h.example/r.git?access_token=abc123 now"), "see https://h.example/r.git now");
        assert_eq!(redact("https://u:p@h:8443/x?y=1"), "https://h:8443/x");
        // 경로의 `@` 는 사용자 정보가 아니다.
        assert_eq!(redact("https://h.example/o/r@v1"), "https://h.example/o/r@v1");
    }

    #[test]
    fn hides_the_remote_address_in_git_messages() {
        let text = hide_url("fatal: 'C:\\work\\origin' does not appear to be a git repository", "C:/work/origin", "origin");
        assert_eq!(text, "fatal: '<origin 의 주소>' does not appear to be a git repository");
        let text = hide_url("fatal: unable to access 'https://h.example/x.git/': y", "https://user:tok@h.example/x.git", "far");
        assert_eq!(text, "fatal: unable to access '<far 의 주소>/': y");
        assert_eq!(hide_url("see https://a:b@other/x", "C:/r", "o"), "see https://other/x");
    }

    /// 잠금은 실행마다 따로다: 같은 실행은 같은 잠금을, 다른 실행은 다른 잠금을 받는다. 한 실행의 잠금을 쥐고 있어도
    /// 다른 실행의 잠금은 바로 잡힌다. 올리기 잠금은 같은 실행의 작업 폴더 잠금과도 따로다.
    #[test]
    fn locks_are_per_run_not_global() {
        let base = std::env::temp_dir().join(format!("nexus-run-locks-{}", std::process::id()));
        let link = |run: &str| RepoLink::restore("/nowhere".into(), "0".repeat(40), None, format!("nexus/{run}"), 0, &base.join(run));
        let (a, same, b) = (link("a"), link("a"), link("b"));
        assert!(std::sync::Arc::ptr_eq(&a.worktree_lock(), &same.worktree_lock()), "같은 실행은 같은 잠금");
        assert!(!std::sync::Arc::ptr_eq(&a.worktree_lock(), &b.worktree_lock()), "다른 실행은 다른 잠금");
        assert!(!std::sync::Arc::ptr_eq(&a.worktree_lock(), &a.push_lock()), "올리기 잠금은 따로");
        let held = a.worktree_lock();
        let _guard = held.lock().unwrap();
        assert!(same.worktree_lock().try_lock().is_err(), "같은 실행은 기다린다");
        assert!(b.worktree_lock().try_lock().is_ok(), "다른 실행은 기다리지 않는다");
        assert!(a.push_lock().try_lock().is_ok(), "작업 폴더를 다루는 동안에도 올리기 잠금은 잡힌다");
        forget_run_locks(&[a.hooks_off.clone(), a.hooks_off.join("push"), b.hooks_off.clone()]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_names_are_plain_words() {
        for ok in ["origin", "team-remote", "up_stream.2"] {
            assert!(check_remote(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-f", "--force", ".", "..", "a/b", "a:b", "a b", "+x", "https://h/x"] {
            assert!(check_remote(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn git_path_output_that_is_not_utf8_is_refused_not_rewritten() {
        assert_eq!(split_paths(b"src/a.js\0lib/\0\0").unwrap(), ["src/a.js", "lib/"]);
        assert_eq!(split_paths("한글/파일.txt\0".as_bytes()).unwrap(), ["한글/파일.txt"]);
        assert!(split_paths(b"").unwrap().is_empty());
        // 리눅스에서 `a\xffb` 라는 저장소 폴더를 git 은 이렇게 알려 준다. 바꿔 쓰지 않고 거절한다.
        let err = split_paths(b"ok.txt\0a\xffb/\0").unwrap_err().to_string();
        assert!(err.contains("UTF-8") && err.contains(r"a\xffb/"), "{err}");
        assert!(!err.contains('\u{FFFD}'), "{err}");
        // 인덱스 항목과 diff-tree 출력도 같은 함수를 거친다.
        assert!(split_paths(b"160000 0123 0\ta\xffb\0").is_err());
        let index = parse_index(split_paths(b"100644 aaa 0\tsrc/a b.js\x00160000 bbb 0\tvendor/lib\0").unwrap());
        let seen: Vec<(&str, &str, &str)> = index.iter().map(|e| (e.mode.as_str(), e.oid.as_str(), e.path.as_str())).collect();
        assert_eq!(seen, [("100644", "aaa", "src/a b.js"), ("160000", "bbb", "vendor/lib")]);
        let raw = b":100644 160000 aaa bbb T\0x\0:000000 160000 000 ccc A\0new\0:160000 000000 ddd 000 D\0gone\0:100644 100644 e f M\0y\0";
        assert_eq!(gitlinks_added(split_paths(raw).unwrap()), ["x", "new"]);
    }

    #[test]
    fn a_commit_that_adds_or_changes_a_gitlink_is_refused() {
        let base = std::env::temp_dir().join(format!("nexusforge-repo-unit-gitlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let source = base.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let run = |dir: &Path, args: &[&str], index: Option<&Path>| {
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(dir).args(args);
            if let Some(index) = index {
                cmd.env("GIT_INDEX_FILE", index);
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&source, &["init", "-q", "-b", "main"], None);
        std::fs::write(source.join("a.txt"), "a\n").unwrap();
        run(&source, &["add", "-A"], None);
        let first = run(&source, &["-c", "user.name=t", "-c", "user.email=t@e", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "a"], None);
        let _ = first;
        let head = run(&source, &["rev-parse", "HEAD"], None);
        run(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/lib")], None);
        run(&source, &["-c", "user.name=t", "-c", "user.email=t@e", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "sub"], None);
        let run_dir = base.join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        let link = attach(&source, &run_dir, "0123456789ab").unwrap();
        let workspace = run_dir.join("workspace");
        let parent = run(&source, &["rev-parse", "HEAD"], None);

        // 트리를 직접 만든다(예전 실행의 인덱스에 남은 gitlink, 또는 확인과 스테이징 사이에 생긴 저장소).
        let tree_with = |entries: &[String]| {
            let index = base.join("tmp-index");
            let _ = std::fs::remove_file(&index);
            run(&source, &["read-tree", &parent], Some(&index));
            for info in entries {
                run(&source, &["update-index", "--add", "--cacheinfo", info], Some(&index));
            }
            run(&source, &["write-tree"], Some(&index))
        };
        let added = tree_with(&[format!("160000,{head},evil")]);
        let err = link.refuse_new_gitlinks(&workspace, &parent, &added).unwrap_err().to_string();
        assert!(err.contains("'evil'") && err.contains("gitlink"), "{err}");
        let changed = tree_with(&[format!("160000,{parent},vendor/lib")]);
        assert!(link.refuse_new_gitlinks(&workspace, &parent, &changed).is_err(), "서브모듈 커밋을 바꾸는 것도 거절한다");
        let over_file = tree_with(&[format!("160000,{head},a.txt")]);
        assert!(link.refuse_new_gitlinks(&workspace, &parent, &over_file).is_err(), "파일 자리를 gitlink 로 바꾸는 것도 거절한다");
        // 서브모듈이 그대로인 평범한 변경과, 서브모듈을 지우는 변경은 받는다.
        let blob = run(&source, &["hash-object", "-w", "a.txt"], None);
        let plain = tree_with(&[format!("100644,{blob},b.txt")]);
        link.refuse_new_gitlinks(&workspace, &parent, &plain).unwrap();
        let index = base.join("tmp-index");
        run(&source, &["read-tree", &parent], Some(&index));
        run(&source, &["update-index", "--force-remove", "vendor/lib"], Some(&index));
        let removed = run(&source, &["write-tree"], Some(&index));
        link.refuse_new_gitlinks(&workspace, &parent, &removed).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 추적하던 파일 자리의 링크(작업 폴더 자신을 가리켜 `.git` 이 보이는 것)는 저장소로 보지 않는다. 진짜 폴더는 본다.
    #[test]
    fn replaced_files_never_follow_links() {
        let workspace = std::env::temp_dir().join(format!("nexusforge-repo-unit-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(workspace.join("real")).unwrap();
        std::fs::write(workspace.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(workspace.join("real/.git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(workspace.join("plain.txt"), "x\n").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&workspace, workspace.join("cur")).is_ok() || {
            Command::new("cmd").args(["/C", "mklink", "/J"]).arg(workspace.join("cur")).arg(&workspace).output().is_ok_and(|o| o.status.success())
        };
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(".", workspace.join("cur")).is_ok();
        assert!(made, "링크(또는 디렉터리 연결)를 만들지 못했다");
        assert!(workspace.join("cur/.git").exists(), "링크를 따라가면 `.git` 이 보여야 시험이 된다");
        let entry = |path: &str| IndexEntry { mode: "100644".into(), oid: "0".repeat(40), path: path.into() };
        let index = [entry("cur"), entry("plain.txt"), entry("real")];
        assert_eq!(replaced_files(&workspace, &index), ["real"]);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    /// 고정한 명령의 뜻을 바꾸는 환경 변수는 물려주지 않는다(동작은 `tests/repo_env.rs` 가 실제 git 으로 본다).
    #[test]
    fn git_environment_that_changes_fixed_commands_is_cleared() {
        for name in [
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
            "GIT_ATTR_SOURCE",
            "GIT_ALLOW_PROTOCOL",
            "GIT_REDIRECT_STDIN",
            "GIT_REDIRECT_STDOUT",
            "GIT_REDIRECT_STDERR",
            "GIT_TRACE_REDACT",
        ] {
            assert!(GIT_ENV_CLEARED.contains(&name), "{name}");
        }
        // 소유자 자신의 설정 파일과 ssh·자격 증명 도우미는 그대로 쓴다.
        for kept in ["GIT_CONFIG_GLOBAL", "GIT_SSH_COMMAND", "GIT_ASKPASS"] {
            assert!(!GIT_ENV_CLEARED.contains(&kept), "{kept}");
        }
    }

    #[test]
    fn harden_adds_git_protection_once() {
        let mut config = HarnessConfig::default();
        harden(&mut config);
        harden(&mut config);
        assert_eq!(config.guardrails.blocked_paths, [".git"]);
        assert_eq!(config.guardrails.blocked_commands.len(), AGENT_BLOCKED_GIT.len());
        assert!(crate::guardrails::check_command(&config, "git commit -m x").is_some());
        assert!(crate::guardrails::check_command(&config, "git status").is_none());
        assert!(crate::guardrails::check_path(&config, ".git").is_some());
        assert!(crate::guardrails::check_path(&config, ".gitignore").is_none());
    }
}
