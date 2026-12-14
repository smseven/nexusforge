//! 가드레일: 에이전트의 도구 호출이 실행되기 전에 걸러내는 결정론적 필터.

use std::path::{Component, Path};
use std::sync::LazyLock;

use regex::Regex;

use crate::config::HarnessConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub rule: String,
    pub detail: String,
}

fn violation(rule: &str, detail: impl Into<String>) -> Option<Violation> {
    Some(Violation { rule: rule.into(), detail: detail.into() })
}

/// 읽기 전용 단계(`access: read` 역할, 리뷰 게이트)가 쓰기·부분 수정·명령 실행을 하려 할 때의 차단 사유.
/// 역할 설명(프롬프트)으로 부탁하는 것이 아니라 하네스가 막는다.
pub const READ_ONLY_RULE: &str = "read_only_role";

pub fn read_only_violation() -> Violation {
    Violation {
        rule: READ_ONLY_RULE.into(),
        detail: "이 단계의 역할은 읽기 전용이라 파일을 바꾸거나 명령을 실행할 수 없습니다".into(),
    }
}

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 명령을 잇거나 입출력 방향을 바꾸는 셸 문법. `&` 하나는 `cmd` 의 명령 구분자이자 `sh` 의 백그라운드 실행이다.
const SHELL_OPERATORS: [&str; 7] = ["&", "||", ";", "|", ">", "<", "`"];
/// 명령 안에서 다른 명령이나 변수를 펼치는 문법
const SHELL_EXPANSIONS: [&str; 2] = ["$(", "${"];
/// 허용된 `git` 명령으로도 쓸 수 없는 옵션: 설정 주입, 저장소 밖 비교, 파일로 내보내기, 외부 프로그램 실행.
const GIT_OPTIONS: [&str; 12] = [
    "-c",
    "--no-index",
    "--output",
    "--ext-diff",
    "--textconv",
    "--exec-path",
    "--git-dir",
    "--work-tree",
    "--config-env",
    "--no-pager",
    "--paginate",
    "--bare",
];

static ENV_VAR_EXPANSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$[A-Za-z_][A-Za-z0-9_]*|%[A-Za-z_][A-Za-z0-9_]*%|![A-Za-z_][A-Za-z0-9_]*!").unwrap());

/// 따옴표를 걷어 낸 낱말 목록. 가드레일 판정에만 쓰고 실행에는 쓰지 않는다.
fn words(command: &str) -> Vec<String> {
    command.split_whitespace().map(|w| w.chars().filter(|c| !matches!(c, '"' | '\'')).collect::<String>()).collect()
}

/// 셸 이스케이프(`\`, `^`)까지 걷어 낸 낱말 목록. `r\m`, `r^m`, `--\no-index`, `.e\nv` 같은 우회를 잡는다.
fn unescaped_words(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .map(|w| w.chars().filter(|c| !matches!(c, '"' | '\'' | '\\' | '^')).collect::<String>())
        .collect()
}

fn command_program(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word).trim_end_matches('.').to_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base
}

/// 단순 글롭(`*`, `?`, `[abc]`)이 소문자 대상 낱말에 맞는지 확인한다. `.en?`, `.en*`, `.en[v]` 가 `.env` 를 여는 우회를 막는다.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn rec(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => rec(&p[1..], t) || (!t.is_empty() && rec(p, &t[1..])),
            (Some('?'), Some(_)) => rec(&p[1..], &t[1..]),
            (Some('['), Some(&tc)) => {
                let Some(end) = p[1..].iter().position(|&c| c == ']') else { return false };
                let class = &p[1..=end];
                let (neg, body) = match class.first() {
                    Some('!' | '^') => (true, &class[1..]),
                    _ => (false, class),
                };
                let mut matched = false;
                let mut i = 0;
                while i < body.len() {
                    if i + 2 < body.len() && body[i + 1] == '-' {
                        if body[i] <= tc && tc <= body[i + 2] {
                            matched = true;
                        }
                        i += 3;
                    } else {
                        if body[i] == tc {
                            matched = true;
                        }
                        i += 1;
                    }
                }
                (matched != neg) && rec(&p[end + 2..], &t[1..])
            }
            (Some(&pc), Some(&tc)) if pc == tc => rec(&p[1..], &t[1..]),
            _ => false,
        }
    }
    rec(&p, &t)
}

