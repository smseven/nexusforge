//! 서버가 꺼졌다 다시 켜진 상황: 실행을 돌리던 작업이 끝맺음 없이 사라지고, 디스크의 기록으로 실행을 다시 연다.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::{Engine, Run};
use nexus_core::engines::ChatModel;
use nexus_core::model::{EventBody, RunStatus, Sop};
use nexus_core::provider::SimulatedProvider;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// 프로젝트 harness.toml 을 읽되, Docker 없이도 돌 수 있게 호스트 런타임으로 바꾼다.
fn host_config() -> HarnessConfig {
    let mut config = HarnessConfig::load(&root()).unwrap();
    config.sandbox.runtime = nexus_core::config::Runtime::Host;
    config
}

fn simulated(pace_ms: u64) -> Engine {
    Engine {
        harness_name: "project".into(),
        config: host_config(),
        skills: SkillRegistry::load(&root()).unwrap(),
        provider: Arc::new(SimulatedProvider::new(root())),
        pace_ms,
    }
}

fn sop(id: &str) -> Sop {
    load_sops(&root()).unwrap().into_iter().find(|s| s.id == id).unwrap()
}

/// 승인 요청에 모두 승인하면서 실행이 끝나기를 기다린다.
fn approve_all(run: Arc<Run>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while run.status() == RunStatus::Running {
            for e in run.events() {
                if let EventBody::ApprovalRequested { step_id, .. } = &e.body {
                    run.resolve_approval(step_id, true);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
}

#[tokio::test]
async fn interrupted_sop_run_is_marked_stopped_and_resumes_to_completion() {
    let data = data_dir("restart-sop");
    let sop = sop("fullstack-feature");
    let run = Run::new(&sop.id, &data).unwrap();
    let engine = Arc::new(simulated(20));
    let task = tokio::spawn({
        let (engine, run, sop) = (engine.clone(), run.clone(), sop.clone());
        async move { engine.execute(run, sop, "슬러그".into()).await }
    });
    while !run.events().iter().any(|e| matches!(e.body, EventBody::StepCompleted { .. })) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // 서버가 꺼진다.
    task.abort();
    let _ = task.await;
    let id = run.id.clone();
    let recorded = run.events();
    drop(run);

    let run = Run::open(&data, &id).unwrap();
    assert_eq!(run.events().len(), recorded.len(), "여는 것만으로는 기록에 덧붙이지 않는다");
    assert!(run.mark_interrupted(&sop));
    assert!(!run.mark_interrupted(&sop), "한 번만 덧붙인다");
    let events = run.events();
    let last = events.last().unwrap();
    let stopped_at = match &last.body {
        EventBody::RunStopped { step_id, .. } => step_id.clone(),
        other => panic!("expected run.stopped, got {other:?}"),
    };
    assert_ne!(stopped_at, "");
    assert_eq!(last.ts, recorded.last().unwrap().ts, "꺼져 있던 시간은 실행 시간에 들어가지 않는다");
    assert_eq!(last.seq, recorded.last().unwrap().seq + 1);
    assert_eq!(Run::open(&data, &id).unwrap().events().len(), events.len(), "디스크의 기록에도 남는다");

    let from = run.prepare_resume(&sop).unwrap();
    assert_eq!(sop.steps[from].id, stopped_at);
    let approver = approve_all(run.clone());
    simulated(0).resume(run.clone(), sop.clone(), "슬러그".into(), from).await;
    approver.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let events = run.events();
    for step in &sop.steps {
        let done = events.iter().filter(|e| matches!(&e.body, EventBody::StepCompleted { step_id, .. } if step_id == &step.id)).count();
        assert_eq!(done, 1, "step {} completes exactly once", step.id);
    }
}

#[tokio::test]
async fn finished_runs_and_chats_are_not_marked() {
    let data = data_dir("restart-finished");
    let sop = sop("legacy-modernize");
    let run = Run::new(&sop.id, &data).unwrap();
    let approver = approve_all(run.clone());
    simulated(0).execute(run.clone(), sop.clone(), "현대화".into()).await;
    approver.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let count = run.events().len();
    assert!(!run.mark_interrupted(&sop));
    assert_eq!(run.events().len(), count);

    // 시작한 적이 없는 기록(대화)에도 덧붙이지 않는다.
    let chat = Run::new("interactive", &data).unwrap();
    assert!(!chat.mark_interrupted(&sop));
    assert!(chat.events().is_empty());
}

/// 정한 답을 차례로 돌려주고, 답이 떨어지면 끝없이 기다리는 모델(응답을 기다리던 중에 서버가 꺼지는 상황).
struct Stalling {
    replies: Mutex<Vec<String>>,
    prompts: Mutex<Vec<String>>,
}

impl Stalling {
    fn new(replies: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.iter().rev().map(|s| s.to_string()).collect()),
            prompts: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl ChatModel for Stalling {
    fn name(&self) -> &str {
        "stalling"
    }
    async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        let next = self.replies.lock().unwrap().pop();
        match next {
            Some(reply) => Ok(reply),
            None => std::future::pending().await,
        }
    }
}

const BRIEF: &str = "프로젝트 규칙: 파일 이름은 소문자";

#[tokio::test]
async fn chat_is_restored_from_its_log_and_takes_the_next_instruction() {
    let data = data_dir("restart-chat");
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let skills = SkillRegistry::load(&root()).unwrap();
    let skill = skills.meta()[0].name.clone();
    let load_and_write = format!(
        r#"{{"actions":[{{"type":"skill","name":"{skill}"}},{{"type":"write","path":"note.txt","content":"hello\n"}}],"done":false}}"#
    );
    let first = Stalling::new(&[&load_and_write, r#"{"actions":[{"type":"say","text":"note.txt 를 만들었습니다"}],"done":true}"#]);
    let session = ChatSession::new(&sop, first, host_config(), skills.clone(), &data).unwrap();
    session.set_brief(BRIEF);
    assert!(session.try_begin());
    session.clone().run_turn("note.txt 만들어줘".into()).await;
    // 두 번째 지시를 처리하던 중에 서버가 꺼진다.
    assert!(session.try_begin());
    let turn = tokio::spawn(session.clone().run_turn("한 줄 더 써줘".into()));
    while !session.run.events().iter().any(|e| matches!(&e.body, EventBody::ChatUser { step_id, .. } if step_id == "t2")) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    turn.abort();
    let _ = turn.await;
    let id = session.run.id.clone();
    let recorded = session.run.events();
    drop(session);

    let run = Run::open(&data, &id).unwrap();
    let second = Stalling::new(&[r#"{"actions":[{"type":"say","text":"이어서 하겠습니다"}],"done":true}"#]);
    let restored = ChatSession::restore(run, &sop, second.clone(), host_config(), skills, &data, Some(BRIEF)).unwrap();

    // 끝나지 못한 지시는 실패로 마무리되고, 시각은 마지막 기록의 시각이다.
    let events = restored.run.events();
    assert_eq!(events.len(), recorded.len() + 2);
    let tail = &events[recorded.len()..];
    assert!(matches!(&tail[0].body, EventBody::TurnFailed { step_id, .. } if step_id == "t2"));
    assert!(matches!(&tail[1].body, EventBody::StepCompleted { step_id, .. } if step_id == "t2"));
    assert!(tail.iter().all(|e| e.ts == recorded.last().unwrap().ts));

    assert!(!restored.is_busy());
    assert!(restored.try_begin());
    restored.clone().run_turn("계속해줘".into()).await;
    let events = restored.run.events();
    assert!(events.iter().any(|e| matches!(&e.body, EventBody::ChatUser { step_id, text, .. } if step_id == "t3" && text == "계속해줘")));
    assert!(!events.iter().any(|e| matches!(&e.body, EventBody::TurnFailed { step_id, .. } if step_id == "t3")));

    let prompts = second.prompts.lock().unwrap();
    let prompt = &prompts[0];
    assert!(prompt.contains("USER: note.txt 만들어줘"), "앞선 지시가 대화 기록에 남는다");
    assert!(prompt.contains("ASSISTANT (said to the user): note.txt 를 만들었습니다"));
    assert!(prompt.contains("USER: 한 줄 더 써줘") && prompt.contains("That turn ended with an error"));
    assert!(prompt.contains("restored from its log"), "자세한 결과가 없다는 것을 에이전트에게 알린다");
    assert!(prompt.contains(BRIEF), "브리프가 다시 실린다");
    assert!(prompt.contains(&format!("### {skill}")), "불러왔던 스킬이 다시 실린다");
    assert!(prompt.contains("note.txt"), "작업 폴더는 그대로다");
    assert!(prompt.find("restored from its log").unwrap() < prompt.find("USER: 계속해줘").unwrap());
}

#[tokio::test]
async fn restoring_a_finished_chat_adds_nothing_to_the_log() {
    let data = data_dir("restart-chat-idle");
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let skills = SkillRegistry::load(&root()).unwrap();
    let model = Stalling::new(&[r#"{"actions":[{"type":"say","text":"네"}],"done":true}"#]);
    let session = ChatSession::new(&sop, model, host_config(), skills.clone(), &data).unwrap();
    assert!(session.try_begin());
    session.clone().run_turn("안녕".into()).await;
    let (id, count) = (session.run.id.clone(), session.run.events().len());
    drop(session);

    let run = Run::open(&data, &id).unwrap();
    let restored = ChatSession::restore(run, &sop, Stalling::new(&[]), host_config(), skills, &data, None).unwrap();
    assert_eq!(restored.run.events().len(), count);
    assert!(!restored.is_busy());
}
