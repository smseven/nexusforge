//! 저장소의 실제 SOP·스킬·harness.toml 로 엔진을 끝까지 돌려 보는 통합 테스트.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::{Engine, Run};
use nexus_core::model::{EventBody, RunEvent, RunStatus};
use nexus_core::provider::{AgentAction, AgentProvider, SimulatedProvider, StepContext};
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

fn engine(provider: Arc<dyn AgentProvider>) -> Engine {
    Engine {
        harness_name: "project".into(),
        config: host_config(),
        skills: SkillRegistry::load(&root()).unwrap(),
        provider,
        pace_ms: 0,
    }
}

/// 승인 요청이 오면 `approve` 값으로 답하면서 실행을 끝까지 기다린다.
async fn run_sop(engine: Engine, sop_id: &str, data: &str, approve: bool) -> (Arc<Run>, Vec<RunEvent>) {
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == sop_id).unwrap();
    let run = Run::new(sop_id, &data_dir(data)).unwrap();
    let approver = {
        let run = run.clone();
        tokio::spawn(async move {
            loop {
                for e in run.events() {
                    if let EventBody::ApprovalRequested { step_id, .. } = &e.body {
                        run.resolve_approval(step_id, approve);
                    }
                }
                if run.status() != RunStatus::Running {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    engine.execute(run.clone(), sop, "게시글 URL 슬러그 생성 기능 추가".into()).await;
    approver.await.unwrap();
    let events = run.events();
    (run, events)
}

fn blocked_rules(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::GuardrailBlocked { rule, .. } => Some(rule.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn design_approval_event_carries_sop_references_and_rejection_returns_to_ux() {
    for id in ["app-delivery", "mobile-app"] {
        let (run, events) = run_sop(engine(Arc::new(SimulatedProvider::new(root()))), id, &format!("design-{id}"), false).await;
        let event = events.iter().find(|e| matches!(e.body, EventBody::ApprovalRequested { .. })).unwrap();
        let value = serde_json::to_value(event).unwrap();
        assert_eq!(value["designPreviews"][0]["path"], "docs/design/main.html");
        assert_eq!(value["designPreviews"][1]["path"], "docs/design/sub.html");
        assert_eq!(run.status(), RunStatus::Failed);
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == id).unwrap();
        let index = run.prepare_resume(&sop).unwrap();
        assert_eq!(sop.steps[index].id, "ux", "반려 후 UX 시안부터 다시 해야 한다");
    }
}

#[tokio::test]
async fn fullstack_sop_blocks_heals_and_meets_exit_criteria() {
    let (run, events) = run_sop(engine(Arc::new(SimulatedProvider::new(root()))), "fullstack-feature", "full", true).await;

    assert_eq!(blocked_rules(&events), ["secret_detected", "blocked_command"]);

    let hook_passes: Vec<bool> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::HookResult { step_id, result, .. } if step_id == "implement" => Some(result.passed),
            _ => None,
        })
        .collect();
    assert_eq!(hook_passes, [false, true], "첫 구현은 실제 node --check 에 실패하고 두 번째에 통과해야 한다");

    let diag = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::HookResult { result, .. } if !result.passed => result.diagnostics.first().cloned(),
            _ => None,
        })
        .unwrap();
    assert_eq!(diag.file_path, "src/slugify.mjs");
    assert!(diag.line > 0);

    assert!(events.iter().any(|e| matches!(&e.body, EventBody::SelfHealRetry { attempt: 2, .. })));

    let exit = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ExitChecked { met, items, .. } => Some((*met, items.clone())),
            _ => None,
        })
        .unwrap();
    assert!(exit.0, "완료 조건 미충족: {:?}", exit.1);
    assert_eq!(exit.1.len(), 3);

    assert_eq!(run.status(), RunStatus::Completed);
    assert!(run.workspace().join("src/slugify.mjs").is_file());
    assert!(!std::fs::read_to_string(run.workspace().join("src/config.mjs")).unwrap().contains("sk-demo"));
    let audit = std::fs::read_to_string(run.audit_path()).unwrap();
    assert_eq!(audit.lines().count(), events.len());
}

#[tokio::test]
async fn legacy_sop_completes() {
    let (run, events) = run_sop(engine(Arc::new(SimulatedProvider::new(root()))), "legacy-modernize", "legacy", true).await;
    assert_eq!(run.status(), RunStatus::Completed, "{:?}", events.last());
}

#[tokio::test]
async fn rejection_stops_the_run_before_implementation() {
    let (run, events) = run_sop(engine(Arc::new(SimulatedProvider::new(root()))), "fullstack-feature", "reject", false).await;
    assert_eq!(run.status(), RunStatus::Failed);
    assert!(!events.iter().any(|e| matches!(&e.body, EventBody::StepStarted { step_id, .. } if step_id == "implement")));
}

struct AlwaysBroken;

#[async_trait]
impl AgentProvider for AlwaysBroken {
    fn name(&self) -> &str {
        "always-broken"
    }
    async fn act(&self, ctx: &StepContext<'_>) -> anyhow::Result<Vec<AgentAction>> {
        Ok(if ctx.step.id == "implement" {
            vec![AgentAction::Write { path: "src/broken.mjs".into(), content: "export const x = (;\n".into() }]
        } else {
            vec![AgentAction::Say("ok".into())]
        })
    }
}

#[tokio::test]
async fn circuit_breaker_opens_after_max_retries() {
    let (run, events) = run_sop(engine(Arc::new(AlwaysBroken)), "fullstack-feature", "circuit", true).await;
    assert_eq!(run.status(), RunStatus::Failed);
    assert!(events.iter().any(|e| matches!(&e.body, EventBody::CircuitOpen { attempts: 3, .. })));
    let failed_hooks = events.iter().filter(|e| matches!(&e.body, EventBody::HookResult { .. })).count();
    assert_eq!(failed_hooks, 3);
}

#[test]
fn every_preset_parses_and_node_preset_matches_project_default() {
    let presets = nexus_core::templates::load_templates(&root()).unwrap();
    let ids: Vec<&str> = presets.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["expo-react-native", "go", "node", "python-fastapi", "rust", "spring-boot", "tauri", "typescript-nextjs"]);
    for t in &presets {
        assert!(t.stack.is_some(), "{}", t.id);
        assert!(!t.config.guardrails.blocked_commands.is_empty(), "{}", t.id);
        assert!(!t.config.hooks.post_edit.is_empty(), "{}", t.id);
        assert!(regex::Regex::new(&t.config.exit_criteria.coverage_regex).is_ok(), "{}", t.id);
    }
    // 샌드박스 이미지 프리셋의 커버리지 정규식은 그 이미지의 도구가 실제로 내는 줄(시제품 실행에서 옮긴 것)을 읽는다.
    let samples = [
        ("rust", "TOTAL                              30                 2    93.33%           7                 0   100.00%          20                 1    95.00%           0                 0         -", 95.0),
        ("go", "total:\t\t\t\t(statements)\t85.7%", 85.7),
        ("spring-boot", "LINE COVERAGE: 60.00% (3/5 lines)", 60.0),
        ("typescript-nextjs", "All files      |   70.58 |       80 |   71.42 |   76.92 |", 70.58),
        ("tauri", "All files |     100 |      100 |     100 |     100 |", 100.0),
    ];
    for (id, line, expected) in samples {
        let preset = presets.iter().find(|t| t.id == id).unwrap();
        let output = format!("running tests\n{line}\ndone\n");
        assert_eq!(nexus_core::hooks::extract_coverage(&preset.config, &output), Some(expected), "{id}");
        assert!(preset.config.exit_criteria.min_test_coverage.is_some(), "{id} 는 커버리지 기준이 있어야 한다");
        assert!(!preset.config.sandbox.packages.is_empty(), "{id} 는 받아 둔 패키지를 알려야 한다");
    }
    let node = serde_json::to_value(&presets.iter().find(|t| t.id == "node").unwrap().config).unwrap();
    let project = serde_json::to_value(HarnessConfig::load(&root()).unwrap()).unwrap();
    assert_eq!(node, project);
}

