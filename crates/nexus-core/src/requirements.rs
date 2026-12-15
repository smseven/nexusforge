//! 요구사항 추적. 목표(PRD)에 ID 를 붙여 적은 요구사항마다, 그 ID 를 이름에 단 테스트가 있는지와
//! 완료 직전 검증에서 그 테스트가 통과했는지를 코드가 판정한다. 모델의 "했다"는 말은 근거로 쓰지 않는다.
//!
//! 판정 근거는 두 가지뿐이다: 작업 폴더의 테스트 파일에 ID 가 있는지, 완료 직전 훅의 출력에서
//! 그 ID 가 든 테스트 결과 줄이 통과인지 실패인지.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::HarnessConfig;
use crate::guardrails;

/// 목표에서 읽는 요구사항의 최대 개수
pub const REQUIREMENT_LIMIT: usize = 100;
/// 요구사항 하나에 근거로 싣는 테스트 파일의 최대 개수
const EVIDENCE_LIMIT: usize = 5;
/// 훑는 테스트 파일의 최대 개수와 크기
const TEST_FILE_LIMIT: usize = 400;
const TEST_FILE_BYTES: u64 = 512_000;

/// 목표에 적힌 요구사항 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    /// ID 뒤에 적힌 설명(한 줄)
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// 완료 직전 검증의 출력에 이 ID 가 든 테스트가 통과로 나왔다.
    Verified,
    /// 이 ID 가 든 테스트 파일은 있지만, 검증 출력에서 그 테스트의 결과를 확인하지 못했다.
    Covered,
    /// 검증 출력에 이 ID 가 든 테스트가 실패로 나왔다.
    Failed,
    /// 이 ID 가 든 테스트가 없다.
    Untested,
}

/// 요구사항 하나의 판정. 이벤트(`requirements.checked`)에 그대로 실린다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementItem {
    pub id: String,
    pub text: String,
    pub status: Verdict,
    /// 이 ID 가 든 테스트 파일(작업 폴더 기준 경로)
    pub tests: Vec<String>,
}

/// 줄 머리에 ID 를 두고 설명을 이어 쓴 줄: `- AC-1: 설명`, `2. REQ-12. 설명`, `**FR-3** 설명`, `| AC-4 | 설명 |`.
/// 줄 중간에 나오는 `UTF-8` 같은 낱말은 요구사항으로 보지 않는다.
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:[-*+]\s+|\d+[.)]\s+|\|\s*)?(?:\[[ xX]\]\s+)?[*_`\[(]{0,3}([A-Z][A-Z0-9]{1,7}-\d{1,4})[*_`\])]{0,3}\s*(?:[:：.)|]|-\s|—|–)\s*(.*)$")
        .unwrap()
});

/// 목표에서 요구사항을 읽는다. 같은 ID 가 여러 번 나오면 처음 것만 쓴다.
pub fn extract(goal: &str) -> Vec<Requirement> {
    let mut found: Vec<Requirement> = Vec::new();
    for line in goal.lines() {
        let Some(c) = DEFINITION.captures(line) else { continue };
        let id = c[1].to_string();
        if found.iter().any(|r| r.id == id) {
            continue;
        }
        let text: String = c[2].trim().trim_matches('|').trim().chars().take(160).collect();
        found.push(Requirement { id, text });
        if found.len() >= REQUIREMENT_LIMIT {
            break;
        }
    }
    found
}

/// `text` 에 `id` 가 온전한 낱말로 들어 있는지. `AC-1` 은 `AC-10` 이나 `XAC-1` 과 다르다.
pub fn mentions(text: &str, id: &str) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(id) {
        let start = from + at;
        let end = start + id.len();
        let before_ok = text[..start].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-'));
        let after_ok = text[end..].chars().next().is_none_or(|c| !c.is_ascii_digit());
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// 테스트 파일로 보는 경로: 폴더 이름이 test(s)·spec(s)·__tests__·e2e 이거나, 파일 이름에 테스트 표시가 있다.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let mut parts: Vec<&str> = lower.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    if parts.iter().any(|p| matches!(*p, "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e")) {
        return true;
    }
    let stem = file.split('.').next().unwrap_or_default();
    file.contains(".test.")
        || file.contains(".spec.")
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || stem.ends_with("test") && path.rsplit('/').next().is_some_and(|f| f.contains("Test"))
}

