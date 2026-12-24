//! 엔진이 답하는 동안의 진행 표시: 지금 적고 있는 행동을 화면에만 보내고 기록에는 남기지 않는다.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engines::{ChatModel, MediaInput, Observer};
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 답을 조각으로 흘려보내는 엔진 흉내. 줄 단위 출력의 글 조각을 차례로 내보낸 뒤 답을 돌려준다.
struct Streaming;

const REPLY: &str = r#"{"actions":[{"type":"write","path":"src/app.mjs","content":"export const SECRET_BODY = 1;\n"},{"type":"say","text":"다 썼습니다"}],"done":true}"#;

#[async_trait]
impl ChatModel for Streaming {
    fn name(&self) -> &str {
        "streaming"
    }
    async fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
        Ok(REPLY.to_string())
    }
    async fn complete_observed(&self, _prompt: &str, _media: &[MediaInput], on_output: &Observer<'_>) -> anyhow::Result<String> {
        // 첫 행동의 내용을 적는 데서 한동안 머문다.
        let cut = REPLY.find("SECRET_BODY").unwrap();
        for (part, wait) in [(&REPLY[..cut], 700), (&REPLY[cut..], 0)] {
            let line = serde_json::json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": part } } }).to_string() + "\n";
            on_output(line.len() as u64, line.as_bytes());
            tokio::time::sleep(Duration::from_millis(wait)).await;
            // 알림은 일정 간격으로만 나간다. 머무는 동안 한 번 더 알린다.
            on_output(0, &[]);
        }
        Ok(REPLY.to_string())
    }
}

#[tokio::test]
async fn the_action_being_drafted_goes_to_the_screen_only() {
    let data = std::env::temp_dir().join(format!("nexusforge-test-chat-progress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let config = HarnessConfig::parse("[sandbox]\nruntime = 'host'\n").unwrap();
    let session = ChatSession::new(&sop, Arc::new(Streaming), config, SkillRegistry::load(&root()).unwrap(), &data).unwrap();
    let mut progress = session.run.subscribe_progress();

    assert!(session.try_begin());
    session.clone().run_turn("앱 파일을 만들어줘".into()).await;

    // 화면으로 간 진행 표시에 지금 적고 있는 행동(종류와 대상)이 있다. 내용은 없다.
    let mut seen = Vec::new();
    while let Ok(p) = progress.try_recv() {
        seen.push(serde_json::to_string(&p).unwrap());
    }
    let with_action: Vec<&String> = seen.iter().filter(|p| p.contains("\"drafting\"")).collect();
    assert!(!with_action.is_empty(), "{seen:?}");
    assert!(with_action[0].contains(r#""drafting":{"actions":1,"kind":"write","target":"src/app.mjs"}"#), "{with_action:?}");
    assert!(!seen.iter().any(|p| p.contains("SECRET_BODY") || p.contains("다 썼습니다")), "{seen:?}");

    // 행동은 답이 다 온 뒤에 실행됐다.
    assert!(session.run.workspace().join("src/app.mjs").is_file());
    // 감사 로그와 이벤트에는 진행 표시가 남지 않는다.
    let audit = std::fs::read_to_string(session.run.audit_path()).unwrap();
    assert!(!audit.contains("drafting") && !audit.contains("SECRET_BODY"), "{audit}");
    let events = serde_json::to_string(&session.run.events()).unwrap();
    assert!(!events.contains("drafting") && !events.contains("SECRET_BODY"));
}