#[test]
fn every_brief_template_parses_and_points_to_an_existing_harness_preset() {
    use nexus_core::brief::{load_briefs, BriefKind};
    let briefs = load_briefs(&root()).unwrap();
    let presets: Vec<String> = nexus_core::templates::load_templates(&root()).unwrap().into_iter().map(|t| t.id).collect();
    for kind in [BriefKind::Industry, BriefKind::Architecture, BriefKind::Language] {
        assert!(briefs.iter().filter(|b| b.kind == kind).count() >= 4, "{kind:?} 템플릿이 4개 이상 있어야 한다");
    }
    for brief in &briefs {
        if let Some(harness) = &brief.harness {
            assert!(presets.contains(harness), "{} 의 하네스 프리셋 '{harness}' 이(가) 없습니다", brief.id);
        }
        match brief.kind {
            // 업종은 요구사항을, 아키텍처는 구조를, 언어는 스택·컨벤션·하네스를 채운다.
            BriefKind::Industry => assert!(!brief.sections.prd.is_empty() && brief.summary.is_some(), "{}", brief.id),
            BriefKind::Architecture => assert!(!brief.sections.architecture.is_empty(), "{}", brief.id),
            BriefKind::Language => assert!(
                !brief.sections.stack.is_empty() && !brief.sections.convention.is_empty() && brief.harness.is_some(),
                "{}",
                brief.id
            ),
        }
    }
}

#[tokio::test]
async fn generated_strict_harness_blocks_what_the_default_allows() {
    use nexus_core::generator::{generate, GenerateRequest, Level};
    let presets = nexus_core::templates::load_templates(&root()).unwrap();
    let generated = generate(
        &GenerateRequest { presets: vec!["node".into()], level: Level::Strict, min_coverage: None },
        &presets,
    )
    .unwrap();
    let mut e = engine(Arc::new(SimulatedProvider::new(root())));
    e.harness_name = "generated".into();
    // 생성된 TOML 문자열을 다시 읽어 실제 실행에 쓴다.
    e.config = HarnessConfig::parse(&generated.toml).unwrap();
    e.config.sandbox.runtime = nexus_core::config::Runtime::Host;
    let (run, events) = run_sop(e, "fullstack-feature", "strict", true).await;
    // 엄격 수준은 .github 쓰기도 막는다.
    assert_eq!(blocked_rules(&events), ["secret_detected", "blocked_command", "protected_path"]);
    assert_eq!(run.status(), RunStatus::Completed, "{:?}", events.last());
}

mod chat {
    use std::sync::Mutex;

    use nexus_core::attachments::Kind;
    use nexus_core::chat::ChatSession;
    use nexus_core::engines::{ChatModel, MediaInput};

    use super::*;

    /// 미리 정한 답을 차례로 돌려주는 모델. 받은 프롬프트와 함께 온 자료를 기록한다.
    struct Scripted {
        replies: Mutex<Vec<String>>,
        prompts: Mutex<Vec<String>>,
        /// 엔진 호출마다 함께 받은 자료의 (이름, 크기)
        media: Mutex<Vec<Vec<(String, usize)>>>,
        /// 이 모델이 받는 자료 종류. 비어 있으면 글만 받는다.
        kinds: Vec<Kind>,
    }

    impl Scripted {
        fn new(replies: &[&str]) -> Arc<Self> {
            Self::taking(replies, Vec::new())
        }

        /// 이미지·PDF 같은 자료를 받는 모델
        fn taking(replies: &[&str], kinds: Vec<Kind>) -> Arc<Self> {
            Arc::new(Self {
                replies: Mutex::new(replies.iter().rev().map(|s| s.to_string()).collect()),
                prompts: Mutex::new(Vec::new()),
                media: Mutex::new(Vec::new()),
                kinds,
            })
        }
    }

