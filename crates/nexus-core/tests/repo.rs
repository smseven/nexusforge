//! 기존 저장소를 작업 폴더로 가져오고 결과를 브랜치로 돌려보내는 경로. 실제 git 으로 검증한다.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::Run;
use nexus_core::engines::ChatModel;
use nexus_core::model::{EventBody, RunEvent};
use nexus_core::repo;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-repo-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// 커밋 하나, 무시되는 폴더, 커밋되지 않은 변경, 그리고 실행되면 흔적을 남기는 git 훅을 가진 저장소.
fn source_repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    write(&dir, ".gitignore", "node_modules/\n");
    write(&dir, "src/add.mjs", "export const add = (a, b) => a + b;\n");
    write(&dir, "README.md", "# sample\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    write(&dir, "node_modules/dep/index.js", "module.exports = 1;\n");
    write(&dir, "README.md", "# sample\n\n작업 중인 메모\n");
    let marker = dir.join("hook-ran").to_string_lossy().replace('\\', "/");
    for hook in ["pre-commit", "post-commit", "post-checkout"] {
        write(&dir, &format!(".git/hooks/{hook}"), &format!("#!/bin/sh\necho ran >> \"{marker}\"\n"));
    }
    dir
}

/// 미리 정한 답을 차례로 돌려주는 모델. 받은 프롬프트를 기록한다.
struct Scripted {
    replies: Mutex<Vec<String>>,
    prompts: Mutex<Vec<String>>,
}

impl Scripted {
    fn new(replies: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.iter().rev().map(|s| s.to_string()).collect()),
            prompts: Mutex::new(Vec::new()),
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
}

fn session(model: Arc<Scripted>, data: &Path, source: &Path) -> Arc<ChatSession> {
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.interactive).unwrap();
    let mut config = HarnessConfig::parse("[hooks.post_edit]\njavascript = ['node --check {file}']\n").unwrap();
    repo::harden(&mut config);
    let run = Run::with_repo(&sop.id, data, source).unwrap();
    ChatSession::with_run(run, &sop, model, config, SkillRegistry::load(&root()).unwrap(), data).unwrap()
}

fn blocked(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::GuardrailBlocked { rule, target, .. } => Some(format!("{rule}:{target}")),
            _ => None,
        })
        .collect()
}

