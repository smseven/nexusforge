//! 에이전트의 `search` 행동: 하네스가 작업 폴더에서 찾아 결과를 돌려주고, 기록에는 질의와 개수만 남긴다.

use std::path::{Path, PathBuf};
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

fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn write(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// 미리 정한 답을 차례로 돌려주는 모델. 받은 프롬프트를 기록한다.
struct Scripted {
    replies: Mutex<Vec<String>>,
    prompts: Mutex<Vec<String>>,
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

#[tokio::test]
async fn search_action_returns_matches_and_logs_only_the_query_and_counts() {
    let model = Arc::new(Scripted {
        replies: Mutex::new(
            [
                r#"{"actions":[{"type":"search","query":"slugify"},{"type":"search","query":"^export ","path":"src/","regex":true},{"type":"search","query":"KEY","path":".env"},{"type":"search","query":"(","regex":true},{"type":"search","query":"x","path":"nowhere"},{"type":"search","query":"zzz-not-there"}],"done":false}"#,
                r#"{"actions":[{"type":"say","text":"찾았습니다"}],"done":true}"#,
            ]
            .iter()
            .rev()
            .map(|s| s.to_string())
            .collect(),
        ),
        prompts: Mutex::new(Vec::new()),
    });
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let config = HarnessConfig::parse("[guardrails]\nblocked_paths = [\".env\"]\n").unwrap();
    let session =
        ChatSession::new(&sop, model.clone(), config, SkillRegistry::load(&root()).unwrap(), &data_dir("search-action")).unwrap();
    let workspace = session.run.workspace();
    write(&workspace, "src/slug.mjs", "export function slugify(text) {\n  return text.trim();\n}\n");
    write(&workspace, "src/index.mjs", "export { slugify } from './slug.mjs';\n");
    write(&workspace, "test/slug.test.mjs", "import { slugify } from '../src/slug.mjs';\n");
    write(&workspace, ".env", "KEY=very-secret-value\n");

    assert!(session.try_begin());
    session.clone().run_turn("slugify 가 어디서 쓰이는지 찾아줘".into()).await;

    let prompts = model.prompts.lock().unwrap();
    assert!(prompts[0].contains(r#"{"type":"search","query":"text","path":"relative/folder"}"#), "프로토콜에 search 가 있다");
    let results = &prompts[1];
    assert!(
        results.contains("search \"slugify\" ->\nsrc/index.mjs:1: export { slugify } from './slug.mjs';\nsrc/slug.mjs:1: export function slugify(text) {\ntest/slug.test.mjs:1: import { slugify } from '../src/slug.mjs';\n(3 matching lines in 3 files; 3 files searched)"),
        "{results}"
    );
    assert!(results.contains("search \"^export \" in src ->\nsrc/index.mjs:1:") && results.contains("(2 matching lines in 2 files; 2 files searched)"));
    assert!(results.contains("search \"KEY\" in .env -> BLOCKED (protected_path)"));
    assert!(!results.contains("very-secret-value"), "보호 경로의 내용은 엔진에 가지 않는다");
    assert!(results.contains("search \"(\" -> ERROR: invalid regular expression"));
    assert!(results.contains("search \"x\" in nowhere -> ERROR: no such file or folder"));
    assert!(results.contains("search \"zzz-not-there\" ->\nno matches (3 files searched)"));
    // 이미 한 행동 목록에는 한 줄 요약만 남는다.
    assert!(results.contains("\nsearch \"slugify\"\nsearch \"^export \" in src\n"), "{results}");

    let events = session.run.events();
    let searches: Vec<(String, String, bool, usize, usize)> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::ToolSearch { query, path, regex, matches, files, .. } => Some((query.clone(), path.clone(), *regex, *matches, *files)),
            _ => None,
        })
        .collect();
    assert_eq!(
        searches,
        [
            ("slugify".to_string(), String::new(), false, 3, 3),
            ("^export ".to_string(), "src".to_string(), true, 2, 2),
            ("zzz-not-there".to_string(), String::new(), false, 0, 0),
        ]
    );
    let blocked: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::GuardrailBlocked { rule, .. } => Some(rule.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(blocked, ["protected_path"]);
    // 기록에는 질의와 개수만 남고, 찾은 줄의 내용은 남지 않는다.
    let log = std::fs::read_to_string(session.run.audit_path()).unwrap();
    assert!(log.contains(r#""type":"tool.search""#) && log.contains(r#""matches":3"#));
    assert!(!log.contains("return text.trim()") && !log.contains("export function slugify"));
    assert!(!events.iter().any(|e| matches!(&e.body, EventBody::TurnFailed { .. })));
}
