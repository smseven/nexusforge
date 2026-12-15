//! 체크포인트 되돌리기, 완료한 SOP 를 대화로 이어 가기, 승인 재검토 자료, 목표에 붙인 자료, 단계별 반복 한도,
//! 다시 쓰는 샌드박스 컨테이너.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::attachments::Store;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::{Engine, Run};
use nexus_core::engines::ChatModel;
use nexus_core::model::{EventBody, RunEvent, RunStatus, Sop};
use nexus_core::provider::LlmProvider;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::parse_sop;
use nexus_core::{history, review};

struct Scripted {
    replies: Mutex<VecDeque<String>>,
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatModel for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }
    async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        self.replies.lock().unwrap().pop_front().ok_or_else(|| anyhow::anyhow!("no reply"))
    }
}

fn model(replies: &[&str]) -> Arc<Scripted> {
    Arc::new(Scripted { replies: Mutex::new(replies.iter().map(|s| s.to_string()).collect()), prompts: Mutex::new(Vec::new()) })
}

fn write(path: &str, content: &str, done: bool) -> String {
    serde_json::json!({ "actions": [{ "type": "write", "path": path, "content": content }], "done": done }).to_string()
}

fn data(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexus-roadmap-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn host() -> HarnessConfig {
    HarnessConfig::parse("[sandbox]\nruntime = 'host'\n[exit_criteria]\nmax_self_heal_retries = 3\n").unwrap()
}

fn engine(model: Arc<Scripted>) -> Engine {
    Engine {
        harness_name: "test".into(),
        config: host(),
        skills: SkillRegistry::default(),
        provider: Arc::new(LlmProvider(model)),
        pace_ms: 0,
    }
}

fn sop() -> Sop {
    parse_sop(
        r#"
id: s
name: S
description: d
roles:
  - { id: dev, name: Dev, title: t, kind: agent }
  - { id: human, name: Human, title: t, kind: human }
  - { id: harness, name: Harness, title: t, kind: harness }
steps:
  - { id: design, role: dev, title: 설계 }
  - { id: approve, role: human, title: 승인, gate: approval, goal: "docs/design.md 를 확인하세요" }
  - { id: build, role: dev, title: 구현, max_iterations: 2 }
"#,
    )
    .unwrap()
}

fn chat_sop() -> Sop {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    nexus_core::sop::load_sops(&root).unwrap().into_iter().find(|s| s.interactive).unwrap()
}

async fn until(run: &Run, done: impl Fn(&[RunEvent]) -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done(&run.events()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("기다리던 이벤트가 오지 않았다: {:#?}", run.events()));
}

fn asked(events: &[RunEvent]) -> usize {
    events.iter().filter(|e| matches!(e.body, EventBody::ApprovalRequested { .. })).count()
}

fn checkpoint(run: &Run, step: &str) -> u64 {
    run.events()
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::CheckpointSaved { step_id, safety: false, .. } if step_id == step => Some(e.seq),
            _ => None,
        })
        .unwrap()
}

fn read(run: &Run, rel: &str) -> Option<String> {
    std::fs::read_to_string(run.workspace().join(rel)).ok()
}