#[test]
fn attach_checks_out_the_commit_without_touching_the_source() {
    let source = source_repo("attach");
    let head = git(&source, &["rev-parse", "HEAD"]);
    // 시작하기 전에 확인만 할 수 있다. 확인은 저장소에 아무것도 남기지 않는다.
    let info = repo::inspect(&source).unwrap();
    assert_eq!((info.base.as_str(), info.base_branch.as_deref(), info.dirty), (head.as_str(), Some("main"), 1));
    assert_eq!(git(&source, &["worktree", "list"]).lines().count(), 1);
    let run = Run::with_repo("interactive", &temp("attach-data"), &source).unwrap();
    let link = run.repo().unwrap();

    assert_eq!(link.base, head);
    assert_eq!(link.base_branch.as_deref(), Some("main"));
    assert_eq!(link.branch, format!("nexus/{}", run.id));
    assert_eq!(link.dirty, 1, "원본의 커밋되지 않은 변경을 센다");
    // 커밋된 내용만 온다: 무시되는 폴더와 커밋되지 않은 변경은 없다.
    assert_eq!(run.files().unwrap(), [".gitignore", "README.md", "src/add.mjs"]);
    assert_eq!(std::fs::read_to_string(run.workspace().join("README.md")).unwrap().replace("\r\n", "\n"), "# sample\n");
    assert!(matches!(&run.events()[0].body, EventBody::RepoAttached { dirty: 1, .. }));

    // 원본은 그대로다: 같은 브랜치, 같은 커밋, 같은 작업 트리. 훅도 돌지 않았다.
    assert_eq!(git(&source, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    assert!(std::fs::read_to_string(source.join("README.md")).unwrap().contains("작업 중인 메모"));
    assert!(!source.join("hook-ran").exists(), "worktree 를 만들 때 저장소의 훅을 실행하면 안 된다");

    let (hash, changed) = run.checkpoint_hash().unwrap();
    assert_eq!((hash.len(), changed), (12, 0));
}

#[test]
fn attach_refuses_folders_that_are_not_repositories() {
    let plain = temp("plain");
    let data = temp("plain-data");
    let err = Run::with_repo("interactive", &data, &plain).err().unwrap().to_string();
    assert!(err.contains("git 저장소가 아닙니다"), "{err}");
    assert!(Run::with_repo("interactive", &data, &plain.join("missing")).is_err());
    // 저장소의 하위 폴더를 주면 바깥 저장소를 통째로 연결하지 않고 거절한다.
    let source = source_repo("subfolder");
    let err = Run::with_repo("interactive", &data, &source.join("src")).err().unwrap().to_string();
    assert!(err.contains("최상위 폴더를 지정하세요"), "{err}");
    assert_eq!(git(&source, &["worktree", "list"]).lines().count(), 1);
    // 실패하면 실행 기록 폴더를 남기지 않는다.
    assert!(std::fs::read_dir(data.join("runs")).map(|d| d.count()).unwrap_or(0) == 0);
}

#[tokio::test]
async fn agent_edits_the_checkout_and_only_a_human_commit_reaches_the_branch() {
    let source = source_repo("flow");
    let head = git(&source, &["rev-parse", "HEAD"]);
    let model = Scripted::new(&[
        // 1) 목록 보기, 읽기, 보호 경로와 커밋 시도(둘 다 막혀야 한다)
        r#"{"actions":[{"type":"list","path":"src"},{"type":"read","path":"src/add.mjs"},{"type":"read","path":".git"},{"type":"run","command":"git commit -am x"}],"done":false}"#,
        // 2) 부분 수정과 새 파일
        r#"{"actions":[{"type":"edit","path":"src/add.mjs","find":"a + b;","replace":"a + b; // sum"},{"type":"write","path":"src/sub.mjs","content":"export const sub = (a, b) => a - b;\n"}],"done":false}"#,
        r#"{"actions":[{"type":"say","text":"끝났습니다"}],"done":true}"#,
    ]);
    let data = temp("flow-data");
    let s = session(model.clone(), &data, &source);
    assert!(s.try_begin());
    s.clone().run_turn("sub 함수 추가".into()).await;

    let events = s.run.events();
    assert_eq!(blocked(&events), ["protected_path:.git", "blocked_command:git commit -am x"]);
    assert!(!events.iter().any(|e| matches!(&e.body, EventBody::TurnFailed { .. })));
    let prompts = model.prompts.lock().unwrap().clone();
    assert!(prompts[0].contains("## Existing repository") && prompts[0].contains("main @ "));
    assert!(prompts[0].contains("src/add.mjs") && !prompts[0].contains("node_modules"));
    assert!(prompts[1].contains("list src ->\nsrc/add.mjs"), "{}", prompts[1]);

    let workspace = s.run.workspace();
    let link = s.run.repo().unwrap().clone();
    let changes = link.changes(&workspace).unwrap();
    let listed: Vec<String> = changes.files.iter().map(|f| format!("{} {}", f.status, f.path)).collect();
    assert_eq!(listed, ["M src/add.mjs", "A src/sub.mjs"]);
    assert!(changes.diff.contains("+export const sub") && changes.diff.contains("// sum"));
    assert!(!changes.committed);
    // 체크포인트는 바뀐 파일만 남긴다.
    assert!(data.join("runs").join(&s.run.id).join("checkpoints/t1-1/src/sub.mjs").is_file());
    assert!(!data.join("runs").join(&s.run.id).join("checkpoints/t1-1/README.md").exists());

    // 에이전트의 턴이 끝나도 원본 저장소에는 아무것도 생기지 않는다.
    assert_eq!(git(&source, &["branch", "--list", "nexus/*"]), "");

    // 확인한 내용과 다르면 커밋하지 않는다.
    assert!(link.commit(&workspace, "sub 추가", "0000", false).unwrap_err().to_string().contains("다시 확인"));
    assert!(link.commit(&workspace, "  ", &changes.tree, false).is_err());

    let done = link.commit(&workspace, "sub 함수 추가", &changes.tree, false).unwrap();
    assert_eq!((done.branch.as_str(), done.files), (link.branch.as_str(), 2));
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);
    assert_eq!(git(&source, &["log", "-1", "--format=%s", &link.branch]), "sub 함수 추가");
    assert_eq!(git(&source, &["rev-parse", &format!("{}~1", link.branch)]), head, "가져온 커밋 바로 위에 쌓인다");
    assert_eq!(git(&source, &["show", &format!("{}:src/sub.mjs", link.branch)]), "export const sub = (a, b) => a - b;");
    // 원본의 현재 브랜치와 작업 트리는 그대로이고, 저장소의 훅은 실행되지 않았다.
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    assert!(!source.join("src/sub.mjs").exists());
    assert!(!source.join("hook-ran").exists(), "커밋할 때 저장소의 훅을 실행하면 안 된다");

    let after = link.changes(&workspace).unwrap();
    assert!(after.files.is_empty() && after.committed);
    assert!(link.commit(&workspace, "again", &after.tree, false).unwrap_err().to_string().contains("커밋할 변경이 없습니다"));

    // 이어서 한 작업은 같은 브랜치에 쌓인다.
    write(&workspace, "src/mul.mjs", "export const mul = (a, b) => a * b;\n");
    let next = link.changes(&workspace).unwrap();
    let second = link.commit(&workspace, "mul 추가", &next.tree, false).unwrap();
    assert_eq!(git(&source, &["rev-parse", &link.branch]), second.commit);
    assert_eq!(git(&source, &["rev-parse", &format!("{}~1", link.branch)]), done.commit);

    // 지난 실행으로 다시 열어도(서버를 다시 시작한 뒤와 같다) 기록이 그대로이고, 남은 변경을 커밋할 수 있다.
    write(&workspace, "src/pow.mjs", "export const pow = (a, b) => a ** b;\n");
    let reopened = Run::open(&data, &s.run.id).unwrap();
    assert_eq!(reopened.events().len(), s.run.events().len());
    assert_eq!(reopened.status(), nexus_core::model::RunStatus::Stopped, "다시 연 실행은 진행 중이 아니다");
    let relink = reopened.repo().unwrap();
    assert_eq!((relink.branch.as_str(), relink.base.as_str()), (link.branch.as_str(), head.as_str()));
    let pending = relink.changes(&reopened.workspace()).unwrap();
    assert_eq!(pending.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/pow.mjs"]);
    let later = relink.commit(&reopened.workspace(), "pow 추가", &pending.tree, false).unwrap();
    assert_eq!(git(&source, &["rev-parse", &link.branch]), later.commit);
    assert!(!source.join("hook-ran").exists(), "다시 연 실행에서도 저장소의 훅을 실행하지 않는다");
    // 다시 열어도 기록에는 아무것도 덧붙이지 않는다.
    assert_eq!(Run::open(&data, &s.run.id).unwrap().events().len(), s.run.events().len());
    // 실행 id 가 아닌 값은 경로로 쓰지 않는다.
    assert!(Run::open(&data, "../../secret").is_err());
    assert!(Run::open(&data, "0123456789ab").is_err(), "없는 실행");

    // 지난 실행 목록은 기록만으로 만들어진다.
    let listed = nexus_core::history::list(&data, 10);
    assert_eq!(listed.len(), 1);
    let item = &listed[0];
    assert_eq!((item.id.as_str(), item.kind, item.status, item.turns), (s.run.id.as_str(), "chat", "idle", 1));
    assert_eq!(item.title, "sub 함수 추가");
    assert_eq!(item.repo.as_ref().map(|r| r.branch.as_str()), Some(link.branch.as_str()));
    assert!(nexus_core::history::list(&data, 0).is_empty());

    // 누군가 브랜치를 다른 곳으로 옮겼으면 덮어쓰지 않는다.
    git(&source, &["branch", "-f", &link.branch, &head]);
    git(&source, &["commit", "-q", "--allow-empty", "-m", "elsewhere", "--no-verify"]);
    git(&source, &["branch", "-f", &link.branch, "HEAD"]);
    write(&workspace, "src/div.mjs", "export const div = (a, b) => a / b;\n");
    let third = link.changes(&workspace).unwrap();
    let err = link.commit(&workspace, "div 추가", &third.tree, false).unwrap_err().to_string();
    assert!(err.contains("덮어쓰지 않았습니다"), "{err}");
    assert_eq!(git(&source, &["log", "-1", "--format=%s", &link.branch]), "elsewhere");
}

#[tokio::test]
async fn long_existing_files_are_read_in_parts_and_cannot_be_overwritten_whole() {
    let source = temp("long");
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Tester"]);
    git(&source, &["config", "user.email", "tester@example.invalid"]);
    git(&source, &["config", "commit.gpgsign", "false"]);
    let long: String = (1..=600).map(|i| format!("export const value{i} = {i}; // padding padding\n")).collect();
    write(&source, "big.mjs", &long);
    for i in 0..400 {
        write(&source, &format!("pkg/m{}/f{i}.txt", i % 40), "x\n");
    }
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "first"]);

    let model = Scripted::new(&[
        r#"{"actions":[{"type":"read","path":"big.mjs"},{"type":"write","path":"big.mjs","content":"export const value1 = 1;\n"}],"done":false}"#,
        r#"{"actions":[{"type":"read","path":"big.mjs","from":590},{"type":"edit","path":"big.mjs","find":"value600 = 600;","replace":"value600 = 6000;"}],"done":false}"#,
        r#"{"actions":[{"type":"say","text":"끝"}],"done":true}"#,
    ]);
    let s = session(model.clone(), &temp("long-data"), &source);
    assert!(s.try_begin());
    s.clone().run_turn("마지막 값 바꾸기".into()).await;

    let prompts = model.prompts.lock().unwrap().clone();
    // 파일이 많으면 목록을 접어서 싣는다.
    assert!(prompts[0].contains("pkg/ (400 files)") || prompts[0].contains("pkg/m0/ (10 files)"), "{}", &prompts[0][prompts[0].len() - 1500..]);
    assert!(prompts[0].contains("401 files in total"));
    assert!(prompts[1].contains("NOT the whole file") && prompts[1].contains("too long to rewrite whole"));
    assert!(prompts[2].contains("lines 590-600 of 600; end of file") && prompts[2].contains("edit big.mjs -> ok"));
    let text = std::fs::read_to_string(s.run.workspace().join("big.mjs")).unwrap();
    assert!(text.contains("value600 = 6000;") && text.contains("value1 = 1;") && text.lines().count() == 600);
}
