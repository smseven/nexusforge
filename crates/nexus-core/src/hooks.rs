//! 결정론적 훅 실행기: `harness.toml` 의 검증 명령을 실제로 실행하고 결과를 압축한다.

use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::config::HarnessConfig;
use crate::model::{DiagnosticItem, HookCommandResult, HookExecutionResult, Severity};

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: u64,
    pub timed_out: bool,
}

pub(crate) fn shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.arg("/C").raw_arg(command);
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: 데스크톱 앱에서 콘솔 창이 깜빡이지 않게
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    }
}

pub(crate) async fn kill_tree(pid: Option<u32>) {
    #[cfg(windows)]
    if let Some(pid) = pid {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    #[cfg(not(windows))]
    let _ = pid;
}

/// 작업공간에서 셸 명령 하나를 제한 시간 안에 실행한다. 시간을 넘기면 하위 프로세스까지 종료한다.
pub async fn run_shell(command: &str, cwd: &Path, timeout_ms: u64) -> CommandOutput {
    let started = Instant::now();
    let elapsed = |s: Instant| s.elapsed().as_millis() as u64;
    let mut child = match shell(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return CommandOutput {
                exit_code: None,
                output: format!("명령을 시작하지 못했습니다: {e}"),
                duration_ms: elapsed(started),
                timed_out: false,
            }
        }
    };
    let pid = child.id();
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let work = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (_, _, status) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err), child.wait());
        out.extend_from_slice(&err);
        (status.ok().and_then(|s| s.code()), String::from_utf8_lossy(&out).into_owned())
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
        Ok((exit_code, output)) => CommandOutput { exit_code, output, duration_ms: elapsed(started), timed_out: false },
        Err(_) => {
            kill_tree(pid).await;
            CommandOutput {
                exit_code: None,
                output: format!("제한 시간 {timeout_ms}ms 를 넘겨 종료했습니다"),
                duration_ms: elapsed(started),
                timed_out: true,
            }
        }
    }
}

pub fn language_of(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_lowercase();
    Some(match ext.as_str() {
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "tsx" => "typescript",
        "py" => "python",
        "rs" => "rust",
        "java" | "kt" => "java",
        _ => return None,
    })
}

/// 파일에 적용할 수정 후 훅. JSX 가 든 파일(`.tsx`, `.jsx`)은 `tsx`·`jsx` 항목이 있으면 그것을,
/// 없으면 언어 항목(`typescript`·`javascript`)을 쓴다. 의존성 없이 JSX 를 검사할 수 없는 스택은
/// `tsx = []` 처럼 빈 목록으로 "검사 없음" 을 명시할 수 있다.
pub fn post_edit_for<'a>(cfg: &'a HarnessConfig, path: &str) -> &'a [String] {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    let specific = match ext.as_deref() {
        Some("tsx") => cfg.hooks.post_edit.get("tsx"),
        Some("jsx") => cfg.hooks.post_edit.get("jsx"),
        _ => None,
    };
    specific
        .or_else(|| language_of(path).and_then(|lang| cfg.hooks.post_edit.get(lang)))
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

static LOCATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<f>(?:[A-Za-z]:)?[^:\s][^:]*\.[A-Za-z]{1,5}):(?P<l>\d+)(?::\d+)?:?\s*(?P<m>.*)$").unwrap()
});
static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\w*Error|error)\b.*$").unwrap());

/// 도구 출력에서 "파일:줄" 위치와 오류 메시지만 뽑아낸다. 못 찾으면 출력 끝부분을 한 건으로 담는다.
pub fn parse_diagnostics(output: &str, workspace: &Path) -> Vec<DiagnosticItem> {
    let lines: Vec<&str> = output.lines().collect();
    let ws = workspace.to_string_lossy().replace('\\', "/");
    let mut items: Vec<DiagnosticItem> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(c) = LOCATION.captures(line) else { continue };
        let mut file = c["f"].replace('\\', "/");
        if let Some(rel) = file.strip_prefix(&ws) {
            file = rel.trim_start_matches('/').to_string();
        }
        let mut message = c["m"].trim().to_string();
        if message.is_empty() {
            message = lines[i + 1..]
                .iter()
                .find(|l| ERROR_LINE.is_match(l))
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| "오류".into());
        }
        let line_no: u32 = c["l"].parse().unwrap_or(0);
        if !items.iter().any(|d| d.file_path == file && d.line == line_no) {
            items.push(DiagnosticItem { file_path: file, line: line_no, severity: Severity::Error, message, rule_id: None });
        }
        if items.len() >= 20 {
            break;
        }
    }
    if items.is_empty() {
        let tail: Vec<&str> = lines.iter().rev().filter(|l| !l.trim().is_empty()).take(6).copied().collect();
        let message = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        items.push(DiagnosticItem {
            file_path: String::new(),
            line: 0,
            severity: Severity::Error,
            message: if message.is_empty() { "명령이 실패했습니다".into() } else { message },
            rule_id: None,
        });
    }
    items
}

