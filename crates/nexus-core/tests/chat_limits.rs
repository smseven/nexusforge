//! 대화형 개발의 한도: 지시 하나에서 엔진과 주고받는 횟수(`[chat] max_iterations`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engines::ChatModel;
use nexus_core::model::EventBody;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 끝났다고 하지 않고 매번 다른 파일을 읽겠다고 답하는 모델. 부른 횟수를 센다.
struct NeverDone {
    calls: Mutex<u32>,
}

#[async_trait]
impl ChatModel for NeverDone {
    fn name(&self) -> &str {
        "never-done"
    }
    async fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        Ok(format!(r#"{{"actions":[{{"type":"read","path":"notes/n{calls}.txt"}}],"done":false}}"#))
    }
}

/// 한 번의 지시를 보내고 (엔진을 부른 횟수, 지시가 실패한 이유)를 돌려준다.
async fn one_turn(name: &str, harness: &str) -> (u32, String) {
    let data = std::env::temp_dir().join(format!("nexusforge-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let model = Arc::new(NeverDone { calls: Mutex::new(0) });
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let config = HarnessConfig::parse(harness).unwrap();
    let session = ChatSession::new(&sop, model.clone(), config, SkillRegistry::load(&root()).unwrap(), &data).unwrap();
    let workspace = session.run.workspace();
    std::fs::create_dir_all(workspace.join("notes")).unwrap();
    for n in 1..=40 {
        std::fs::write(workspace.join(format!("notes/n{n}.txt")), format!("note {n}\n")).unwrap();
    }
    assert!(session.try_begin());
    session.clone().run_turn("메모를 모두 읽어줘".into()).await;
    let reason = session
        .run
        .events()
        .iter()
        .find_map(|e| match &e.body {
            EventBody::TurnFailed { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let calls = *model.calls.lock().unwrap();
    (calls, reason)
}

/// 적지 않으면 12번에서 멈추고, 하네스의 `[chat] max_iterations` 로 정하면 그 횟수에서 멈춘다. 이유에 횟수가 적힌다.
#[tokio::test]
async fn a_turn_stops_at_the_configured_number_of_exchanges() {
    let (calls, reason) = one_turn("chat-limit-default", "").await;
    assert_eq!(calls, 12, "{reason}");
    assert!(reason.contains("12번"), "{reason}");

    let (calls, reason) = one_turn("chat-limit-three", "[chat]\nmax_iterations = 3\n").await;
    assert_eq!(calls, 3, "{reason}");
    assert!(reason.contains("3번"), "{reason}");

    let (calls, reason) = one_turn("chat-limit-twenty", "[chat]\nmax_iterations = 20\n").await;
    assert_eq!(calls, 20, "{reason}");
    assert!(reason.contains("20번"), "{reason}");
}
