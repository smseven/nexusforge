//! 작업 폴더 내용 검색. 에이전트의 `search` 행동을 하네스가 대신 수행한다(엔진의 도구는 켜지 않는다).
//! 읽기 전용이다. 작업 폴더의 파일 목록에 있는 파일만 보고, 하네스의 보호 경로는 읽지 않는다.

use std::path::Path;

use anyhow::{bail, Result};
use regex::{Regex, RegexBuilder};

use crate::config::HarnessConfig;
use crate::guardrails;

/// 질의의 최대 길이(문자)
pub const QUERY_LIMIT: usize = 200;
/// 돌려주는 일치 줄의 최대 개수
pub const HIT_LIMIT: usize = 60;
/// 파일 하나에서 돌려주는 일치 줄의 최대 개수. 한 파일이 결과를 다 차지하지 않게 한다.
pub const HITS_PER_FILE: usize = 8;
/// 일치한 줄을 보여 줄 때의 최대 길이(문자)
const LINE_LIMIT: usize = 200;
/// 이보다 큰 파일은 찾지 않는다(생성물, 데이터 파일).
const FILE_BYTES_LIMIT: u64 = 1_000_000;
/// 한 번의 검색에서 읽는 양의 한도. 넘으면 거기서 멈추고 그 사실을 알린다.
const TOTAL_BYTES_LIMIT: u64 = 64_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    /// 줄 번호(1부터)
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// 앞에서 `HIT_LIMIT` 개까지의 일치 줄(경로순, 줄 번호순)
    pub hits: Vec<Hit>,
    /// 일치한 줄의 전체 개수
    pub total: usize,
    /// 일치한 줄이 있는 파일 수
    pub files: usize,
    /// 내용을 읽어 본 파일 수
    pub searched: usize,
    /// 읽는 양의 한도에 걸려 끝까지 찾지 못했는지
    pub incomplete: bool,
}

/// 질의를 정규식으로 만든다. `regex` 가 아니면 글자 그대로 찾는다.
/// 질의에 대문자가 없으면 대소문자를 가리지 않는다.
pub fn pattern(query: &str, regex: bool) -> Result<Regex> {
    if query.trim().is_empty() {
        bail!("query is empty");
    }
    if query.chars().count() > QUERY_LIMIT {
        bail!("query is longer than {QUERY_LIMIT} characters");
    }
    let source = if regex { query.to_string() } else { regex::escape(query) };
    let ignore_case = !query.chars().any(char::is_uppercase);
    RegexBuilder::new(&source)
        .case_insensitive(ignore_case)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| anyhow::anyhow!("invalid regular expression: {}", e.to_string().lines().last().unwrap_or_default().trim()))
}

fn clip_line(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() <= LINE_LIMIT {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(LINE_LIMIT).collect::<String>())
    }
}

/// `files`(작업 폴더 기준 상대 경로, `/` 구분) 가운데 `scope` 아래의 파일에서 `pattern` 과 일치하는 줄을 찾는다.
/// `scope` 는 폴더나 파일 하나이고, 비어 있으면 작업 폴더 전체다.
/// 보호 경로, 너무 큰 파일, 글이 아닌 파일(UTF-8 이 아니거나 NUL 이 든 파일)은 건너뛴다.
pub fn search(workspace: &Path, files: &[String], config: &HarnessConfig, pattern: &Regex, scope: &str) -> Outcome {
    let scope = scope.trim().trim_start_matches("./").trim_end_matches('/');
    let scope = if scope == "." { "" } else { scope };
    let folder = format!("{scope}/");
    let mut targets: Vec<&String> = files
        .iter()
        .filter(|f| scope.is_empty() || f.as_str() == scope || f.starts_with(&folder))
        .collect();
    targets.sort();

    let mut outcome = Outcome::default();
    let mut read_bytes = 0u64;
    for rel in targets {
        // 보호 경로와 링크를 거치는 파일은 읽지 않는다.
        let Ok(path) = guardrails::resolve(config, workspace, rel) else { continue };
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > FILE_BYTES_LIMIT {
            continue;
        }
        if read_bytes + meta.len() > TOTAL_BYTES_LIMIT {
            outcome.incomplete = true;
            break;
        }
        read_bytes += meta.len();
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else { continue };
        outcome.searched += 1;
        let mut in_file = 0usize;
        for (i, line) in text.lines().enumerate() {
            if !pattern.is_match(line) {
                continue;
            }
            in_file += 1;
            outcome.total += 1;
            if in_file <= HITS_PER_FILE && outcome.hits.len() < HIT_LIMIT {
                outcome.hits.push(Hit { path: rel.clone(), line: i + 1, text: clip_line(line) });
            }
        }
        if in_file > 0 {
            outcome.files += 1;
        }
    }
    outcome
}