pub struct HookRun {
    pub result: HookExecutionResult,
    /// 실행한 명령들의 출력을 이어 붙인 것 (커버리지 추출 등에 쓴다)
    pub output: String,
}

async fn run_commands(cfg: &HarnessConfig, commands: Vec<String>, step_id: &str, workspace: &Path) -> HookRun {
    let started = Instant::now();
    let mut results = Vec::new();
    let mut diagnostics = Vec::new();
    let mut output = String::new();
    let mut passed = true;
    for command in commands {
        let out = crate::sandbox::exec(cfg, &command, workspace).await;
        let ok = out.exit_code == Some(0);
        if !ok {
            passed = false;
            diagnostics.extend(parse_diagnostics(&out.output, crate::sandbox::workspace_prefix(cfg, workspace)));
        }
        output.push_str(&out.output);
        output.push('\n');
        results.push(HookCommandResult {
            command,
            exit_code: out.exit_code,
            duration_ms: out.duration_ms,
            timed_out: out.timed_out,
        });
        if !ok {
            break; // 빠른 검증이 실패하면 뒤 단계는 돌리지 않는다
        }
    }
    HookRun {
        result: HookExecutionResult {
            step_id: step_id.to_string(),
            passed,
            duration_ms: started.elapsed().as_millis() as u64,
            diagnostics,
            exit_criteria_met: false,
            checkpoint_hash: String::new(),
            commands: results,
        },
        output,
    }
}

/// 수정된 파일마다 언어에 맞는 post_edit 훅을 실행한다.
pub async fn run_post_edit(cfg: &HarnessConfig, step_id: &str, workspace: &Path, files: &[String]) -> HookRun {
    let mut commands: Vec<String> = Vec::new();
    for file in files {
        for template in post_edit_for(cfg, file) {
            let command = template.replace("{file}", file);
            if !commands.contains(&command) {
                commands.push(command);
            }
        }
    }
    run_commands(cfg, commands, step_id, workspace).await
}

pub async fn run_pre_exit(cfg: &HarnessConfig, step_id: &str, workspace: &Path) -> HookRun {
    run_commands(cfg, cfg.hooks.pre_exit.clone(), step_id, workspace).await
}

/// pre_exit 출력에서 커버리지(%)를 읽는다.
pub fn extract_coverage(cfg: &HarnessConfig, output: &str) -> Option<f64> {
    let re = Regex::new(&cfg.exit_criteria.coverage_regex).ok()?;
    re.captures_iter(output).last()?.get(1)?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsx_files_use_their_own_hooks_and_fall_back_to_the_language() {
        let mut cfg = HarnessConfig::default();
        cfg.hooks.post_edit.insert("typescript".into(), vec!["node --check {file}".into()]);
        assert_eq!(post_edit_for(&cfg, "src/a.ts"), ["node --check {file}"]);
        assert_eq!(post_edit_for(&cfg, "src/App.tsx"), ["node --check {file}"]);
        cfg.hooks.post_edit.insert("tsx".into(), vec![]);
        assert!(post_edit_for(&cfg, "src/App.TSX").is_empty());
        assert_eq!(post_edit_for(&cfg, "src/a.ts"), ["node --check {file}"]);
        assert!(post_edit_for(&cfg, "README.md").is_empty());
    }

    #[test]
    fn parses_node_syntax_error_location() {
        let out = "D:\\ws\\run1\\src\\slugify.js:5\n  return text.toLowerCase(\n\nSyntaxError: missing ) after argument list\n    at wrapSafe (node:internal)\n";
        let d = parse_diagnostics(out, Path::new("D:\\ws\\run1"));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].file_path, "src/slugify.js");
        assert_eq!(d[0].line, 5);
        assert_eq!(d[0].message, "SyntaxError: missing ) after argument list");
    }

    #[test]
    fn parses_inline_messages() {
        let d = parse_diagnostics("src/a.ts:12:5: error TS2322: Type 'x'", Path::new("/ws"));
        assert_eq!((d[0].file_path.as_str(), d[0].line), ("src/a.ts", 12));
        assert_eq!(d[0].message, "error TS2322: Type 'x'");
    }

    #[test]
    fn falls_back_to_output_tail() {
        let d = parse_diagnostics("not ok 1 - slug\nfail 1\n", Path::new("/ws"));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].line, 0);
        assert!(d[0].message.contains("fail 1"));
    }

    #[test]
    fn extracts_coverage_percentage() {
        let cfg = HarnessConfig::default();
        assert_eq!(extract_coverage(&cfg, "# all files      |  92.31 |    80.00 |"), Some(92.31));
        assert_eq!(extract_coverage(&cfg, "no coverage here"), None);
    }

    #[tokio::test]
    async fn run_shell_reports_exit_code_and_timeout() {
        let dir = std::env::temp_dir();
        let ok = run_shell("node -e \"process.exit(3)\"", &dir, 20_000).await;
        assert_eq!(ok.exit_code, Some(3));
        let slow = run_shell("node -e \"setTimeout(()=>{}, 20000)\"", &dir, 500).await;
        assert!(slow.timed_out);
        assert!(slow.duration_ms < 10_000);
    }
}