/// 셸 명령 검사: 제어 문자 → 차단 목록 → 셸 연산자 → 보호 경로 → 허용 목록 순.
pub fn check_command(cfg: &HarnessConfig, command: &str) -> Option<Violation> {
    // 판정은 한 줄로 합친 문자열로 하지만 실행은 원문으로 한다. 줄바꿈이 있으면 둘째 줄이 검사 없이 실행된다.
    if command.chars().any(|c| c.is_control() && c != '\t') {
        return violation("shell_operator", "명령에 줄바꿈이나 제어 문자를 넣을 수 없습니다");
    }
    let norm = normalize(command);
    if norm.is_empty() {
        return violation("empty_command", "빈 명령입니다");
    }
    // 따옴표나 셸 이스케이프(`\`, `^`)로 낱말을 쪼개 차단 목록을 피하지 못하게 함께 본다.
    let raw_words = words(command);
    let clean_words = unescaped_words(command);
    let unquoted = raw_words.join(" ").to_lowercase();
    let unescaped = clean_words.join(" ").to_lowercase();
    for blocked in &cfg.guardrails.blocked_commands {
        let b = normalize(blocked);
        if !b.is_empty() && (norm.contains(&b) || unquoted.contains(&b) || unescaped.contains(&b)) {
            return violation("blocked_command", format!("차단 목록의 '{blocked}' 에 해당합니다"));
        }
    }
    if let Some(op) = SHELL_OPERATORS.iter().chain(&SHELL_EXPANSIONS).find(|op| norm.contains(**op)) {
        return violation("shell_operator", format!("셸 연산자 '{op}' 로 명령을 잇거나 방향을 바꿀 수 없습니다"));
    }
    if ENV_VAR_EXPANSION.is_match(command) {
        return violation("shell_operator", "명령에서 환경 변수를 펼칠 수 없습니다");
    }
    // 허용된 명령의 인자로 보호 경로를 넘겨 내용을 보거나 바꾸지 못하게 한다(`git diff --no-index .env x`, `.e\nv`, `.en?` 등).
    for arg in raw_words.iter().skip(1).chain(clean_words.iter().skip(1)) {
        for piece in arg.split(['=', ':']).filter(|p| !p.is_empty()) {
            if let Some(v) = protected_or_glob(cfg, piece) {
                return Some(v);
            }
        }
    }
    if clean_words.first().is_some_and(|w| command_program(w) == "git") {
        // 하위 명령(`status`, `diff` 등) 앞에 오는 `-` 옵션은 모두 전역 옵션(`-C`, `-c`, `--no-pager` 등)이다.
        if let Some(first_arg) = clean_words.get(1) {
            if first_arg.starts_with('-') {
                return violation("blocked_command", format!("git 전역 옵션 '{first_arg}' 은(는) 쓸 수 없습니다"));
            }
        }
        let bad = clean_words.iter().skip(1).find(|a| {
            let name = a.split('=').next().unwrap_or(a).to_lowercase();
            GIT_OPTIONS.contains(&name.as_str()) || (name.starts_with("-c") && !name.starts_with("--") && name.len() > 2)
        });
        if let Some(option) = bad {
            return violation("blocked_command", format!("git 옵션 '{option}' 은(는) 쓸 수 없습니다"));
        }
    }
    let allowed = &cfg.sandbox.allowed_commands;
    if !allowed.is_empty() {
        let ok = allowed.iter().map(|a| normalize(a)).any(|a| norm == a || norm.starts_with(&format!("{a} ")));
        if !ok {
            return violation("not_allowlisted", "허용 목록(sandbox.allowed_commands)에 없는 명령입니다");
        }
    }
    None
}

static SECRET_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("aws_access_key", Regex::new(r"AKIA[0-9A-Z]{16}").unwrap()),
        ("api_key", Regex::new(r"sk-[A-Za-z0-9_\-]{20,}").unwrap()),
        ("github_token", Regex::new(r"\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}|\bgithub_pat_[A-Za-z0-9_]{30,}").unwrap()),
        ("slack_token", Regex::new(r"\bxox[abprs]-[A-Za-z0-9-]{10,}").unwrap()),
        ("google_api_key", Regex::new(r"\bAIza[0-9A-Za-z_\-]{35}").unwrap()),
        ("jwt", Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}").unwrap()),
        // 접속 주소에 적힌 비밀번호: scheme://user:password@host
        ("connection_url", Regex::new(r"\b[a-z][a-z0-9+.\-]*://[^\s:/@]+:[^\s:/@${}<>]{4,}@[^\s/]+").unwrap()),
        ("private_key", Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").unwrap()),
        (
            "hardcoded_secret",
            Regex::new(r#"(?i)(api[_-]?key|secret|password|passwd|token)\s*[:=]\s*["'][^"']{8,}["']"#).unwrap(),
        ),
        // 따옴표 없이 값을 적는 .env·YAML 형식. 변수 참조(`$X`, `${X}`, `process.env.X`)와 자리 표시는 값이 아니다.
        (
            "hardcoded_secret",
            Regex::new(r"(?i)^\s*(export\s+)?[A-Za-z0-9_.\-]*(api[_-]?key|secret|password|passwd|token)[A-Za-z0-9_.\-]*\s*[:=]\s*[A-Za-z0-9+/_\-!@#%^*]{8,}\s*$").unwrap(),
        ),
    ]
});