#[tokio::test]
async fn restoring_a_checkpoint_brings_files_back_and_resumes_after_that_step() {
    let data = data("restore");
    let model = model(&[
        &write("docs/design.md", "v1", true),
        &write("app.txt", "built", true),
        // 되돌린 뒤 다시 하는 구현
        &write("app.txt", "rebuilt", true),
    ]);
    let engine = Arc::new(engine(model.clone()));
    let run = Run::new("s", &data).unwrap();
    let task = tokio::spawn({
        let (engine, run) = (engine.clone(), run.clone());
        async move { engine.execute(run, sop(), "목표".into()).await }
    });
    until(&run, |e| asked(e) == 1).await;
    assert!(run.reserve().is_none(), "진행 중인 실행은 잡을 수 없다");
    run.resolve_approval("approve", true);
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);

    // 에이전트나 사람이 작업 폴더를 망가뜨렸다.
    std::fs::write(run.workspace().join("docs/design.md"), "망가짐").unwrap();
    std::fs::create_dir_all(run.workspace().join("junk/deep")).unwrap();
    std::fs::write(run.workspace().join("junk/deep/x.txt"), "x").unwrap();

    let seq = checkpoint(&run, "design");
    assert!(run.reserve().is_some());
    run.restore_checkpoint(seq).unwrap();
    assert_eq!(read(&run, "docs/design.md").as_deref(), Some("v1"));
    assert!(read(&run, "app.txt").is_none() && !run.workspace().join("junk").exists(), "뒤에 생긴 파일과 빈 폴더는 사라진다");
    assert_eq!(run.status(), RunStatus::Stopped);
    assert_eq!(history::summarize(&run.id, run.dir()).unwrap().status, "stopped");

    // 다시 열어도(서버 재시작) 같은 곳에서 이어 간다: 설계 다음인 승인부터.
    let run = Run::open(&data, &run.id).unwrap();
    assert_eq!(run.status(), RunStatus::Stopped);
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(from, 1);
    let before = asked(&run.events());
    let task = tokio::spawn({
        let (engine, run) = (engine.clone(), run.clone());
        async move { engine.resume(run, sop(), "목표".into(), from).await }
    });
    until(&run, |e| asked(e) == before + 1).await;
    run.resolve_approval("approve", true);
    task.await.unwrap();
    assert_eq!(read(&run, "app.txt").as_deref(), Some("rebuilt"));
    let last = model.prompts.lock().unwrap().last().unwrap().clone();
    assert!(!last.contains("You already completed this step once"), "되돌린 구간의 완료는 없던 일이다");

    // 되돌리기 직전의 상태도 남아 있어, 되돌린 것을 무를 수 있다.
    let safety = run
        .events()
        .iter()
        .find_map(|e| matches!(e.body, EventBody::CheckpointSaved { safety: true, .. }).then_some(e.seq))
        .unwrap();
    run.reserve().unwrap();
    run.restore_checkpoint(safety).unwrap();
    assert_eq!(read(&run, "docs/design.md").as_deref(), Some("망가짐"));
    assert_eq!(read(&run, "junk/deep/x.txt").as_deref(), Some("x"));
    assert!(run.prepare_resume(&sop()).is_err(), "모든 단계를 끝낸 시점으로 돌아왔다");
}

#[tokio::test]
async fn a_damaged_or_unknown_checkpoint_changes_nothing() {
    let data = data("damaged");
    let run = Run::new("s", &data).unwrap();
    std::fs::write(run.workspace().join("a.txt"), "1").unwrap();
    run.save_checkpoint("t1", "harness", false).unwrap();
    std::fs::write(run.workspace().join("a.txt"), "2").unwrap();
    let seq = checkpoint(&run, "t1");
    assert!(run.restore_checkpoint(999).is_err());
    std::fs::write(run.dir().join("checkpoints/t1-1/a.txt"), "바뀐 사본").unwrap();
    let count = run.events().len();
    assert!(run.restore_checkpoint(seq).unwrap_err().to_string().contains("다릅니다"));
    assert_eq!(read(&run, "a.txt").as_deref(), Some("2"));
    assert_eq!(run.events().len(), count);

    // 같은 단계를 다시 해도 앞선 사본을 덮지 않는다.
    run.save_checkpoint("t1", "harness", false).unwrap();
    assert!(run.dir().join("checkpoints/t1-2/a.txt").is_file());
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_repository_run_restores_edits_deletions_and_new_files_without_touching_the_source() {
    let base = data("repo");
    let source = base.join("src");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "T"), ("user.email", "t@example.invalid"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
        git(&source, &["config", key, value]);
    }
    std::fs::write(source.join("keep.txt"), "keep\n").unwrap();
    std::fs::write(source.join("edit.txt"), "one\n").unwrap();
    std::fs::write(source.join(".gitignore"), "ignored/\n").unwrap();
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "first"]);

    let run = Run::with_repo("interactive", &base.join("data"), &source).unwrap();
    let ws = run.workspace();
    std::fs::write(ws.join("edit.txt"), "two\n").unwrap();
    std::fs::remove_file(ws.join("keep.txt")).unwrap();
    run.save_checkpoint("t1", "harness", false).unwrap();
    let seq = checkpoint(&run, "t1");

    std::fs::write(ws.join("edit.txt"), "three\n").unwrap();
    std::fs::write(ws.join("keep.txt"), "back\n").unwrap();
    std::fs::write(ws.join("new.txt"), "new\n").unwrap();
    std::fs::create_dir_all(ws.join("ignored")).unwrap();
    std::fs::write(ws.join("ignored/cache"), "c").unwrap();
    run.restore_checkpoint(seq).unwrap();
    assert_eq!(std::fs::read_to_string(ws.join("edit.txt")).unwrap(), "two\n");
    assert!(!ws.join("keep.txt").exists(), "체크포인트에서 지워져 있던 파일은 다시 지워진다");
    assert!(!ws.join("new.txt").exists());
    assert!(ws.join("ignored/cache").is_file(), "무시되는 파일은 건드리지 않는다");
    assert_eq!(git(&source, &["status", "--porcelain"]), "");
    assert_eq!(git(&source, &["branch", "--list"]), "* main");
    assert_eq!(std::fs::read_to_string(source.join("edit.txt")).unwrap(), "one\n");
}