/// 작업 폴더의 테스트 파일을 읽어 (경로, 내용)으로 돌려준다. 보호 경로와 큰 파일, 글이 아닌 파일은 뺀다.
pub fn read_tests(workspace: &Path, files: &[String], config: &HarnessConfig) -> Vec<(String, String)> {
    files
        .iter()
        .filter(|f| is_test_path(f))
        .filter_map(|rel| Some((rel, guardrails::resolve(config, workspace, rel).ok()?)))
        .take(TEST_FILE_LIMIT)
        .filter_map(|(rel, path)| {
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > TEST_FILE_BYTES {
                return None;
            }
            Some((rel.clone(), std::fs::read_to_string(path).ok()?))
        })
        .collect()
}

/// 테스트 실행기 출력 한 줄이 통과인지 실패인지. 알 수 없으면 None.
/// node --test(✔/✖, ok/not ok), cargo test(... ok / ... FAILED), pytest(PASSED/FAILED [ 25%]), jest(✓/✕) 의 줄을 읽는다.
fn line_result(line: &str) -> Option<bool> {
    let lower = line.to_lowercase();
    let word = |w: &str| lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t == w);
    let head = line.trim_start();
    let head_lower = head.to_lowercase();
    let head_word = head_lower.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
    // 줄 맨 앞의 표시가 판정이다. 테스트 이름에 든 낱말("returns 400 on auth failure")이나 일반 문장("Failure handling ...")은 판정이 아니다.
    if head.starts_with(['✖', '✕', '✗']) || head_lower.starts_with("not ok") || matches!(head_word, "fail" | "failed") {
        return Some(false);
    }
    if head.starts_with(['✔', '✓']) || head_lower.starts_with("ok ") || matches!(head_word, "pass" | "passed") {
        return Some(true);
    }
    // 줄 끝의 진행률(`[ 25%]`)·소요 시간(`(1.2ms)`)을 떼고 판정 낱말을 본다.
    let mut trimmed = lower.trim_end();
    loop {
        let before = trimmed;
        if let Some(open) = trimmed.rfind('[') {
            if trimmed.ends_with(']') {
                trimmed = trimmed[..open].trim_end();
            }
        }
        if let Some(open) = trimmed.rfind('(') {
            if trimmed.ends_with(')') {
                trimmed = trimmed[..open].trim_end();
            }
        }
        if trimmed == before {
            break;
        }
    }
    let tail = trimmed.rsplit(|c: char| !c.is_ascii_alphanumeric()).find(|t| !t.is_empty()).unwrap_or("");
    match tail {
        "failed" | "fail" | "error" => return Some(false),
        "ok" | "passed" | "pass" => return Some(true),
        _ => {}
    }
    // 표시가 줄 중간에 있는 형식. 실패 표시가 있으면 실패다.
    if line.contains('✖') || line.contains('✕') || line.contains('✗') || lower.contains("not ok") {
        return Some(false);
    }
    if line.contains('✔') || line.contains('✓') {
        return Some(true);
    }
    if word("failed") || word("fail") {
        return Some(false);
    }
    if word("ok") || word("passed") || word("pass") {
        return Some(true);
    }
    None
}

/// 요구사항마다 판정한다. `suite_passed` 는 완료 직전 훅이 실제로 돌았고 모두 통과했는지다.
pub fn evaluate(requirements: &[Requirement], tests: &[(String, String)], hook_output: &str, suite_passed: bool) -> Vec<RequirementItem> {
    requirements
        .iter()
        .map(|req| {
            let evidence: Vec<String> = tests
                .iter()
                .filter(|(_, content)| mentions(content, &req.id))
                .map(|(path, _)| path.clone())
                .take(EVIDENCE_LIMIT)
                .collect();
            let results: Vec<bool> = hook_output.lines().filter(|l| mentions(l, &req.id)).filter_map(line_result).collect();
            let status = if results.iter().any(|ok| !ok) {
                Verdict::Failed
            } else if evidence.is_empty() {
                // 테스트 파일에 없는 ID 는, 출력 어딘가에 통과 줄이 보여도 근거로 치지 않는다.
                Verdict::Untested
            } else if !results.is_empty() && suite_passed {
                Verdict::Verified
            } else {
                Verdict::Covered
            };
            RequirementItem { id: req.id.clone(), text: req.text.clone(), status, tests: evidence }
        })
        .collect()
}

/// 완료 조건으로 쓸 때의 판정: 모든 요구사항이 통과로 확인됐는지.
/// 결과 줄을 내지 않는 실행기에서는, 테스트 파일에 ID 가 있고 검증 전체가 통과했으면 충족으로 본다.
pub fn all_met(items: &[RequirementItem], suite_passed: bool) -> bool {
    items.iter().all(|i| i.status == Verdict::Verified || (i.status == Verdict::Covered && suite_passed))
}

