//! 명령줄(`nexusforge sops|engines|run|remote`): 실행 파일을 그대로 띄워 본다.
//! 로컬 API 의 클라이언트로 돌고, 서버가 없으면 띄워 쓰고 끝나면 끄며, 사람의 승인을 대신하지 않는다.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 이 시험만 쓰는 데이터 폴더와 빈 포트
struct Place {
    data: PathBuf,
    port: u16,
}

impl Place {
    fn new(name: &str) -> Self {
        let data = std::env::temp_dir().join(format!("nexus-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Self { data, port }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nexusforge"));
        command
            .args(args)
            .env("NEXUS_ROOT", root())
            .env("NEXUS_DATA", &self.data)
            .env("PORT", self.port.to_string())
            .env("NEXUS_PACE_MS", "0")
            .env_remove("CLAUDECODE")
            // 사람이 없는 것처럼 돌린다(표준 입력이 터미널이 아니다).
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let Output { status, stdout, stderr } = self.command(args).output().unwrap();
        (status.code().unwrap_or(-1), String::from_utf8_lossy(&stdout).into_owned(), String::from_utf8_lossy(&stderr).into_owned())
    }

    fn listening(&self) -> bool {
        std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(300)).is_ok()
    }

    /// 실행 하나의 감사 로그에 남은 이벤트 종류
    fn event_types(&self) -> Vec<String> {
        let runs = self.data.join("runs");
        let run = std::fs::read_dir(&runs).unwrap().flatten().next().unwrap_or_else(|| panic!("실행 기록이 없다: {}", runs.display()));
        let audit = std::fs::read_to_string(run.path().join("audit.jsonl")).unwrap();
        audit
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .map(|event| event["type"].as_str().unwrap_or_default().to_string())
            .collect()
    }
}