#[tokio::test]
async fn a_rejected_approval_comes_back_with_files_to_open_and_what_changed() {
    let data = data("review");
    let model = model(&[&write("docs/design.md", "첫 설계\n", true), &write("docs/design.md", "고친 설계\n", true)]);
    let engine = Arc::new(engine(model));
    let run = Run::new("s", &data).unwrap();
    let start = |from: Option<usize>| {
        let (engine, run) = (engine.clone(), run.clone());
        tokio::spawn(async move {
            match from {
                None => engine.execute(run, sop(), "목표".into()).await,
                Some(from) => engine.resume(run, sop(), "목표".into(), from).await,
            }
        })
    };
    let first = start(None);
    until(&run, |e| asked(e) == 1).await;
    let seen = review::review(&run, &sop()).unwrap().unwrap();
    assert_eq!(seen.files.len(), 1);
    assert!(seen.files[0].named && seen.files[0].path == "docs/design.md");
    assert!(seen.rework.is_none(), "처음 요청에는 비교할 것이 없다");
    run.resolve_approval_with("approve", false, Some("범위가 넓다".into()));
    first.await.unwrap();
    assert!(review::review(&run, &sop()).unwrap().is_none(), "대기 중인 승인이 없다");

    let from = run.prepare_resume(&sop()).unwrap();
    let second = start(Some(from));
    until(&run, |e| asked(e) == 2).await;
    let rework = review::review(&run, &sop()).unwrap().unwrap().rework.unwrap();
    assert_eq!(rework.reason.as_deref(), Some("범위가 넓다"));
    assert!(rework.diff.contains("-첫 설계") && rework.diff.contains("+고친 설계"), "{}", rework.diff);
    run.request_stop();
    second.await.unwrap();
}

#[tokio::test]
async fn goal_attachments_reach_every_step_and_a_step_may_set_its_own_limit() {
    let data = data("attach");
    let read_only = r#"{"actions":[{"type":"read","path":"docs/design.md"}],"done":false}"#;
    let model = model(&[&write("docs/design.md", "v1", true), read_only, read_only, read_only]);
    let engine = engine(model.clone());
    let run = Run::new("s", &data).unwrap();
    let saved = Store::new(run.dir()).save("기획.md", "# 기획\n버튼은 파란색\n".as_bytes()).unwrap();
    let task = tokio::spawn({
        let run = run.clone();
        async move { engine.execute_with(run, sop(), "목표".into(), vec![saved]).await }
    });
    until(&run, |e| asked(e) == 1).await;
    run.resolve_approval("approve", true);
    task.await.unwrap();
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3, "구현 단계는 max_iterations 2 에서 멈춘다");
    assert!(prompts.iter().all(|p| p.contains("버튼은 파란색")), "모든 단계의 에이전트가 자료를 본다");
    let events = run.events();
    let EventBody::RunFailed { reason } = &events.last().unwrap().body else { panic!("실패해야 한다") };
    assert!(reason.contains("2번") && reason.contains("max_iterations"), "{reason}");
    let started: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::EngineStarted { step_id, iteration, max_iterations, .. } if step_id == "build" => Some((*iteration, *max_iterations)),
            _ => None,
        })
        .collect();
    assert_eq!(started, [(1, 2), (2, 2)]);
    // 자료의 내용은 기록에 싣지 않는다.
    assert!(!std::fs::read_to_string(run.audit_path()).unwrap().contains("버튼은 파란색"));
}