static BULLET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?(.+)$").unwrap());
static AC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bAC-(\d{1,4})\b").unwrap());

/// "인수 조건" 절의 맨 바깥 목록에서 ID 가 없는 항목에 `AC-n:` 을 붙인다. 이미 있는 ID 는 바꾸지 않고, 그 뒤 번호를 쓴다.
/// (바뀐 글, 붙인 개수)를 돌려준다. 요구사항 추적(`requirements::extract`)이 읽는 형식이다.
pub fn number_requirements(prd: &str) -> (String, usize) {
    let mut next = AC.captures_iter(prd).filter_map(|c| c[1].parse::<usize>().ok()).max().unwrap_or(0) + 1;
    let mut added = 0;
    let mut inside: Option<usize> = None;
    let mut lines: Vec<String> = Vec::new();
    for line in prd.lines() {
        let level = line.chars().take_while(|c| *c == '#').count();
        if level > 0 && line[level..].starts_with(' ') {
            let title = line.to_lowercase();
            if title.contains("인수 조건") || title.contains("인수조건") || title.contains("acceptance") {
                inside = Some(level);
            } else if inside.is_some_and(|l| level <= l) {
                inside = None;
            }
            lines.push(line.to_string());
            continue;
        }
        let text = inside.and_then(|_| BULLET.captures(line)).map(|c| c[1].to_string());
        match text {
            Some(text) if extract(line).is_empty() => {
                lines.push(format!("- AC-{next}: {text}"));
                next += 1;
                added += 1;
            }
            _ => lines.push(line.to_string()),
        }
    }
    (lines.join("\n"), added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_only_unnumbered_acceptance_bullets_and_keeps_existing_ids() {
        let prd = "### 핵심 기능\n- 목록\n### 인수 조건 예시\n- AC-2: 있는 것\n- 새 항목\n  - 세부 설명\n1. 또 하나\n### 범위 밖\n- 결제";
        let (text, added) = number_requirements(prd);
        assert_eq!(added, 2);
        assert_eq!(
            text,
            "### 핵심 기능\n- 목록\n### 인수 조건 예시\n- AC-2: 있는 것\n- AC-3: 새 항목\n  - 세부 설명\n- AC-4: 또 하나\n### 범위 밖\n- 결제"
        );
        let ids: Vec<String> = extract(&text).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["AC-2", "AC-3", "AC-4"]);
        assert_eq!(number_requirements(&text).1, 0, "두 번 눌러도 다시 붙이지 않는다");
    }

    const GOAL: &str = "장바구니 MVP\n\n## PRD\n### 인수 조건\n- AC-1: 재고보다 많이 담을 수 없다.\n- **AC-2** — 합계는 (가격 × 수량)의 합이다.\n3. AC-10. 주문 후 재고가 줄어든다\n- [ ] REQ-7) 빈 장바구니 안내\n| FR-3 | 검색 필터 |\n- AC-1: 중복 정의는 무시\n\n## Design stack\n- UTF-8 로 저장한다. ES-2022 문법, SHA-256 해시.\n- 참고: AC-2 는 서버에서 다시 계산한다.\n";

    #[test]
    fn extracts_only_requirements_defined_at_the_start_of_a_line() {
        let found = extract(GOAL);
        let ids: Vec<&str> = found.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["AC-1", "AC-2", "AC-10", "REQ-7", "FR-3"]);
        assert_eq!(found[0].text, "재고보다 많이 담을 수 없다.");
        assert_eq!(found[1].text, "합계는 (가격 × 수량)의 합이다.");
        assert_eq!(found[4].text, "검색 필터");
        assert!(extract("한 줄 목표: 슬러그 기능 추가. UTF-8 지원").is_empty());
    }

    #[test]
    fn mentions_matches_whole_ids_only() {
        assert!(mentions("test('AC-1: 재고 초과', () => {})", "AC-1"));
        assert!(mentions("AC-1", "AC-1") && mentions("(AC-1)", "AC-1") && mentions("AC-1a", "AC-1"));
        assert!(!mentions("AC-10 과 AC-11", "AC-1"));
        assert!(!mentions("XAC-1, PAC-1, X-AC-1", "AC-1"));
        assert!(mentions("AC-10, AC-1", "AC-1"));
    }

    #[test]
    fn a_verdict_is_read_from_the_marker_not_from_words_in_the_test_name() {
        // 통과한 테스트의 이름에 fail·failure·error 가 들어 있어도 통과다.
        for line in [
            "✔ AC-1: returns 400 on auth failure (1.2ms)",
            "ok 3 - AC-2 rejects a failed login",
            "test ac_3_reports_failure_reason ... ok",
            "tests/test_auth.py::test_ac_4_fail_closed PASSED",
            "tests/test_auth.py::test_ac_4_fail_closed PASSED [ 25%]",
            "  ✓ AC-5 shows an error when the request fails (12 ms)",
            "PASS src/ac6.failure.test.js",
        ] {
            assert_eq!(line_result(line), Some(true), "{line}");
        }
        for line in [
            "✖ AC-1: returns 400 on auth failure (1.2ms)",
            "not ok 3 - AC-2 passes the ok check",
            "test ac_3_is_ok ... FAILED",
            "tests/test_auth.py::test_ac_4_ok FAILED",
            "tests/test_auth.py::test_ac_4_ok FAILED [ 50%]",
            "  ✕ AC-5 passed through (12 ms)",
            "FAIL src/ac6.ok.test.js",
        ] {
            assert_eq!(line_result(line), Some(false), "{line}");
        }
        assert_eq!(line_result("AC-1 is covered in the plan"), None);
        assert_eq!(line_result("Failure handling for AC-1"), None);
        assert_eq!(line_result("Password check for AC-1"), None);
    }

    #[test]
    fn recognizes_test_paths() {
        for path in ["test/cart.test.mjs", "src/cart.spec.ts", "tests/test_cart.py", "src/__tests__/cart.js", "pkg/cart_test.go", "e2e/order.js", "src/test/java/CartTest.java", "src/CartTest.java"] {
            assert!(is_test_path(path), "{path}");
        }
        for path in ["src/cart.mjs", "docs/requirements.md", "src/latest.js", "src/contest.ts", "README.md"] {
            assert!(!is_test_path(path), "{path}");
        }
    }

    #[test]
    fn judges_each_requirement_from_test_files_and_runner_output() {
        let reqs = extract(GOAL);
        let tests = vec![
            ("test/cart.test.mjs".to_string(), "test('AC-1: 재고 초과는 담기지 않는다', () => {});\ntest('AC-2 합계', () => {});\ntest('AC-10 재고 차감', () => {});\n".to_string()),
            ("test/empty.test.mjs".to_string(), "test('REQ-7 빈 장바구니', () => {});\n".to_string()),
        ];
        let output = "✔ AC-1: 재고 초과는 담기지 않는다 (1.2ms)\n✖ AC-2 합계 (0.8ms)\nok 3 - AC-10 재고 차감\n✔ FR-3 검색 필터 (0.1ms)\nℹ tests 4\n";
        let items = evaluate(&reqs, &tests, output, false);
        let verdicts: Vec<(&str, Verdict)> = items.iter().map(|i| (i.id.as_str(), i.status)).collect();
        assert_eq!(
            verdicts,
            [
                ("AC-1", Verdict::Covered),
                ("AC-2", Verdict::Failed),
                ("AC-10", Verdict::Covered),
                ("REQ-7", Verdict::Covered),
                ("FR-3", Verdict::Untested),
            ],
            "검증 전체가 통과하지 않았으면 통과 줄이 있어도 확정하지 않는다"
        );
        assert_eq!(items[0].tests, ["test/cart.test.mjs"]);
        assert!(!all_met(&items, false));

        // 검증 전체가 통과한 경우: 통과 줄이 있으면 확정, 결과 줄이 없으면 테스트가 있다는 것까지만.
        let green = "✔ AC-1: 재고 초과는 담기지 않는다 (1.2ms)\n✔ AC-2 합계 (0.8ms)\ntest cart::ac_10 ... ok\n";
        let items = evaluate(&reqs[..4], &tests, green, true);
        let verdicts: Vec<Verdict> = items.iter().map(|i| i.status).collect();
        assert_eq!(verdicts, [Verdict::Verified, Verdict::Verified, Verdict::Covered, Verdict::Covered]);
        assert!(all_met(&items, true));
        assert!(!all_met(&evaluate(&reqs, &tests, green, true), true), "테스트가 없는 요구사항이 하나라도 있으면 미충족");

        // "not ok" 는 실패다. 모델이 출력에 적은 통과 줄만으로는(테스트 파일에 없으면) 근거가 되지 않는다.
        assert_eq!(evaluate(&reqs[..1], &tests, "not ok 1 - AC-1: 재고 초과\n", false)[0].status, Verdict::Failed);
        assert_eq!(evaluate(&reqs[4..], &tests, "✔ FR-3 검색 필터\n", true)[0].status, Verdict::Untested);
    }
}
