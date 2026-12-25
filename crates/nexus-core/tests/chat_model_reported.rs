//! 엔진 호출 기록(`engine.call`)에 엔진 CLI 가 그 호출에서 실제로 쓴 모델을 싣는다. 화면은 이것으로 지금 쓰는 모델을 보여 준다.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engines::{ChatModel, MediaInput, Observer};
use nexus_core::model::EventBody;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const REPLY: &str = r#"{"actions":[{"type":"say","text":"확인했습니다"}],"done":true}"#;

/// 답과 함께 쓴 모델을 알려 주는 엔진 흉내
struct Reporting(Option<&'static str>);

#[async_trait]
impl ChatModel for Reporting {
    fn name(&self) -> &str {
        "reporting"
    }
    async fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
        Ok(REPLY.to_string())
    }
    async fn complete_reported(&self, _prompt: &str, _media: &[MediaInput], _on: &Observer<'_>) -> anyhow::Result<(String, Option<String>)> {
        Ok((REPLY.to_string(), self.0.map(str::to_string)))
    }
}

async fn models_in_calls(model: Reporting, tag: &str) -> Vec<Option<String>> {
    let data = std::env::temp_dir().join(format!("nexusforge-test-model-reported-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let config = HarnessConfig::parse("[sandbox]\nruntime = 'host'\n").unwrap();
    let session = ChatSession::new(&sop, Arc::new(model), config, SkillRegistry::load(&root()).unwrap(), &data).unwrap();
    assert!(session.try_begin());
    session.clone().run_turn("상태만 알려줘".into()).await;
    let models = session
        .run
        .events()
        .into_iter()
        .filter_map(|e| match e.body {
            EventBody::EngineCall { model, ok: true, .. } => Some(model),
            _ => None,
        })
        .collect();
    let _ = std::fs::remove_dir_all(&data);
    models
}

#[tokio::test]
async fn each_engine_call_records_the_model_the_cli_said_it_used() {
    assert_eq!(models_in_calls(Reporting(Some("claude-opus-5-6")), "known").await, vec![Some("claude-opus-5-6".to_string())]);
    // 알려 주지 않으면 비워 둔다. 지어내지 않는다.
    assert_eq!(models_in_calls(Reporting(None), "unknown").await, vec![None]);
}