#[test]
fn lists_sops_and_engines_then_leaves_no_server_behind() {
    let place = Place::new("lists");
    let (code, out, err) = place.run(&["sops"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("app-delivery") && out.contains("fullstack-feature"), "{out}");
    assert!(out.contains("뺄 수 있는 단계(--skip): code-review, test-review"), "{out}");
    assert!(!out.contains("interactive"), "대화형 SOP 는 실행할 SOP 목록에 넣지 않는다: {out}");

    let (code, out, err) = place.run(&["engines"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("claude"), "{out}");
    assert!(!place.listening(), "명령이 띄운 서버는 끝나면 꺼져야 한다");
}

/// 승인은 사람이 한다. 사람이 없으면 승인하지 않고 멈춤으로 남기며 종료 코드 3 으로 끝난다.
#[test]
fn a_run_without_a_human_stops_at_the_approval_gate() {
    let place = Place::new("approval");
    let (code, out, err) = place.run(&["run", "--sop", "fullstack-feature", "--goal", "카운터 앱"]);
    assert_eq!(code, 3, "{out}\n{err}");
    assert!(out.contains("시뮬레이션 에이전트"), "시뮬레이션임을 알려야 한다: {out}");
    assert!(out.contains("승인 요청(approve)") && out.contains("멈춤"), "{out}");
    assert!(err.contains("사람의 승인이 필요합니다") && err.contains("승인을 대신하지 않습니다"), "{err}");

    let types = place.event_types();
    assert!(types.contains(&"approval.requested".to_string()) && types.contains(&"run.stopped".to_string()), "{types:?}");
    assert!(!types.contains(&"approval.resolved".to_string()), "명령이 승인에 답하면 안 된다: {types:?}");
    assert!(!types.contains(&"run.completed".to_string()), "{types:?}");
    assert!(!place.listening());

    // 이벤트를 JSON 한 줄씩 그대로 받을 수도 있다.
    let json = Place::new("approval-json");
    let (code, out, _) = json.run(&["run", "--sop", "fullstack-feature", "--goal", "카운터 앱", "--json"]);
    assert_eq!(code, 3);
    let events: Vec<serde_json::Value> = out.lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"))).collect();
    assert_eq!(events[0]["type"], "run.started");
    assert!(events.iter().any(|e| e["type"] == "approval.requested"));
}

#[test]
fn wrong_commands_exit_with_two_and_change_nothing() {
    let place = Place::new("usage");
    for args in [
        &["run", "--sop", "no-such-sop", "--goal", "x"][..],
        &["run", "--sop", "fullstack-feature", "--goal", "x", "--yes", "true"],
        &["run", "--sop", "fullstack-feature", "--goal", "x", "--approve", "all"],
        &["run", "--sop", "fullstack-feature", "--goal", "x", "--skip", "approve"],
        &["commit"],
        &["frobnicate"],
    ] {
        let (code, out, err) = place.run(args);
        assert_eq!(code, 2, "{args:?}: {out}\n{err}");
    }
    // 원격 계정과 세션은 떠 있는 서버가 들고 있다. 서버 없이는 하지 않는다.
    let (code, _, err) = place.run(&["remote"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("서버가 떠 있지 않습니다"), "{err}");
    assert!(!place.data.join("runs").exists() || std::fs::read_dir(place.data.join("runs")).unwrap().next().is_none(), "실행이 생기면 안 된다");
    assert!(!place.listening());
}

/// 서버가 이미 떠 있으면 거기에 붙고, 명령이 끝나도 그 서버는 그대로 돈다.
#[test]
fn attaches_to_a_running_server_and_leaves_it_running() {
    let place = Place::new("attach");
    let mut server = place.command(&[]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let ready = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        place.listening()
    });
    assert!(ready, "서버가 뜨지 않았다");

    let (code, out, err) = place.run(&["sops"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("app-delivery"));
    let (code, out, err) = place.run(&["remote"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("원격 접속: 꺼짐"), "{out}");
    assert!(place.listening(), "붙어서 쓴 서버를 끄면 안 된다");
    assert!(server.try_wait().unwrap().is_none(), "서버가 끝났다");

    let _ = server.kill();
    let _ = server.wait();
}

/// 승인 게이트가 없는 SOP 는 사람 없이 끝까지 가고 종료 코드 0 이다. 완료 조건을 채우지 못하면 1 이다.
#[test]
fn a_run_without_approval_gates_finishes_with_zero_or_fails_with_one() {
    let place = Place::new("finish");
    let content = place.data.join("content");
    std::fs::create_dir_all(content.join("sops")).unwrap();
    std::fs::write(
        content.join("sops/plain.yaml"),
        r#"
id: plain
name: Plain
description: no approval gate
roles:
  - { id: builder, name: Builder, title: 구현, kind: agent }
  - { id: harness, name: Harness, title: 검증, kind: harness }
steps:
  - { id: build, role: builder, title: 구현 }
  - { id: exit, role: harness, title: 완료, gate: exit }
"#,
    )
    .unwrap();
    std::fs::write(content.join("sops/plain.sim.yaml"), "steps:\n  build:\n    attempts:\n      - - write: { path: a.txt, content: \"x\" }\n").unwrap();
    let harness = |pre_exit: &str| format!("[sandbox]\nruntime = \"host\"\nallowed_commands = [\"node\"]\n[hooks]\npre_exit = [{pre_exit}]\n[exit_criteria]\nrequire_hooks_pass = true\n");
    let run = |pre_exit: &str| {
        std::fs::write(content.join("harness.toml"), harness(pre_exit)).unwrap();
        let Output { status, stdout, stderr } = place.command(&["run", "--sop", "plain", "--goal", "목표"]).env("NEXUS_ROOT", &content).output().unwrap();
        (status.code().unwrap_or(-1), String::from_utf8_lossy(&stdout).into_owned(), String::from_utf8_lossy(&stderr).into_owned())
    };

    let (code, out, err) = run("\"node -e 0\"");
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("쓰기 a.txt") && out.contains("완료 조건: 충족") && out.trim_end().ends_with("완료"), "{out}");

    let (code, out, err) = run("\"node -e process.exit(1)\"");
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(out.contains("완료 조건: 미충족") && out.contains("실패: "), "{out}");
    assert!(!place.listening());
}