/// (줄 번호, 패턴 이름) 목록. 줄 번호는 1부터.
pub fn scan_secrets(content: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for (i, line) in content.lines().enumerate() {
        if let Some((name, _)) = SECRET_PATTERNS.iter().find(|(_, re)| re.is_match(line)) {
            found.push((i + 1, *name));
        }
    }
    found
}

/// Windows 가 파일이 아니라 장치로 여는 이름(확장자가 붙어도 같다)
fn is_device_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.ends_with(|c: char| c.is_ascii_digit()))
}

/// 경로의 낱말들(소문자). Windows 가 무시하는 끝의 점과 공백은 떼어 낸다.
fn path_parts(rel_path: &str) -> Vec<String> {
    rel_path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .map(|part| part.trim_end_matches([' ', '.']).to_lowercase())
        .collect()
}

/// 보호 경로(`blocked_paths`)에 해당하는가. 낱말 하나짜리 규칙은 어느 깊이에서든, 여러 낱말 규칙은 이어진 낱말로 맞춘다.
fn protected(cfg: &HarnessConfig, rel_path: &str) -> Option<Violation> {
    let parts = path_parts(rel_path);
    for pattern in &cfg.guardrails.blocked_paths {
        let wanted = path_parts(pattern);
        if wanted.is_empty() || wanted.len() > parts.len() {
            continue;
        }
        let hit = parts.windows(wanted.len()).any(|window| {
            let (last, init) = wanted.split_last().expect("비어 있지 않다");
            let (tail, head) = window.split_last().expect("길이가 같다");
            head == init && (tail == last || tail.starts_with(&format!("{last}.")))
        });
        if hit {
            return violation("protected_path", format!("보호 경로 '{pattern}' 에는 접근할 수 없습니다"));
        }
    }
    None
}

/// 보호 경로 검사 + 셸 글롭(`.en?`, `.en*`, `.en[v]`)이 보호 경로와 겹치는지도 함께 확인한다.
fn protected_or_glob(cfg: &HarnessConfig, arg: &str) -> Option<Violation> {
    if let Some(v) = protected(cfg, arg) {
        return Some(v);
    }
    if !arg.contains(['*', '?', '[']) {
        return None;
    }
    let parts = path_parts(arg);
    for pattern in &cfg.guardrails.blocked_paths {
        let wanted = path_parts(pattern);
        if wanted.is_empty() || wanted.len() > parts.len() {
            continue;
        }
        let hit = parts.windows(wanted.len()).any(|window| {
            window.iter().zip(wanted.iter()).all(|(seg, target)| {
                if seg.contains(['*', '?', '[']) {
                    glob_matches(seg, target)
                } else {
                    seg == target || seg.starts_with(&format!("{target}."))
                }
            })
        });
        if hit {
            return violation("protected_path", format!("보호 경로 '{pattern}' 와 겹치는 패턴은 쓸 수 없습니다"));
        }
    }
    None
}

/// 경로 기본 검사(보호 경로 제외): 작업공간 이탈, Windows 특수 문법, 장치 이름.
fn check_rel_path(rel_path: &str) -> Option<Violation> {
    let path = Path::new(rel_path);
    let escapes = path.is_absolute()
        || rel_path.starts_with('/')
        || rel_path.starts_with('\\')
        // `C:x`, `file::$DATA`(다른 데이터 스트림) 같은 Windows 경로 문법
        || rel_path.contains(':')
        || rel_path.chars().any(char::is_control)
        || path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
    if escapes {
        return violation("path_escape", "작업공간 밖의 경로에는 접근할 수 없습니다");
    }
    // Windows 는 이름 끝의 점과 공백을 떼고 연다. `.env ` 가 `.env` 를 여는 일이 없게 한다.
    let raw: Vec<&str> = rel_path.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".").collect();
    if raw.iter().any(|part| part.ends_with([' ', '.'])) {
        return violation("path_escape", "이름이 점이나 공백으로 끝나는 경로는 쓸 수 없습니다");
    }
    if raw.iter().any(|part| is_device_name(part)) {
        return violation("path_escape", "장치 이름(CON, NUL, COM1 등)은 경로로 쓸 수 없습니다");
    }
    None
}