#[tokio::test]
async fn a_finished_sop_continues_as_a_chat_in_the_same_workspace() {
    let data = data("continue");
    let first = model(&[&write("docs/design.md", "v1", true), &write("app.txt", "built", true)]);
    let run = Run::new("s", &data).unwrap();
    let task = tokio::spawn({
        let (engine, run) = (engine(first), run.clone());
        async move { engine.execute(run, sop(), "카운터 앱\n둘째 줄".into()).await }
    });
    until(&run, |e| asked(e) == 1).await;
    run.resolve_approval("approve", true);
    task.await.unwrap();

    let chat = chat_sop();
    run.emit(EventBody::ChatContinued { sop_id: chat.id.clone(), engine: "scripted".into() });
    let run = Run::open(&data, &run.id).unwrap();
    assert_eq!(run.sop_id, chat.id);
    let follow = model(&[&write("app.txt", "polished", true)]);
    let session =
        ChatSession::restore(run.clone(), &chat, follow.clone(), host(), SkillRegistry::default(), &data, Some("카운터 앱")).unwrap();
    assert!(session.try_begin());
    session.clone().run_turn("다듬어줘".into()).await;
    assert_eq!(read(&run, "app.txt").as_deref(), Some("polished"));
    let prompt = follow.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("app.txt") && prompt.contains("카운터 앱") && prompt.contains("That run is finished"), "{prompt}");
    let summary = history::summarize(&run.id, run.dir()).unwrap();
    assert_eq!((summary.kind, summary.status, summary.turns, summary.title.as_str()), ("chat", "idle", 1, "카운터 앱"));

    // 대화로 바꾼 뒤에도 SOP 때의 체크포인트로 되돌릴 수 있고, 에이전트에게 알린다.
    run.restore_checkpoint(checkpoint(&run, "build")).unwrap();
    session.note_restored("build");
    assert_eq!(read(&run, "app.txt").as_deref(), Some("built"));
}

/// Docker 샌드박스를 쓸 수 있으면 그 설정을, 없으면 이유를 남기고 None.
async fn docker_config() -> Option<HarnessConfig> {
    let cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\nimage = 'node:24-alpine'\ntimeout_ms = 20000\n").unwrap();
    let status = nexus_core::sandbox::status(&cfg).await;
    if !status.ready {
        eprintln!("SKIPPED: Docker 샌드박스를 쓸 수 없어 건너뜀 ({})", status.detail);
        return None;
    }
    Some(cfg)
}

#[tokio::test]
async fn a_reused_container_leaves_nothing_behind_between_commands() {
    let Some(cfg) = docker_config().await else { return };
    let ws = data("warm");
    let run = |command: &str| {
        let (cfg, ws, command) = (cfg.clone(), ws.clone(), command.to_string());
        async move { nexus_core::sandbox::exec(&cfg, &command, &ws).await }
    };
    let first = run("hostname").await;
    assert_eq!(first.exit_code, Some(0), "{}", first.output);
    let second = run("hostname").await;
    assert_eq!(first.output, second.output, "같은 컨테이너를 다시 쓴다");
    eprintln!("첫 명령 {}ms, 다음 명령 {}ms", first.duration_ms, second.duration_ms);

    // 종료 코드와 따옴표가 그대로 전달된다.
    let quoted = run(r#"echo "a 'b' \$HOME"; exit 7"#).await;
    assert_eq!((quoted.exit_code, quoted.output.trim()), (Some(7), "a 'b' $HOME"));

    // 명령이 남긴 백그라운드 프로세스는 검증이 끝난 뒤에 파일을 바꾸지 못하고, 임시 파일도 남지 않는다.
    let sneaky = run("touch /tmp/left /dev/shm/left; (sleep 2; echo late > /workspace/late.txt) >/dev/null 2>&1 & echo ok").await;
    assert_eq!(sneaky.exit_code, Some(0), "{}", sneaky.output);
    let left = run("ls /tmp /dev/shm; ps | grep -c '[s]leep 2' || true").await;
    assert!(!left.output.contains("left") && left.output.trim().ends_with('0'), "{}", left.output);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!ws.join("late.txt").exists());

    // 격리는 명령마다 띄울 때와 같다.
    let net = run("wget -T 3 -q -O- http://example.com").await;
    assert_ne!(net.exit_code, Some(0));
    assert_ne!(run("touch /etc/x").await.exit_code, Some(0));

    // 제한 시간을 넘기면 안에서 돌던 명령까지 끝내고, 다음 명령은 새 컨테이너에서 돈다.
    let mut short = cfg.clone();
    short.sandbox.timeout_ms = 1500;
    let slow = nexus_core::sandbox::exec(&short, "sleep 30", &ws).await;
    assert!(slow.timed_out);
    let after = run("hostname").await;
    assert!(after.exit_code == Some(0) && after.output != first.output);

    // 밖에서 사라진 컨테이너는 다시 띄운다.
    let killed = Command::new("docker").args(["kill", after.output.trim()]).output().unwrap();
    assert!(killed.status.success());
    assert_eq!(run("echo back").await.output.trim(), "back");
    let name = run("hostname").await.output.trim().to_string();
    nexus_core::sandbox::release(&ws).await;
    let gone = Command::new("docker").args(["ps", "-q", "--filter", &format!("id={name}")]).output().unwrap();
    assert!(gone.stdout.is_empty(), "정리하면 컨테이너가 남지 않는다");
}