    #[async_trait]
    impl ChatModel for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            self.replies.lock().unwrap().pop().ok_or_else(|| anyhow::anyhow!("대본이 끝났습니다"))
        }
        fn media_kinds(&self) -> Vec<Kind> {
            self.kinds.clone()
        }
        async fn complete_with(&self, prompt: &str, media: &[MediaInput]) -> anyhow::Result<String> {
            self.media.lock().unwrap().push(media.iter().map(|m| (m.name.clone(), m.data.len())).collect());
            self.complete(prompt).await
        }
    }

    #[tokio::test]
    async fn attachments_reach_the_prompt_and_the_engine_and_stay_out_of_the_workspace() {
        const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        let long: String = (1..=900).map(|i| format!("row {i}: some reference text for the agent\n")).collect();
        let model = Scripted::taking(
            &[
                r#"{"actions":[{"type":"attachment","name":"notes.txt","from":400},{"type":"attachment","name":"shot.png"},{"type":"attachment","name":"nope.txt"},{"type":"read","path":"notes.txt"}],"done":false}"#,
                r#"{"actions":[{"type":"say","text":"확인했습니다"}],"done":true}"#,
                r#"{"actions":[{"type":"say","text":"두 번째 답"}],"done":true}"#,
            ],
            vec![Kind::Image, Kind::Pdf],
        );
        let s = session(model.clone(), "chat-attach");
        assert_eq!(s.media_kinds(), [Kind::Image, Kind::Pdf]);
        let store = s.attachment_store();
        let attached = vec![store.save("shot.png", &PNG).unwrap(), store.save("notes.txt", long.as_bytes()).unwrap()];
        assert!(s.try_begin());
        s.clone().run_turn_with("이 화면과 메모를 참고해줘".into(), attached).await;

        let events = s.run.events();
        let user = events.iter().find_map(|e| match &e.body {
            EventBody::ChatUser { attachments, .. } => Some(attachments.clone()),
            _ => None,
        });
        let names: Vec<String> = user.unwrap().iter().map(|a| format!("{}:{:?}", a.name, a.kind)).collect();
        assert_eq!(names, ["shot.png:Image", "notes.txt:Text"], "지시 이벤트에는 자료의 이름과 종류만 실린다");
        assert!(!serde_json::to_string(&events).unwrap().contains("row 1:"), "자료의 내용은 기록에 싣지 않는다");

        let prompts = model.prompts.lock().unwrap().clone();
        let media = model.media.lock().unwrap().clone();
        // 이미지는 엔진 호출마다 함께 넘기고, 글 파일은 넘기지 않고 내용을 프롬프트에 싣는다.
        assert_eq!(media, [vec![("shot.png".to_string(), 12)], vec![("shot.png".to_string(), 12)]]);
        assert!(prompts[0].contains("## Files the user attached") && prompts[0].contains("shot.png (image): sent with this message"));
        assert!(prompts[0].contains("### notes.txt (text file)\nrow 1: some reference text"));
        assert!(prompts[0].contains("(attached with this message: shot.png, notes.txt)"));
        // 긴 글은 앞부분만 싣고, 이어 읽는 방법을 알려 준다.
        assert!(!prompts[0].contains("row 900:") && prompts[0].contains(r#"{"type":"attachment","name":"notes.txt","from":"#));
        // 이어 읽기, 이미지에 대한 안내, 없는 첨부, 그리고 첨부는 작업 폴더에 없다는 것.
        assert!(prompts[1].contains("attachment notes.txt ->\nrow 400:"), "{}", &prompts[1][prompts[1].len().saturating_sub(1500)..]);
        assert!(prompts[1].contains("attachment shot.png -> this is an image or PDF"));
        assert!(prompts[1].contains("attachment nope.txt -> ERROR"));
        assert!(prompts[1].contains("read notes.txt -> ERROR"));
        assert!(checkpoint_is_empty(&s), "첨부는 작업 폴더에 들어가지 않는다");

        // 다음 지시에서도 앞서 붙인 자료를 계속 참조할 수 있다.
        assert!(s.try_begin());
        s.clone().run_turn("아까 그 화면에서 색만 다시 알려줘".into()).await;
        let prompts = model.prompts.lock().unwrap().clone();
        assert_eq!(model.media.lock().unwrap()[2], [("shot.png".to_string(), 12)]);
        assert!(prompts[2].contains("shot.png (image): sent with this message") && prompts[2].contains("### notes.txt (text file)"));
    }

    #[tokio::test]
    async fn a_text_only_engine_still_gets_attached_text_files() {
        let model = Scripted::new(&[r#"{"actions":[{"type":"say","text":"읽었습니다"}],"done":true}"#]);
        let s = session(model.clone(), "chat-attach-text");
        assert!(s.media_kinds().is_empty());
        let note = s.attachment_store().save("spec.md", "# 요구사항\n- 버튼은 파란색\n".as_bytes()).unwrap();
        assert!(s.try_begin());
        s.clone().run_turn_with(String::new(), vec![note]).await;
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[0].contains("### spec.md (text file)\n# 요구사항\n- 버튼은 파란색"));
        assert_eq!(model.media.lock().unwrap()[0], [], "글만 받는 엔진에는 자료를 넘기지 않는다");
        assert!(!s.run.events().iter().any(|e| matches!(&e.body, EventBody::TurnFailed { .. })));
    }

    fn session(model: Arc<Scripted>, data: &str) -> Arc<ChatSession> {
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
        ChatSession::new(&sop, model, host_config(), SkillRegistry::load(&root()).unwrap(), &data_dir(data)).unwrap()
    }

    fn types(events: &[RunEvent]) -> Vec<String> {
        events.iter().map(|e| serde_json::to_value(e).unwrap()["type"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn turn_writes_gets_diagnostics_and_heals() {
        let model = Scripted::new(&[
            r#"{"actions":[{"type":"say","text":"만들겠습니다"},{"type":"write","path":"src/add.mjs","content":"export const add = (a, b) => a + b;\nexport const broken = (;\n"}],"done":true}"#,
            r#"{"actions":[{"type":"write","path":"src/add.mjs","content":"export const add = (a, b) => a + b;\n"},{"type":"read","path":"src/add.mjs"},{"type":"run","command":"git push --force"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"완료했습니다"}],"done":true}"#,
        ]);
        let s = session(model.clone(), "chat-heal");
        assert!(s.try_begin());
        assert!(!s.try_begin(), "작업 중에는 새 지시를 받지 않는다");
        s.clone().run_turn("add 함수 만들어줘".into()).await;
        assert!(!s.is_busy());

        let events = s.run.events();
        let t = types(&events);
        // 첫 쓰기는 done=true 였지만 실제 node --check 실패 때문에 턴이 이어져야 한다.
        assert_eq!(t.iter().filter(|x| *x == "engine.call").count(), 3);
        assert_eq!(t.iter().filter(|x| *x == "hook.result").count(), 2);
        assert!(t.contains(&"selfheal.retry".to_string()));
        assert!(t.contains(&"tool.read".to_string()));
        assert_eq!(blocked_rules(&events), ["blocked_command"]);
        assert_eq!(t.last().unwrap(), "step.completed");
        assert!(!t.contains(&"turn.failed".to_string()));

        let prompts = model.prompts.lock().unwrap();
        assert!(prompts[1].contains("checks -> FAILED") && prompts[1].contains("src/add.mjs:2"), "진단이 엔진에 전달돼야 한다");
        assert!(prompts[2].contains("BLOCKED (blocked_command)"));
        // 이미 한 행동은 한 줄 요약으로 따로 실린다(자세한 결과가 대화 기록에서 밀려나도 남는다).
        assert!(!prompts[0].contains("## What you already did"));
        assert!(prompts[1].contains("## What you already did") && prompts[1].contains("\nwrite src/add.mjs -> ok\nchecks -> FAILED\n"));
        assert!(prompts[2].contains("\nread src/add.mjs\nrun `git push --force` -> BLOCKED (blocked_command)"), "{}", prompts[2]);
        assert!(prompts[2].contains("src/add.mjs"), "작업공간 파일 목록이 프롬프트에 있어야 한다");
        assert_eq!(std::fs::read_to_string(s.run.workspace().join("src/add.mjs")).unwrap(), "export const add = (a, b) => a + b;\n");
    }

    #[tokio::test]
    async fn cannot_read_or_write_outside_the_workspace() {
        let model = Scripted::new(&[
            r#"{"actions":[{"type":"read","path":"../../../harness.toml"},{"type":"write","path":"C:/Windows/x.txt","content":"x"},{"type":"read","path":".env"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"접근할 수 없습니다"}],"done":true}"#,
        ]);
        let s = session(model, "chat-escape");
        assert!(s.try_begin());
        s.clone().run_turn("밖을 읽어봐".into()).await;
        assert_eq!(blocked_rules(&s.run.events()), ["path_escape", "path_escape", "protected_path"]);
        assert!(checkpoint_is_empty(&s));
    }

    #[tokio::test]
    async fn project_brief_stays_in_every_prompt() {
        let long = format!(r#"{{"actions":[{{"type":"say","text":"{}"}}],"done":true}}"#, "가".repeat(5_000));
        let replies: Vec<&str> = std::iter::repeat_n(long.as_str(), 8).collect();
        let model = Scripted::new(&replies);
        let s = session(model.clone(), "chat-brief");
        s.set_brief("  ## Coding convention\n- 모든 함수 이름은 camelCase\n  ");
        // 대화 기록이 한도를 넘어 오래된 것부터 버려져도 브리프는 남아야 한다.
        for i in 0..8 {
            assert!(s.try_begin());
            s.clone().run_turn(format!("지시 {i}")).await;
        }
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(!prompts[7].contains("USER: 지시 0"), "오래된 대화는 버려진다");
        for prompt in prompts.iter() {
            assert!(prompt.contains("## Project brief") && prompt.contains("모든 함수 이름은 camelCase"));
        }
        // 브리프가 없는 대화의 프롬프트에는 그 절이 없다.
        let plain = Scripted::new(&[r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#]);
        let s = session(plain.clone(), "chat-no-brief");
        assert!(s.try_begin());
        s.clone().run_turn("안녕".into()).await;
        assert!(!plain.prompts.lock().unwrap()[0].contains("## Project brief"));
    }

    /// 한글과 공백이 든 경로의 참조 문서 폴더를 만든다.
    fn reference_folder(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("참조 문서 {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (rel, data) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        dir
    }

    /// 서버가 실행을 시작할 때 하듯, 문서 폴더를 훑어 실행에 연결한다.
    async fn attach_reference(run: &Run, folder: &std::path::Path, kinds: &[Kind]) {
        let index = nexus_core::reference::scan(folder, &host_config()).unwrap();
        run.attach_reference(folder, &nexus_core::reference::prepare(index, kinds).await.summary());
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reference").join(name)).unwrap()
    }

    #[tokio::test]
    async fn reference_link_is_recorded_without_content_and_restored_on_open() {
        let folder = reference_folder("link", &[("항상/핵심.md", "비밀 문구 XYZ".as_bytes()), ("백업.zip", b"PK\x03\x04\x00\x00\xff\xfe\x00bin")]);
        let data = data_dir("reference-link");
        let run = Run::new("interactive", &data).unwrap();
        assert_eq!(run.reference(), None);
        attach_reference(&run, &folder, &[]).await;
        assert_eq!(run.reference().as_deref(), Some(folder.as_path()));

        let audit = std::fs::read_to_string(run.audit_path()).unwrap();
        assert!(audit.contains("\"reference.attached\"") && audit.contains("항상/핵심.md"), "{audit}");
        assert!(audit.contains("\"skipped\":[{\"path\":\"백업.zip\",\"reason\":\"format\"}]"), "{audit}");
        assert!(audit.contains("\"onDemand\":0") && audit.contains("\"skippedMore\":0"), "{audit}");
        assert!(!audit.contains("비밀 문구 XYZ"), "문서의 내용은 기록에 싣지 않는다");

        // 지난 실행을 다시 열어도 어느 폴더를 참조했는지 안다.
        let reopened = Run::open(&data, &run.id).unwrap();
        assert_eq!(reopened.reference().as_deref(), Some(folder.as_path()));
    }

    /// 상대 경로로 받은 폴더도 절대 경로로 적어 둔다. 서버를 다른 폴더에서 다시 띄워도 같은 폴더를 가리켜야 한다.
    #[tokio::test]
    async fn relative_reference_folder_is_recorded_as_absolute() {
        let data = data_dir("reference-relative");
        let run = Run::new("interactive", &data).unwrap();
        let folder = reference_folder("relative", &[("a.md", b"x")]);
        let index = nexus_core::reference::scan(&folder, &host_config()).unwrap();
        let summary = nexus_core::reference::prepare(index, &[]).await.summary();
        run.attach_reference(std::path::Path::new("tests/fixtures/reference"), &summary);
        let expected = std::env::current_dir().unwrap().join("tests/fixtures/reference");
        assert_eq!(run.reference(), Some(expected.clone()));
        let reopened = Run::open(&data, &run.id).unwrap();
        assert_eq!(reopened.reference(), Some(expected));
    }

    #[tokio::test]
    async fn reference_documents_reach_the_prompt_and_are_read_on_demand() {
        let long: String = (1..=900).map(|i| format!("결제 규칙 {i}: 어떤 설명\n")).collect();
        let docx = fixture("spec.docx");
        let folder = reference_folder(
            "read",
            &[("항상/핵심.md", "모든 함수 이름은 nf_ 로 시작한다".as_bytes()), ("기능/결제.md", long.as_bytes()), ("spec.docx", &docx)],
        );
        let model = Scripted::new(&[
            r#"{"actions":[{"type":"reference","path":"기능/결제.md","from":400},{"type":"reference","path":"spec.docx"},{"type":"reference","path":"../x"},{"type":"reference","path":"없는.md"},{"type":"read","path":"기능/결제.md"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#,
        ]);
        let s = session(model.clone(), "chat-reference");
        attach_reference(&s.run, &folder, &[]).await;
        assert!(s.try_begin());
        s.clone().run_turn("결제 규칙을 알려줘".into()).await;

        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[0].contains("## Reference documents: always") && prompts[0].contains("### 항상/핵심.md\n모든 함수 이름은 nf_ 로 시작한다"));
        assert!(prompts[0].contains("- 기능/결제.md (900 lines) — 결제 규칙 1: 어떤 설명"), "{}", &prompts[0]);
        assert!(prompts[0].contains("- spec.docx ("));
        assert!(!prompts[0].contains("결제 규칙 400:"), "필요 시 참조 문서의 내용은 읽기 전에는 싣지 않는다");
        assert!(prompts[1].contains("reference 기능/결제.md ->\n결제 규칙 400:") && prompts[1].contains("(lines 400-"));
        assert!(prompts[1].contains("reference spec.docx ->") && prompts[1].contains("파란고래-7341"));
        assert!(prompts[1].contains("reference ../x -> ERROR") && prompts[1].contains("reference 없는.md -> ERROR"));
        assert!(prompts[1].contains("read 기능/결제.md -> ERROR"), "참조 문서는 작업 폴더에 없다");

        let events = s.run.events();
        let read: Vec<&str> = events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::ReferenceRead { path, .. } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(read, ["기능/결제.md", "spec.docx"]);
        let log = serde_json::to_string(&events).unwrap();
        assert!(!log.contains("결제 규칙 400") && !log.contains("nf_ 로 시작"), "문서의 내용은 기록에 싣지 않는다");
        assert!(checkpoint_is_empty(&s), "참조 문서는 작업 폴더에 들어가지 않는다");
        assert!(!types(&events).contains(&"turn.failed".to_string()));
    }

    #[tokio::test]
    async fn reference_pdf_is_sent_only_to_engines_that_take_it() {
        let files: [(&str, &[u8]); 2] = [("항상/정책.pdf", b"%PDF-1.7\nalways"), ("안내.pdf", b"%PDF-1.7\non demand")];
        let ask = r#"{"actions":[{"type":"reference","path":"안내.pdf"}],"done":false}"#;
        let done = r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#;

        let folder = reference_folder("pdf-yes", &files);
        let model = Scripted::taking(&[ask, done], vec![Kind::Pdf]);
        let s = session(model.clone(), "chat-reference-pdf");
        attach_reference(&s.run, &folder, &[Kind::Pdf]).await;
        assert!(s.try_begin());
        s.clone().run_turn("안내를 봐줘".into()).await;
        let media: Vec<Vec<String>> = model.media.lock().unwrap().iter().map(|call| call.iter().map(|(n, _)| n.clone()).collect()).collect();
        assert_eq!(media, [vec!["reference:항상/정책.pdf".to_string()], vec!["reference:항상/정책.pdf".into(), "reference:안내.pdf".into()]]);
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[0].contains("- 항상/정책.pdf (PDF document): sent with this message"));
        assert!(prompts[1].contains("reference 안내.pdf -> sent with your next message"));
        // 다음 지시에서는 요청했던 자료를 다시 넘기지 않는다.
        *model.replies.lock().unwrap() = vec![done.to_string()];
        assert!(s.try_begin());
        s.clone().run_turn("고마워".into()).await;
        assert_eq!(model.media.lock().unwrap().last().unwrap().len(), 1);

        let folder = reference_folder("pdf-no", &files);
        let model = Scripted::new(&[ask, done]);
        let s = session(model.clone(), "chat-reference-nopdf");
        attach_reference(&s.run, &folder, &[]).await;
        assert!(s.try_begin());
        s.clone().run_turn("안내를 봐줘".into()).await;
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[0].contains("- 항상/정책.pdf (PDF document) — cannot be opened with this engine"), "{}", &prompts[0]);
        assert!(prompts[0].contains("NOTE: 항상/정책.pdf belongs to the always folder"));
        assert!(prompts[1].contains("reference 안내.pdf -> ERROR"));
        assert!(model.media.lock().unwrap().iter().all(|call| call.is_empty()));
    }

    #[tokio::test]
    async fn requested_reference_media_leaves_room_for_chat_attachments() {
        const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        let names: Vec<String> = (1..=6).map(|i| format!("문서{i}.pdf")).collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"%PDF-1.7
x"[..])).collect();
        let folder = reference_folder("media-room", &files);
        let ask = format!(
            r#"{{"actions":[{}],"done":false}}"#,
            names.iter().map(|n| format!(r#"{{"type":"reference","path":"{n}"}}"#)).collect::<Vec<_>>().join(",")
        );
        let model = Scripted::taking(&[&ask, r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#], vec![Kind::Pdf, Kind::Image]);
        let s = session(model.clone(), "chat-reference-room");
        attach_reference(&s.run, &folder, &[Kind::Pdf, Kind::Image]).await;
        let shot = s.attachment_store().save("shot.png", &PNG).unwrap();
        assert!(s.try_begin());
        s.clone().run_turn_with("문서를 모두 봐줘".into(), vec![shot]).await;

        let media = model.media.lock().unwrap().clone();
        let second: Vec<&str> = media[1].iter().map(|(n, _)| n.as_str()).collect();
        // 요청한 문서는 5개까지 넘기고, 방금 붙인 화면은 계속 넘긴다.
        assert_eq!(second.len(), 6);
        assert!(second.contains(&"shot.png") && !second.contains(&"reference:문서1.pdf") && second.contains(&"reference:문서6.pdf"), "{second:?}");
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[1].contains("these are no longer sent: 문서1.pdf"), "넘기지 못하게 된 문서를 알려 준다");
    }

    #[tokio::test]
    async fn deleted_reference_file_returns_an_error_and_the_turn_continues() {
        let folder = reference_folder("deleted", &[("기능/결제.md", "# 결제".as_bytes()), ("기능/회원.md", "# 회원".as_bytes())]);
        let done = r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#;
        let model = Scripted::new(&[r#"{"actions":[{"type":"reference","path":"기능/결제.md"}],"done":false}"#, done, done, done]);
        let s = session(model.clone(), "chat-reference-deleted");
        attach_reference(&s.run, &folder, &[]).await;
        // 목록을 만든 뒤 사용자가 문서를 지운다: 엔진이 첫 답을 하기 전이다.
        let (session, gone) = (s.clone(), folder.join("기능/결제.md"));
        assert!(s.try_begin());
        let turn = tokio::spawn(async move { session.run_turn("결제를 봐줘".into()).await });
        turn.await.unwrap();
        let first = model.prompts.lock().unwrap()[0].clone();
        assert!(first.contains("- 기능/결제.md"));

        std::fs::remove_file(&gone).unwrap();
        *model.replies.lock().unwrap() = vec![done.to_string(), r#"{"actions":[{"type":"reference","path":"기능/결제.md"}],"done":false}"#.to_string()];
        assert!(s.try_begin());
        s.clone().run_turn("다시 봐줘".into()).await;
        let prompts = model.prompts.lock().unwrap().clone();
        let last = prompts.last().unwrap();
        assert!(last.contains("reference 기능/결제.md -> ERROR"), "{last}");
        let listing = last.split("## Reference documents: on demand").nth(1).unwrap().split("## Skill catalog").next().unwrap();
        assert!(!listing.contains("결제.md") && listing.contains("- 기능/회원.md"), "{listing}");
        assert!(!types(&s.run.events()).contains(&"turn.failed".to_string()));

        // 폴더가 통째로 사라져도 대화는 이어진다.
        std::fs::remove_dir_all(&folder).unwrap();
        *model.replies.lock().unwrap() = vec![done.to_string()];
        assert!(s.try_begin());
        s.clone().run_turn("계속".into()).await;
        assert!(model.prompts.lock().unwrap().last().unwrap().contains("reference folder is no longer available"));
    }

    #[tokio::test]
    async fn sop_step_sees_reference_documents() {
        let folder = reference_folder("sop", &[("always/rule.md", "모든 함수 이름은 nf_ 로 시작한다".as_bytes()), ("정책.pdf", b"%PDF-1.7\nx")]);
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == "fullstack-feature").unwrap();
        let step = sop
            .steps
            .iter()
            .find(|step| sop.role(&step.role).is_some_and(|r| r.kind == nexus_core::model::RoleKind::Agent))
            .unwrap();
        let run = Run::new(&sop.id, &data_dir("reference-sop")).unwrap();
        attach_reference(&run, &folder, &[Kind::Pdf]).await;
        let model = Scripted::taking(&[r#"{"actions":[{"type":"say","text":"ok"}],"done":true}"#], vec![Kind::Pdf]);
        let _ = ChatSession::run_sop_step(run, &sop, step, "목표", model.clone(), host_config(), SkillRegistry::load(&root()).unwrap()).await;
        let prompts = model.prompts.lock().unwrap().clone();
        assert!(prompts[0].contains("### always/rule.md\n모든 함수 이름은 nf_ 로 시작한다"), "{}", &prompts[0]);
        assert!(prompts[0].contains("- 정책.pdf (PDF document)"));
    }

    fn checkpoint_is_empty(s: &ChatSession) -> bool {
        nexus_core::checkpoint::list_files(&s.run.workspace()).unwrap().is_empty()
    }

    /// 깨진 코드를 쓴 뒤 고치지 않고 "끝났다"고만 하면 완료가 아니다. 고쳐야 끝난다.
    #[tokio::test]
    async fn a_failed_check_cannot_be_skipped_by_claiming_done() {
        let model = Scripted::new(&[
            r#"{"actions":[{"type":"write","path":"b.mjs","content":"const x = (;"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"다 됐습니다"}],"done":true}"#,
            r#"{"actions":[{"type":"write","path":"b.mjs","content":"export const x = 1;\n"}],"done":true}"#,
        ]);
        let s = session(model.clone(), "chat-no-skip");
        assert!(s.try_begin());
        s.clone().run_turn("모듈 하나 만들어줘".into()).await;
        let prompts = model.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 3, "끝났다는 말만으로는 턴이 끝나지 않는다");
        assert!(prompts[2].contains("STILL FAILING"), "{}", prompts[2]);
        let t = types(&s.run.events());
        assert!(t.contains(&"step.completed".to_string()) && !t.contains(&"turn.failed".to_string()), "{t:?}");
        assert_eq!(std::fs::read_to_string(s.run.workspace().join("b.mjs")).unwrap(), "export const x = 1;\n");
    }

    /// 답이 늦는 모델. 중단 요청이 엔진 호출을 기다리지 않는지 본다.
    struct Slow;

    #[async_trait]
    impl ChatModel for Slow {
        fn name(&self) -> &str {
            "slow"
        }
        async fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            Ok(r#"{"actions":[{"type":"write","path":"late.mjs","content":"export const late = 1;\n"}],"done":true}"#.into())
        }
    }

    #[tokio::test]
    async fn stop_interrupts_a_waiting_engine_call_and_runs_none_of_its_actions() {
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
        let s = ChatSession::new(&sop, Arc::new(Slow), host_config(), SkillRegistry::load(&root()).unwrap(), &data_dir("chat-stop")).unwrap();
        assert!(s.try_begin());
        let turn = tokio::spawn(s.clone().run_turn("오래 걸리는 일".into()));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        s.stop();
        turn.await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "중단이 엔진 답을 기다렸다");
        assert!(!s.is_busy());
        assert!(!s.run.workspace().join("late.mjs").exists());
        let failed = s.run.events().iter().any(|e| matches!(&e.body, EventBody::TurnFailed { reason, .. } if reason.contains("중단")));
        assert!(failed, "{:?}", types(&s.run.events()));
    }

    /// 작업 폴더 안의 링크를 거쳐 폴더 밖을 읽거나 쓰지 못한다.
    #[tokio::test]
    async fn links_inside_the_workspace_cannot_be_used_to_leave_it() {
        let model = Scripted::new(&[
            r#"{"actions":[{"type":"read","path":"link/secret.txt"},{"type":"write","path":"link/new.txt","content":"x"},{"type":"edit","path":"link/secret.txt","find":"비밀","replace":"y"},{"type":"search","query":"비밀"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"끝"}],"done":true}"#,
        ]);
        let s = session(model.clone(), "chat-links");
        let outside = data_dir("chat-links-outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "비밀 내용").unwrap();
        let workspace = s.run.workspace();
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(workspace.join("link")).arg(&outside).output().is_ok_and(|o| o.status.success());
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&outside, workspace.join("link")).is_ok();
        assert!(linked, "링크를 만들지 못했습니다");

        assert!(s.try_begin());
        s.clone().run_turn("링크를 읽어줘".into()).await;
        let prompts = model.prompts.lock().unwrap();
        assert!(!prompts[1].contains("비밀 내용"), "링크 너머의 내용이 프롬프트에 실렸다");
        let blocked = s.run.events().iter().filter(|e| matches!(&e.body, EventBody::GuardrailBlocked { rule, .. } if rule == "path_escape")).count();
        assert_eq!(blocked, 3, "읽기·쓰기·수정이 모두 막혀야 한다");
        assert!(!outside.join("new.txt").exists());
        assert_eq!(std::fs::read_to_string(outside.join("secret.txt")).unwrap(), "비밀 내용");
        // 체크포인트도 링크를 따라가지 않는다.
        assert!(nexus_core::checkpoint::list_files(&workspace).unwrap().is_empty());
    }

    #[tokio::test]
    async fn engine_failure_and_circuit_breaker_end_the_turn_but_not_the_session() {
        let broken = r#"{"actions":[{"type":"write","path":"b.mjs","content":"const x = (;"}],"done":false}"#;
        let model = Scripted::new(&[broken, broken, broken, r#"{"actions":[{"type":"say","text":"다시 왔습니다"}],"done":true}"#]);
        let s = session(model, "chat-circuit");
        assert!(s.try_begin());
        s.clone().run_turn("깨진 코드".into()).await;
        let t = types(&s.run.events());
        assert!(t.contains(&"circuit.open".to_string()) && t.contains(&"turn.failed".to_string()));

        // 세션은 살아 있어 다음 지시를 받는다.
        assert!(s.try_begin());
        s.clone().run_turn("계속".into()).await;
        // 대본이 끝난 뒤의 호출은 엔진 오류로 처리된다.
        assert!(s.try_begin());
        s.clone().run_turn("한 번 더".into()).await;
        let events = s.run.events();
        let failed = events.iter().filter(|e| matches!(&e.body, EventBody::TurnFailed { .. })).count();
        assert_eq!(failed, 2);
        assert!(events.iter().any(|e| matches!(&e.body, EventBody::EngineCall { ok: false, .. })));
    }
}

/// 스킬 로딩, 장기 메모리, 개선 제안(승인 방식)
mod evolution {
    use std::sync::Mutex;

    use nexus_core::chat::ChatSession;
    use nexus_core::engines::ChatModel;
    use nexus_core::insights::{self, Change, Effect, HarnessList, ProposalStore, Status};
    use nexus_core::memory::MemoryStore;

    use super::*;

    struct Scripted {
        replies: Mutex<Vec<String>>,
        prompts: Mutex<Vec<String>>,
    }

    fn scripted(replies: &[&str]) -> Arc<Scripted> {
        Arc::new(Scripted {
            replies: Mutex::new(replies.iter().rev().map(|s| s.to_string()).collect()),
            prompts: Mutex::new(Vec::new()),
        })
    }

    #[async_trait]
    impl ChatModel for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            self.replies.lock().unwrap().pop().ok_or_else(|| anyhow::anyhow!("대본이 끝났습니다"))
        }
    }

    fn session(model: Arc<Scripted>, data: &std::path::Path) -> Arc<ChatSession> {
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
        ChatSession::new(&sop, model, host_config(), SkillRegistry::load(&root()).unwrap(), data).unwrap()
    }

    #[tokio::test]
    async fn skill_is_listed_first_and_its_body_arrives_only_after_loading() {
        let model = scripted(&[
            r#"{"actions":[{"type":"skill","name":"test-automation"},{"type":"skill","name":"no-such-skill"}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"스킬대로 하겠습니다"}],"done":true}"#,
        ]);
        let s = session(model.clone(), &data_dir("evo-skill"));
        assert!(s.try_begin());
        s.clone().run_turn("테스트 작성해줘".into()).await;

        let prompts = model.prompts.lock().unwrap();
        let body_marker = "실패하면 테스트가 아니라 구현을 먼저 의심한다";
        assert!(prompts[0].contains("- test-automation:"), "목록에는 이름과 설명이 있어야 한다");
        assert!(!prompts[0].contains(body_marker), "불러오기 전에는 본문이 실리면 안 된다");
        assert!(prompts[1].contains(body_marker), "불러온 뒤에는 본문이 실려야 한다");
        assert!(prompts[1].contains("no such skill in the catalog"));
        let loaded: Vec<String> = s
            .run
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::SkillLoaded { skill, .. } => Some(skill.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(loaded, ["test-automation"]);
    }

    #[tokio::test]
    async fn memory_saved_in_one_conversation_reaches_the_next() {
        let data = data_dir("evo-memory");
        let first = scripted(&[
            r#"{"actions":[{"type":"remember","text":"테스트 파일은 test 폴더에 둔다"},{"type":"remember","text":"password = \"hunter2hunter2\""}],"done":false}"#,
            r#"{"actions":[{"type":"say","text":"기억했습니다"}],"done":true}"#,
        ]);
        let s1 = session(first.clone(), &data);
        assert!(s1.try_begin());
        s1.clone().run_turn("앞으로 테스트는 test 폴더에 둬".into()).await;
        assert!(first.prompts.lock().unwrap()[1].contains("remember -> REJECTED"), "시크릿은 거부돼야 한다");
        assert_eq!(MemoryStore::new(&data).list().len(), 1);

        // 새 대화(다른 세션, 다른 작업 폴더)의 첫 프롬프트에 메모가 실린다.
        let second = scripted(&[r#"{"actions":[{"type":"say","text":"네"}],"done":true}"#]);
        let s2 = session(second.clone(), &data);
        assert_ne!(s1.run.id, s2.run.id);
        assert!(s2.try_begin());
        s2.clone().run_turn("테스트 하나 추가해줘".into()).await;
        let prompt = &second.prompts.lock().unwrap()[0];
        assert!(prompt.contains("- 테스트 파일은 test 폴더에 둔다"));
        assert!(!prompt.contains("hunter2"));
    }

    /// 프로젝트 폴더를 흉내 낸 임시 폴더(harness.toml + skills)
    fn project(name: &str) -> PathBuf {
        let dir = data_dir(name);
        std::fs::create_dir_all(dir.join("skills/existing")).unwrap();
        std::fs::write(dir.join("skills/existing/SKILL.md"), "---\nname: existing\ndescription: d\n---\n본문\n").unwrap();
        std::fs::write(
            dir.join("harness.toml"),
            "# 맨 위 주석\n[sandbox]\n# 허용 명령\nallowed_commands = [\"node\"]\n\n[guardrails]\nblocked_commands = [\"git push --force\"]\n",
        )
        .unwrap();
        dir
    }

    #[tokio::test]
    async fn proposals_come_from_audit_evidence_and_apply_only_on_approval() {
        // 1) 실제 실행 기록을 만든다: 강제 푸시 차단과 검증 실패가 들어 있다.
        let data = data_dir("evo-insights-data");
        let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == "fullstack-feature").unwrap();
        let run = Run::new(&sop.id, &data).unwrap();
        let approver = {
            let run = run.clone();
            tokio::spawn(async move {
                while run.status() == RunStatus::Running {
                    for e in run.events() {
                        if let EventBody::ApprovalRequested { step_id, .. } = &e.body {
                            run.resolve_approval(step_id, true);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
        };
        engine(Arc::new(SimulatedProvider::new(root()))).execute(run.clone(), sop, "목표".into()).await;
        approver.await.unwrap();

        let stats = insights::analyze(&data);
        assert_eq!(stats.runs, 1);
        assert!(stats.blocked.iter().any(|b| b.rule == "blocked_command" && b.target.contains("git push --force")));
        assert!(stats.hook_failures.iter().any(|h| h.file == "src/slugify.mjs"));
        assert_eq!(stats.self_heals, 1);

        // 2) 엔진 초안 중 위험하거나 잘못된 것은 검증에서 걸러진다.
        let root_dir = project("evo-insights-project");
        let cfg = HarnessConfig::load(&root_dir).unwrap();
        let model = scripted(&[r##"설명을 붙인 답입니다.
{"proposals":[
 {"title":"PR 흐름 스킬","reason":"강제 푸시가 1회 차단됨","change":{"kind":"skill","name":"pr-flow","description":"강제 푸시 대신: PR 로 반영","body":"# PR 흐름\n\n- main 에 직접 푸시하지 않는다."}},
 {"title":"npm test 허용","reason":"테스트 실행 필요","change":{"kind":"harness","list":"allowed_commands","value":"npm test"}},
 {"title":"강제 푸시 허용","reason":"편의","change":{"kind":"harness","list":"allowed_commands","value":"git push --force"}},
 {"title":"셸 허용","reason":"편의","change":{"kind":"harness","list":"allowed_commands","value":"bash"}}
]}"##]);
        let outcome = insights::draft(model.as_ref(), &stats, &cfg, &["existing".to_string()]).await.unwrap();
        assert!(model.prompts.lock().unwrap()[0].contains("git push --force"), "증거가 엔진에 전달돼야 한다");
        assert_eq!(outcome.proposals.len(), 2);
        assert_eq!(outcome.dropped.len(), 2);
        assert_eq!(outcome.proposals[0].effect, Effect::Knowledge);
        assert_eq!(outcome.proposals[1].effect, Effect::Loosen);

        // 3) 저장만 한 상태에서는 프로젝트가 바뀌지 않는다.
        let store = ProposalStore::new(&data);
        for p in &outcome.proposals {
            store.save(p).unwrap();
        }
        let before = std::fs::read_to_string(root_dir.join("harness.toml")).unwrap();
        assert!(!root_dir.join("skills/pr-flow/SKILL.md").exists());
        assert_eq!(store.list().iter().filter(|p| p.status == Status::Pending).count(), 2);

        // 4) 반려는 아무것도 바꾸지 않고, 승인만 반영한다.
        let (skill, loosen) = (&outcome.proposals[0], &outcome.proposals[1]);
        assert_eq!(insights::resolve(&store, &loosen.id, false, &root_dir).unwrap().status, Status::Rejected);
        assert_eq!(std::fs::read_to_string(root_dir.join("harness.toml")).unwrap(), before);
        assert!(insights::resolve(&store, &loosen.id, true, &root_dir).is_err(), "이미 처리된 제안은 다시 처리할 수 없다");

        assert_eq!(insights::resolve(&store, &skill.id, true, &root_dir).unwrap().status, Status::Approved);
        let registry = SkillRegistry::load(&root_dir).unwrap();
        let created = registry.get("pr-flow").expect("승인한 스킬이 생겨야 한다");
        assert_eq!(created.meta.description, "강제 푸시 대신: PR 로 반영");
        assert!(created.body.contains("main 에 직접 푸시하지 않는다"));
    }

    #[test]
    fn approved_harness_change_keeps_comments_and_adds_only_the_value() {
        let root_dir = project("evo-harness-edit");
        let store = ProposalStore::new(&root_dir.join("data"));
        let proposal = insights::Proposal {
            id: "abc123".into(),
            created_ts: 1,
            title: "npm publish 차단".into(),
            reason: "증거".into(),
            change: Change::Harness { list: HarnessList::BlockedCommands, value: "npm publish".into() },
            effect: Effect::Tighten,
            status: Status::Pending,
            engine: "t".into(),
            resolved_ts: None,
        };
        store.save(&proposal).unwrap();
        insights::resolve(&store, "abc123", true, &root_dir).unwrap();
        let text = std::fs::read_to_string(root_dir.join("harness.toml")).unwrap();
        assert!(text.starts_with("# 맨 위 주석\n") && text.contains("# 허용 명령"), "주석이 유지돼야 한다:\n{text}");
        let cfg = HarnessConfig::parse(&text).unwrap();
        assert_eq!(cfg.guardrails.blocked_commands, ["git push --force", "npm publish"]);
        assert_eq!(cfg.sandbox.allowed_commands, ["node"]);
        // 경로를 벗어나는 id 는 거부한다.
        assert!(insights::resolve(&store, "../abc123", true, &root_dir).is_err());
    }
}

/// Docker 샌드박스 테스트. Docker 나 이미지가 준비돼 있지 않으면 건너뛴다(건너뛴 사실을 출력한다).
mod docker {
    use nexus_core::config::Runtime;
    use nexus_core::sandbox;

    use super::*;

    async fn docker_config() -> Option<HarnessConfig> {
        let config = HarnessConfig::load(&root()).unwrap();
        assert_eq!(config.sandbox.runtime, Runtime::Docker, "프로젝트 기본 런타임은 docker 여야 한다");
        let status = sandbox::status(&config).await;
        if !status.ready {
            eprintln!("SKIPPED: Docker 샌드박스를 쓸 수 없어 건너뜀 ({})", status.detail);
            return None;
        }
        Some(config)
    }

    #[tokio::test]
    async fn container_sees_only_the_workspace_and_has_no_network() {
        let Some(config) = docker_config().await else { return };
        let ws = data_dir("docker-iso").join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            ws.join("probe.mjs"),
            r#"import fs from 'node:fs';
const report = { cwd: process.cwd(), files: fs.readdirSync('.'), rootWrite: 'blocked', net: 'blocked' };
try { fs.writeFileSync('/escape.txt', 'x'); report.rootWrite = 'allowed'; } catch {}
try { await fetch('http://example.com', { signal: AbortSignal.timeout(4000) }); report.net = 'allowed'; } catch {}
fs.writeFileSync('inside.txt', 'ok');
console.log(JSON.stringify(report));
"#,
        )
        .unwrap();
        let out = sandbox::exec(&config, "node probe.mjs", &ws).await;
        assert_eq!(out.exit_code, Some(0), "{}", out.output);
        let report: serde_json::Value = serde_json::from_str(out.output.trim()).unwrap();
        assert_eq!(report["cwd"], "/workspace");
        assert_eq!(report["files"], serde_json::json!(["probe.mjs"]), "호스트의 다른 파일이 보이면 안 된다");
        assert_eq!(report["rootWrite"], "blocked");
        assert_eq!(report["net"], "blocked");
        // 작업공간에 쓴 파일은 호스트에서 보인다.
        assert_eq!(std::fs::read_to_string(ws.join("inside.txt")).unwrap(), "ok");
    }

    #[tokio::test]
    async fn timeout_kills_the_container() {
        let Some(mut config) = docker_config().await else { return };
        config.sandbox.timeout_ms = 3000;
        let ws = data_dir("docker-timeout").join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let out = sandbox::exec(&config, "sleep 60", &ws).await;
        assert!(out.timed_out);
        assert!(out.duration_ms < 20_000);
    }

    #[tokio::test]
    async fn fullstack_sop_runs_inside_the_sandbox() {
        let Some(config) = docker_config().await else { return };
        let mut e = engine(Arc::new(SimulatedProvider::new(root())));
        e.config = config;
        let (run, events) = run_sop(e, "fullstack-feature", "docker-sop", true).await;
        assert_eq!(run.status(), RunStatus::Completed, "{:?}", events.last());
        // 컨테이너 안 경로(/workspace/...)가 작업공간 상대 경로로 정리돼야 한다.
        let diag = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::HookResult { result, .. } if !result.passed => result.diagnostics.first().cloned(),
                _ => None,
            })
            .unwrap();
        assert_eq!(diag.file_path, "src/slugify.mjs");
        let exit = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::ExitChecked { met, items, .. } => Some((*met, items.clone())),
                _ => None,
            })
            .unwrap();
        assert!(exit.0, "{:?}", exit.1);
    }
}

#[tokio::test]
async fn simulated_run_stops_between_steps_and_resumes_to_completion() {
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == "fullstack-feature").unwrap();
    let run = Run::new(&sop.id, &data_dir("stop-resume")).unwrap();
    let engine = Arc::new(Engine { pace_ms: 20, ..engine(Arc::new(SimulatedProvider::new(root()))) });
    let task = tokio::spawn({
        let (engine, run, sop) = (engine.clone(), run.clone(), sop.clone());
        async move { engine.execute(run, sop, "슬러그".into()).await }
    });
    while !run.events().iter().any(|e| matches!(e.body, EventBody::StepStarted { .. })) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(run.request_stop());
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Stopped);
    let stopped_at = match &run.events().last().unwrap().body {
        EventBody::RunStopped { step_id, .. } => step_id.clone(),
        other => panic!("expected run.stopped, got {other:?}"),
    };
    assert_ne!(stopped_at, "", "the unfinished step is named");

    let from = run.prepare_resume(&sop).unwrap();
    assert_eq!(sop.steps[from].id, stopped_at);
    let approver = {
        let run = run.clone();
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
    };
    engine.resume(run.clone(), sop.clone(), "슬러그".into(), from).await;
    approver.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let events = run.events();
    for step in &sop.steps {
        let done = events.iter().filter(|e| matches!(&e.body, EventBody::StepCompleted { step_id, .. } if step_id == &step.id)).count();
        assert_eq!(done, 1, "step {} completes exactly once", step.id);
    }
    assert!(events.iter().any(|e| matches!(&e.body, EventBody::ExitChecked { met: true, .. })));
}

#[test]
fn every_sop_points_to_an_existing_harness_preset_and_mobile_sop_is_complete() {
    let presets: Vec<String> = nexus_core::templates::load_templates(&root()).unwrap().into_iter().map(|t| t.id).collect();
    let skills = SkillRegistry::load(&root()).unwrap();
    let sops = load_sops(&root()).unwrap();
    for sop in &sops {
        if let Some(preset) = &sop.harness_preset {
            assert!(presets.contains(preset), "{} 의 하네스 프리셋 '{preset}' 이(가) 없습니다", sop.id);
        }
        for step in &sop.steps {
            for name in &step.skills {
                assert!(skills.get(name).is_some(), "{} 의 단계 {} 가 없는 스킬 '{name}' 을(를) 씁니다", sop.id, step.id);
            }
        }
        assert!(sop.interactive || sop.example_goal.is_some(), "{} 에 example_goal 이 없습니다", sop.id);
    }
    let mobile = sops.iter().find(|s| s.id == "mobile-app").unwrap();
    let gates: Vec<&str> = mobile.steps.iter().filter(|s| s.gate.is_some()).map(|s| s.id.as_str()).collect();
    assert_eq!(
        gates,
        ["approve-design", "code-review", "test-review", "approve-release", "exit"],
        "설계 승인 → 리뷰(뺄 수 있다) → 출시 승인 → 완료 조건 순서"
    );
    // 기본 SOP 의 리뷰 단계는 읽기 전용이고 함께 돌며, 사람이 실행을 시작할 때 뺄 수 있다. 승인과 완료 게이트는 뺄 수 없다.
    for id in ["app-delivery", "mobile-app"] {
        let sop = sops.iter().find(|s| s.id == id).unwrap();
        let reviews: Vec<_> = sop.steps.iter().filter(|s| s.gate == Some(nexus_core::model::Gate::Review)).collect();
        assert_eq!(reviews.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["code-review", "test-review"], "{id}");
        for step in &reviews {
            assert!(step.optional && step.parallel.as_deref() == Some("reviews") && sop.read_only(step), "{id} {}", step.id);
            assert_eq!(step.rework.as_deref(), Some("qa"), "{id} {}: P1 이면 QA 단계로 돌아가 고친다", step.id);
        }
        let optional: Vec<&str> = sop.steps.iter().filter(|s| s.optional).map(|s| s.id.as_str()).collect();
        assert_eq!(optional, ["code-review", "test-review"], "{id}");
    }
}

#[tokio::test]
async fn mobile_preset_checks_logic_skips_jsx_and_blocks_store_commands() {
    let preset = nexus_core::templates::load_templates(&root()).unwrap().into_iter().find(|t| t.id == "expo-react-native").unwrap();
    let mut cfg = preset.config;
    cfg.sandbox.runtime = nexus_core::config::Runtime::Host;
    let ws = data_dir("mobile-preset");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/streak.ts"), "export function streak(days: boolean[]): number { return days.length; }
").unwrap();
    // `node --check` 는 ES 모듈 .ts 의 오류를 놓친다. 프리셋은 이런 파일도 잡아야 한다.
    std::fs::write(ws.join("src/bad.ts"), "export const a = 1;

export function f(x: number {
}
").unwrap();
    std::fs::write(ws.join("src/kind.ts"), "export enum Kind { A }
").unwrap();
    std::fs::write(ws.join("src/App.tsx"), "export const App = () => <View />;
").unwrap();
    let ok = nexus_core::hooks::run_post_edit(&cfg, "t", &ws, &["src/streak.ts".into(), "src/App.tsx".into()]).await;
    assert!(ok.result.passed && ok.result.commands.len() == 1, "only the .ts file is checked: {:?}", ok.result.commands);
    let bad = nexus_core::hooks::run_post_edit(&cfg, "t", &ws, &["src/bad.ts".into()]).await;
    assert!(!bad.result.passed);
    let d = &bad.result.diagnostics[0];
    assert!(d.file_path.ends_with("bad.ts") && d.line == 3, "{d:?}");
    let kind = nexus_core::hooks::run_post_edit(&cfg, "t", &ws, &["src/kind.ts".into()]).await;
    assert!(!kind.result.passed, "enum cannot run on Node and must be rejected");
    for cmd in ["eas build --platform all", "npx eas submit", "git push origin main", "npm install"] {
        assert!(nexus_core::guardrails::check_command(&cfg, cmd).is_some(), "{cmd} must be blocked");
    }
    assert!(nexus_core::guardrails::check_command(&cfg, "node --test").is_none());
    assert!(nexus_core::guardrails::check_path(&cfg, "google-services.json").is_some());
}

/// 감사 로그에 쓰지 못해도 실행은 이어 가고 그 사실이 드러난다(`audit_failing`). 다시 쓰게 되면 풀린다.
/// 쓰지 못한 동안의 이벤트는 기억에는 있고 디스크에는 없다. 다시 열면 읽지 못하는 줄은 건너뛴다.
#[test]
fn a_failing_audit_log_is_noticed_and_the_run_goes_on() {
    let data = data_dir("audit-failing");
    let run = Run::new("interactive", &data).unwrap();
    let say = |text: &str| run.emit(EventBody::AgentMessage { step_id: "s".into(), role: "r".into(), text: text.into() });
    say("first");
    assert!(!run.audit_failing());

    // 감사 로그 자리에 폴더를 두어 쓰지 못하게 한다.
    let path = run.audit_path();
    let kept = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    say("lost");
    assert!(run.audit_failing(), "쓰지 못한 것을 알아야 한다");
    assert_eq!(run.events().len(), 2, "실행은 이어 간다");

    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, format!("{kept}not json\n")).unwrap();
    say("third");
    assert!(!run.audit_failing());

    let reopened = Run::open(&data, &run.id).unwrap();
    let texts: Vec<String> = reopened
        .events()
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::AgentMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["first", "third"]);
}