/// 경로 검사(읽기·쓰기 공통): 작업공간 이탈 → 보호 경로 순. 글자만 본다. 링크는 `resolve` 가 본다.
pub fn check_path(cfg: &HarnessConfig, rel_path: &str) -> Option<Violation> {
    if let Some(v) = check_rel_path(rel_path) {
        return Some(v);
    }
    protected(cfg, rel_path)
}

/// 작업 폴더 안의 실제 경로로 바꾼다(보호 경로 규칙은 보지 않는다: 체크포인트·목록 조회용).
/// 경로 중간이나 끝에 링크(심볼릭 링크, 정션)가 있거나 실제 위치가 작업 폴더 밖이면 거부한다.
pub fn resolve_within(workspace: &Path, rel_path: &str) -> Result<std::path::PathBuf, Violation> {
    if let Some(v) = check_rel_path(rel_path) {
        return Err(v);
    }
    let link = || Violation { rule: "path_escape".into(), detail: "링크를 거치는 경로에는 접근할 수 없습니다".into() };
    let mut current = workspace.to_path_buf();
    let mut deepest = current.clone();
    for part in Path::new(rel_path).components() {
        let Component::Normal(name) = part else { continue };
        current.push(name);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(link()),
            Ok(_) => deepest = current.clone(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(link()),
        }
    }
    // 링크 판정을 피해 가는 재분석 지점이 있어도, 실제 위치가 작업 폴더 밖이거나 확인할 수 없으면 거부한다.
    let root = workspace.canonicalize().map_err(|_| link())?;
    let real = deepest.canonicalize().map_err(|_| link())?;
    if !real.starts_with(&root) {
        return Err(link());
    }
    Ok(workspace.join(rel_path))
}

/// 작업 폴더 안의 실제 파일 경로로 바꾼다. 글자 검사(`check_path`)에 더해, 경로 중간이나 끝에 링크(심볼릭 링크, 정션)가
/// 있으면 거부한다. 링크는 작업 폴더 밖을 가리킬 수 있고, 하네스는 컨테이너 밖에서 파일을 읽고 쓴다.
/// 아직 없는 파일(새로 쓸 파일)은 있는 데까지만 본다.
pub fn resolve(cfg: &HarnessConfig, workspace: &Path, rel_path: &str) -> Result<std::path::PathBuf, Violation> {
    if let Some(v) = check_path(cfg, rel_path) {
        return Err(v);
    }
    let target = resolve_within(workspace, rel_path)?;
    // Windows 8.3 단축 이름(`CREDEN~1.JSO` -> `credentials.json`)처럼 실제 이름이 보호 경로인 경우도 막는다.
    if let (Ok(root), Ok(real)) = (workspace.canonicalize(), target.canonicalize()) {
        if let Ok(canon_rel) = real.strip_prefix(&root) {
            if let Some(v) = protected(cfg, &canon_rel.to_string_lossy()) {
                return Err(v);
            }
        }
    }
    Ok(target)
}