impl Outcome {
    /// 에이전트에게 돌려주는 글: `경로:줄: 내용` 줄들과, 몇 개 가운데 몇 개를 보여 줬는지.
    pub fn render(&self) -> String {
        if self.total == 0 {
            return format!(
                "no matches ({} files searched{})",
                self.searched,
                if self.incomplete { "; stopped early at the size limit, narrow \"path\"" } else { "" }
            );
        }
        let mut lines: Vec<String> = self.hits.iter().map(|h| format!("{}:{}: {}", h.path, h.line, h.text)).collect();
        lines.push(if self.hits.len() < self.total {
            format!(
                "(showing {} of {} matching lines in {} files; at most {HITS_PER_FILE} per file. Narrow the query or add \"path\" to see the rest.)",
                self.hits.len(),
                self.total,
                self.files
            )
        } else {
            format!("({} matching lines in {} files; {} files searched)", self.total, self.files, self.searched)
        });
        if self.incomplete {
            lines.push("(stopped early at the size limit: not every file was searched. Add \"path\" to search a smaller folder.)".into());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(name: &str, files: &[(&str, &[u8])]) -> (std::path::PathBuf, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("nexusforge-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut listed = Vec::new();
        for (rel, content) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
            listed.push(rel.to_string());
        }
        (dir, listed)
    }

    fn config() -> HarnessConfig {
        HarnessConfig::parse("[guardrails]\nblocked_paths = [\".env\", \"secrets\"]\n").unwrap()
    }

    fn found(outcome: &Outcome) -> Vec<String> {
        outcome.hits.iter().map(|h| format!("{}:{}", h.path, h.line)).collect()
    }

    #[test]
    fn finds_literal_text_with_smart_case_and_reports_lines() {
        let (dir, files) = workspace(
            "literal",
            &[
                ("src/user.rs", b"pub struct User;\nfn load_user() {}\n// user.name (a.b)\n"),
                ("src/order.rs", b"use crate::user::User;\nfn total() {}\n"),
                ("README.md", b"# Users\n"),
            ],
        );
        let lower = search(&dir, &files, &config(), &pattern("user", false).unwrap(), "");
        assert_eq!(found(&lower), ["README.md:1", "src/order.rs:1", "src/user.rs:1", "src/user.rs:2", "src/user.rs:3"]);
        assert_eq!((lower.total, lower.files, lower.searched), (5, 3, 3));
        // 대문자가 있으면 대소문자를 가린다.
        let upper = search(&dir, &files, &config(), &pattern("User;", false).unwrap(), "");
        assert_eq!(found(&upper), ["src/order.rs:1", "src/user.rs:1"]);
        // 글자 그대로 찾는다: 정규식 기호는 뜻이 없다.
        assert_eq!(found(&search(&dir, &files, &config(), &pattern("(a.b)", false).unwrap(), "")), ["src/user.rs:3"]);
        assert_eq!(search(&dir, &files, &config(), &pattern("a.b.c", false).unwrap(), "").total, 0);
        // 정규식으로 찾기
        let re = search(&dir, &files, &config(), &pattern(r"^fn \w+\(", true).unwrap(), "");
        assert_eq!(found(&re), ["src/order.rs:2", "src/user.rs:2"]);
        assert!(re.render().ends_with("(2 matching lines in 2 files; 3 files searched)"));
        assert!(re.render().starts_with("src/order.rs:2: fn total() {}\n"));
    }

    #[test]
    fn scope_limits_the_search_to_a_folder_or_a_file() {
        let (dir, files) = workspace("scope", &[("src/a.js", b"token\n"), ("src/deep/b.js", b"token\n"), ("srcx/c.js", b"token\n"), ("d.js", b"token\n")]);
        let p = pattern("token", false).unwrap();
        assert_eq!(found(&search(&dir, &files, &config(), &p, "src")), ["src/a.js:1", "src/deep/b.js:1"]);
        assert_eq!(found(&search(&dir, &files, &config(), &p, "./src/deep/")), ["src/deep/b.js:1"]);
        assert_eq!(found(&search(&dir, &files, &config(), &p, "d.js")), ["d.js:1"]);
        assert_eq!(search(&dir, &files, &config(), &p, ".").total, 4);
        let none = search(&dir, &files, &config(), &p, "missing");
        assert_eq!((none.total, none.searched), (0, 0));
        assert_eq!(none.render(), "no matches (0 files searched)");
    }

    #[test]
    fn skips_protected_binary_and_unlisted_files() {
        let (dir, mut files) = workspace(
            "skip",
            &[
                ("app.js", b"const key = process.env.KEY;\n"),
                (".env", b"KEY=abc\n"),
                ("config/.env.local", b"KEY=abc\n"),
                ("secrets/key.txt", b"KEY=abc\n"),
                ("image.bin", b"KEY\0\0\0"),
                ("latin1.txt", b"KEY \xff\xfe\n"),
                ("node_modules/dep/index.js", b"KEY\n"),
            ],
        );
        // 파일 목록에 없는 파일(무시되는 폴더)은 보지 않는다.
        files.retain(|f| !f.starts_with("node_modules/"));
        let outcome = search(&dir, &files, &config(), &pattern("KEY", false).unwrap(), "");
        assert_eq!(found(&outcome), ["app.js:1"]);
        assert_eq!(outcome.searched, 1, "보호 경로와 글이 아닌 파일은 읽지 않는다");
        // 보호 경로를 직접 가리켜도 읽지 않는다.
        assert_eq!(search(&dir, &files, &config(), &pattern("KEY", false).unwrap(), "secrets").searched, 0);
    }

    #[test]
    fn limits_hits_per_file_and_in_total_but_counts_everything() {
        let many: String = (0..30).map(|i| format!("needle {i}\n")).collect();
        let owned: Vec<(String, Vec<u8>)> = (0..10).map(|i| (format!("f{i:02}.txt"), many.clone().into_bytes())).collect();
        let files: Vec<(&str, &[u8])> = owned.iter().map(|(n, c)| (n.as_str(), c.as_slice())).collect();
        let (dir, listed) = workspace("limits", &files);
        let outcome = search(&dir, &listed, &config(), &pattern("needle", false).unwrap(), "");
        assert_eq!((outcome.total, outcome.files), (300, 10));
        assert_eq!(outcome.hits.len(), HIT_LIMIT);
        assert_eq!(outcome.hits.iter().filter(|h| h.path == "f00.txt").count(), HITS_PER_FILE);
        assert!(outcome.hits.iter().any(|h| h.path == "f07.txt"), "한 파일이 결과를 다 차지하지 않는다");
        assert!(outcome.render().contains("(showing 60 of 300 matching lines in 10 files"));

        let long = format!("{}needle\n", "x".repeat(500));
        let (dir, listed) = workspace("long-line", &[("long.txt", long.as_bytes())]);
        let hit = &search(&dir, &listed, &config(), &pattern("needle", false).unwrap(), "").hits[0];
        assert_eq!(hit.text.chars().count(), LINE_LIMIT + 1, "긴 줄은 잘라서 보여 준다");
    }

    #[test]
    fn rejects_empty_overlong_and_invalid_queries() {
        assert!(pattern("  ", false).is_err());
        assert!(pattern(&"a".repeat(QUERY_LIMIT + 1), false).is_err());
        assert!(pattern("(unclosed", true).unwrap_err().to_string().contains("invalid regular expression"));
        assert!(pattern("(unclosed", false).is_ok(), "글자 그대로 찾을 때는 정규식 기호를 따지지 않는다");
    }
}
