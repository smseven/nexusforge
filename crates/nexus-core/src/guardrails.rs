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

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

const SHELL_OPERATORS: [&str; 7] = ["&&", "||", ";", "|", ">", "`", "$("];

/// 셸 명령 검사: 차단 목록 → 셸 연산자 → 허용 목록 순.
pub fn check_command(cfg: &HarnessConfig, command: &str) -> Option<Violation> {
    let norm = normalize(command);
    if norm.is_empty() {
        return violation("empty_command", "빈 명령입니다");
    }
    for blocked in &cfg.guardrails.blocked_commands {
        let b = normalize(blocked);
        if !b.is_empty() && norm.contains(&b) {
            return violation("blocked_command", format!("차단 목록의 '{blocked}' 에 해당합니다"));
        }
    }
    if let Some(op) = SHELL_OPERATORS.iter().find(|op| norm.contains(**op)) {
        return violation("shell_operator", format!("셸 연산자 '{op}' 로 명령을 잇거나 방향을 바꿀 수 없습니다"));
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
        ("private_key", Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").unwrap()),
        (
            "hardcoded_secret",
            Regex::new(r#"(?i)(api[_-]?key|secret|password|passwd|token)\s*[:=]\s*["'][^"']{8,}["']"#).unwrap(),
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

/// 경로 검사(읽기·쓰기 공통): 작업공간 이탈 → 보호 경로 순.
pub fn check_path(cfg: &HarnessConfig, rel_path: &str) -> Option<Violation> {
    let path = Path::new(rel_path);
    let escapes = path.is_absolute()
        || rel_path.starts_with('/')
        || rel_path.starts_with('\\')
        || path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
    if escapes {
        return violation("path_escape", "작업공간 밖의 경로에는 접근할 수 없습니다");
    }
    let parts: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    for pattern in &cfg.guardrails.blocked_paths {
        let p = pattern.to_lowercase();
        if parts.iter().any(|part| *part == p || part.starts_with(&format!("{p}."))) {
            return violation("protected_path", format!("보호 경로 '{pattern}' 에는 접근할 수 없습니다"));
        }
    }
    None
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
    fn detects_secrets_with_line_number() {
        let v = check_write(&cfg(), "src/a.js", "const a = 1;\nconst apiKey = \"abcdefgh12345678\";\n").unwrap();
        assert_eq!(v.rule, "secret_detected");
        assert!(v.detail.starts_with("2번째 줄"));
        assert_eq!(check_write(&cfg(), "src/a.js", "const apiKey = process.env.API_KEY;"), None);
    }
}