/// 파일 쓰기 검사: 경로 검사 → 시크릿 스캔 순.
pub fn check_write(cfg: &HarnessConfig, rel_path: &str, content: &str) -> Option<Violation> {
    if let Some(v) = check_path(cfg, rel_path) {
        return Some(v);
    }
    if cfg.guardrails.scan_secrets {
        if let Some((line, name)) = scan_secrets(content).first() {
            return violation("secret_detected", format!("{line}번째 줄에 시크릿으로 보이는 값이 있습니다 ({name})"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> HarnessConfig {
        HarnessConfig::parse(
            r#"
[sandbox]
allowed_commands = ["node", "npm test"]
[guardrails]
blocked_commands = ["git push -f", "rm -rf", "DROP TABLE"]
blocked_paths = [".env"]
"#,
        )
        .unwrap()
    }

    #[test]
    fn blocks_listed_commands_regardless_of_spacing_and_case() {
        assert_eq!(check_command(&cfg(), "git   push  -F origin main").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg(), "psql -c 'drop table users'").unwrap().rule, "blocked_command");
    }

    #[test]
    fn blocks_chaining_and_unlisted_commands() {
        assert_eq!(check_command(&cfg(), "node a.js && curl http://x").unwrap().rule, "shell_operator");
        assert_eq!(check_command(&cfg(), "curl http://x").unwrap().rule, "not_allowlisted");
        assert_eq!(check_command(&cfg(), "nodemon x").unwrap().rule, "not_allowlisted");
    }

    #[test]
    fn allows_listed_commands() {
        assert_eq!(check_command(&cfg(), "node --test"), None);
        assert_eq!(check_command(&cfg(), "npm test"), None);
    }

    #[test]
    fn blocks_escaping_and_protected_paths() {
        assert_eq!(check_write(&cfg(), "../outside.js", "x").unwrap().rule, "path_escape");
        assert_eq!(check_write(&cfg(), "C:\\Windows\\x.js", "x").unwrap().rule, "path_escape");
        assert_eq!(check_write(&cfg(), ".env", "A=1").unwrap().rule, "protected_path");
        assert_eq!(check_write(&cfg(), "config/.env.local", "A=1").unwrap().rule, "protected_path");
        assert_eq!(check_write(&cfg(), "src/environment.js", "x"), None);
    }

    #[test]
    fn blocks_second_lines_single_ampersand_and_redirects() {
        for command in ["node -v\ncurl http://x", "node -v\r\ncurl http://x", "node a.js & curl http://x", "node a.js < .npmrc", "node ${HOME}", "node -e \"x\"\u{0}"] {
            assert_eq!(check_command(&cfg(), command).unwrap().rule, "shell_operator", "{command:?}");
        }
        // 따옴표로 낱말을 쪼개도 차단 목록에 걸린다.
        assert_eq!(check_command(&cfg(), "node x r\"\"m -rf /").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg(), "node -e \"console.log(1 + 1)\""), None);
    }

    #[test]
    fn allowed_commands_cannot_reach_protected_paths_or_inject_git_options() {
        let mut cfg = cfg();
        cfg.sandbox.allowed_commands = vec!["node".into(), "git status".into(), "git diff".into()];
        cfg.guardrails.blocked_paths = vec![".env".into(), ".git".into()];
        assert_eq!(check_command(&cfg, "git diff --no-index .env /dev/null").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "node --env-file=.env app.js").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "node \"config/.env.local\"").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "git diff --no-index a b").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "git diff --output=x.txt").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "git diff -c core.pager=x").unwrap().rule, "blocked_command");
        // 이스케이프(`\`, `^`), 글롭, 환경 변수 펼치기, git 전역 옵션 우회
        assert_eq!(check_command(&cfg, "git diff --\\no-index a b").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "git diff --no-i^ndex a b").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "node --env-file=.e\\nv app.js").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "node --env-file=.e^nv app.js").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "git diff .en?").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "git diff .en[v]").unwrap().rule, "protected_path");
        assert_eq!(check_command(&cfg, "node $HOME").unwrap().rule, "shell_operator");
        assert_eq!(check_command(&cfg, "node %PATH%").unwrap().rule, "shell_operator");
        assert_eq!(check_command(&cfg, "node x r\\m -rf /").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "node x r^m -rf /").unwrap().rule, "blocked_command");
        let mut open_git = cfg.clone();
        open_git.sandbox.allowed_commands = vec![];
        assert_eq!(check_command(&open_git, "git --no-pager commit -m x").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&open_git, "/usr/bin/git -C . status").unwrap().rule, "blocked_command");
        assert_eq!(check_command(&cfg, "git diff src/a.js"), None);
        assert_eq!(check_command(&cfg, "node --test src/*.test.js"), None);
        assert_eq!(check_command(&cfg, "git status"), None);
        assert_eq!(check_command(&cfg, "node .gitignore"), None);
    }

    #[test]
    fn blocks_windows_path_tricks_and_multi_segment_rules() {
        let mut cfg = cfg();
        cfg.guardrails.blocked_paths = vec![".env".into(), "config/secrets".into()];
        for path in [".env::$DATA", ".env ", ".env.", "src/.ENV /x", "C:x.js", "a\u{0}b"] {
            assert_eq!(check_path(&cfg, path).unwrap().rule, "path_escape", "{path:?}");
        }
        for path in ["CON", "nul.txt", "src/COM1", "LPT9.js", "aux"] {
            assert_eq!(check_path(&cfg, path).unwrap().rule, "path_escape", "{path:?}");
        }
        assert_eq!(check_path(&cfg, "console.js"), None);
        assert_eq!(check_path(&cfg, "src/common.js"), None);
        assert_eq!(check_path(&cfg, "config/secrets").unwrap().rule, "protected_path");
        assert_eq!(check_path(&cfg, "app/Config/Secrets/db.yml").unwrap().rule, "protected_path");
        assert_eq!(check_path(&cfg, "app\\config\\secrets.json").unwrap().rule, "protected_path");
        assert_eq!(check_path(&cfg, "config/public.yml"), None);
        assert_eq!(check_path(&cfg, "secrets/config"), None);
        // 경로에 흔히 쓰는 기호는 그대로 쓸 수 있다.
        assert_eq!(check_path(&cfg, "app/(group)/[id]/$slug.tsx"), None);
    }

    #[test]
    fn resolve_refuses_links_that_leave_the_workspace() {
        let base = std::env::temp_dir().join(format!("nexus-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (workspace, outside) = (base.join("ws"), base.join("outside"));
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "비밀").unwrap();
        std::fs::write(workspace.join("src/a.js"), "x").unwrap();
        let cfg = cfg();
        assert_eq!(resolve(&cfg, &workspace, "src/a.js").unwrap(), workspace.join("src/a.js"));
        assert_eq!(resolve(&cfg, &workspace, "src/new/b.js").unwrap(), workspace.join("src/new/b.js"));
        assert_eq!(resolve(&cfg, &workspace, "../outside/secret.txt").unwrap_err().rule, "path_escape");
        assert_eq!(resolve(&cfg, &workspace, ".env").unwrap_err().rule, "protected_path");

        // 폴더 링크(Windows 에서는 권한 없이 만들 수 있는 정션)와 파일 링크
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(workspace.join("link"))
            .arg(&outside)
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&outside, workspace.join("link")).is_ok();
        assert!(linked, "링크를 만들지 못했습니다");
        assert_eq!(resolve(&cfg, &workspace, "link/secret.txt").unwrap_err().rule, "path_escape");
        assert_eq!(resolve(&cfg, &workspace, "link/new.txt").unwrap_err().rule, "path_escape");
        assert_eq!(resolve(&cfg, &workspace, "link").unwrap_err().rule, "path_escape");
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(outside.join("secret.txt"), workspace.join("src/s.txt")).unwrap();
            assert_eq!(resolve(&cfg, &workspace, "src/s.txt").unwrap_err().rule, "path_escape");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_tokens_urls_and_unquoted_env_values() {
        let hit = |text: &str| scan_secrets(text).first().map(|(_, name)| *name);
        assert_eq!(hit("GH=ghp_abcdefghijklmnopqrstuvwxyz0123456789"), Some("github_token"));
        assert_eq!(hit("slack: xoxb-1234567890-abcdefghij"), Some("slack_token"));
        assert_eq!(hit("key AIzaSyA1234567890abcdefghijklmnopqrstuvw"), Some("google_api_key"));
        assert_eq!(hit("DATABASE_URL=postgres://app:hunter2secret@db.internal:5432/app"), Some("connection_url"));
        assert_eq!(hit("PASSWORD=supersecret123"), Some("hardcoded_secret"));
        assert_eq!(hit("  db_password: supersecret123"), Some("hardcoded_secret"));
        assert_eq!(hit("export API_KEY=abcd1234efgh5678"), Some("hardcoded_secret"));
        // 값이 아닌 것: 변수 참조, 자리 표시, 주소에 비밀번호가 없는 경우
        for clean in ["PASSWORD=${DB_PASSWORD}", "password: $DB_PASSWORD", "API_KEY=", "TOKEN=<your token>", "url = https://example.com/a:b", "DATABASE_URL=postgres://localhost:5432/app", "const token = getToken();", "max_tokens: 4096"] {
            assert_eq!(hit(clean), None, "{clean}");
        }
    }

    #[test]
    fn detects_secrets_with_line_number() {
        let v = check_write(&cfg(), "src/a.js", "const a = 1;\nconst apiKey = \"abcdefgh12345678\";\n").unwrap();
        assert_eq!(v.rule, "secret_detected");
        assert!(v.detail.starts_with("2번째 줄"));
        assert_eq!(check_write(&cfg(), "src/a.js", "const apiKey = process.env.API_KEY;"), None);
    }
}
