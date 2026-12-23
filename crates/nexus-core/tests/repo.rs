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

const RUN_ID: &str = "0123456789ab";

/// `source_repo` 에 빈(bare) 저장소를 `origin` 으로 붙이고 `main` 을 올려 둔 뒤, 실행 하나를 연결한다.
/// 원본에는 push 할 때 흔적을 남기는 훅도 둔다.
/// (원본, origin, 연결, 작업 폴더)
fn linked(name: &str) -> (PathBuf, PathBuf, repo::RepoLink, PathBuf) {
    let source = source_repo(name);
    let marker = source.join("hook-ran").to_string_lossy().replace('\\', "/");
    write(&source, ".git/hooks/pre-push", &format!("#!/bin/sh\necho ran >> \"{marker}\"\n"));
    let origin = temp(&format!("{name}-origin"));
    git(&origin, &["init", "-q", "--bare"]);
    let origin_url = origin.to_string_lossy().replace('\\', "/");
    git(&source, &["remote", "add", "origin", &origin_url]);
    git(&source, &["push", "-q", "--no-verify", "origin", "main"]);
    let run_dir = temp(&format!("{name}-run"));
    let link = repo::attach(&source, &run_dir, RUN_ID).unwrap();
    (source, origin, link, run_dir.join("workspace"))
}

/// 작업 폴더에 파일을 쓰고, 확인한 그대로 커밋한다.
fn commit_file(link: &repo::RepoLink, workspace: &Path, rel: &str, message: &str) -> String {
    write(workspace, rel, &format!("export const v = {:?};\n", rel));
    let changes = link.changes(workspace).unwrap();
    link.commit(workspace, message, &changes.tree, false).unwrap().commit
}

#[test]
fn commit_as_sets_the_author() {
    let (source, _origin, link, workspace) = linked("author");
    write(&workspace, "src/sub.mjs", "export const sub = (a, b) => a - b;\n");
    let changes = link.changes(&workspace).unwrap();
    let author = repo::Author { name: "홍길동".into(), email: "hong@example.com".into() };
    let done = link.commit_as(&workspace, "sub 추가", &changes.tree, false, Some(&author), &[]).unwrap();
    assert_eq!(git(&source, &["log", "-1", "--format=%an <%ae>", &link.branch]), "홍길동 <hong@example.com>");
    // 커밋한 사람(committer)은 지금처럼 저장소 설정을 쓴다.
    assert_eq!(git(&source, &["log", "-1", "--format=%cn <%ce>", &link.branch]), "Tester <tester@example.invalid>");
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);

    // 작성자를 주지 않으면(로컬 커밋) 지금처럼 저장소 설정을 쓴다.
    let local = commit_file(&link, &workspace, "src/mul.mjs", "mul 추가");
    assert_eq!(git(&source, &["log", "-1", "--format=%an <%ae>", &local]), "Tester <tester@example.invalid>");
}

/// 작업 폴더의 HEAD 에 하네스가 만들지 않은 커밋이 있으면 커밋을 거절하고, 작업 폴더의 `.git` 을 거치지 않는 풀기
/// 명령(고정한 관리 폴더를 `--git-dir` 로 준 `update-ref`)을 알려 준다. 그 명령을 그대로 실행하면 다시 커밋할 수 있다.
#[test]
fn foreign_head_refusal_names_a_command_that_unblocks_without_the_workspace_git() {
    let (source, _origin, link, workspace) = linked("foreign-head");
    let own = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    let admin = std::fs::read_to_string(workspace.parent().unwrap().join(repo::ADMIN_FILE)).unwrap();
    let admin = admin.trim();
    // 소유자가 작업 폴더에서 직접 커밋한 것처럼 HEAD 를 하네스가 만들지 않은 커밋으로 옮긴다.
    let tree = git(&source, &["rev-parse", &format!("{own}^{{tree}}")]);
    let foreign = git(&source, &["commit-tree", &tree, "-p", &own, "-m", "owner"]);
    let at_admin = |args: &[&str]| {
        let out = Command::new("git").arg(format!("--git-dir={admin}")).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    at_admin(&["update-ref", "HEAD", &foreign]);
    write(&workspace, "src/mul.mjs", "export const mul = 1;\n");
    let changes = link.changes(&workspace).unwrap();
    let err = link.commit(&workspace, "mul 추가", &changes.tree, false).unwrap_err().to_string();
    assert!(!err.contains("git reset"), "작업 폴더에서 git 을 실행하게 하면 안 된다: {err}");

    // 안내의 명령: git --git-dir="<관리 폴더>" update-ref --no-deref HEAD <되돌릴 커밋> <지금 커밋>
    let command = err.split('`').find(|part| part.starts_with("git --git-dir=")).unwrap_or_else(|| panic!("{err}"));
    let (dir, rest) = command.trim_start_matches("git --git-dir=\"").split_once('"').unwrap();
    assert_eq!(std::fs::canonicalize(dir).unwrap(), std::fs::canonicalize(admin).unwrap());
    let args: Vec<&str> = rest.split_whitespace().collect();
    assert_eq!(args, ["update-ref", "--no-deref", "HEAD", own.as_str(), foreign.as_str()]);
    let out = Command::new("git").arg(format!("--git-dir={dir}")).args(&args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // 풀린 뒤에는 그 커밋의 내용이 커밋하지 않은 변경으로 남아, 확인하고 다시 커밋할 수 있다.
    let changes = link.changes(&workspace).unwrap();
    let next = link.commit(&workspace, "mul 추가", &changes.tree, false).unwrap().commit;
    assert_eq!(git(&source, &["rev-parse", &format!("{next}^")]), own);
}

/// 누군가 실행의 작업 폴더에서 브랜치를 바꿔 HEAD 가 브랜치를 가리키면 하네스는 커밋하지 않는다. 안내한 명령은 그
/// 브랜치를 옮기지 않고 HEAD 만 분리한다(소유자가 만든 브랜치와 그 커밋이 남는다). 결과 브랜치를 가리킬 때도 풀린다.
#[test]
fn a_worktree_head_attached_to_a_branch_is_refused_and_the_guidance_keeps_that_branch() {
    for case in ["owner-branch", "result-branch"] {
        let (source, _origin, link, workspace) = linked(&format!("attached-{case}"));
        let own = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
        // 안내의 명령(git --git-dir="<관리 폴더>" update-ref ...)을 그대로 실행한다.
        let follow = |err: &str| {
            let command = err.split('`').find(|part| part.starts_with("git --git-dir=")).unwrap_or_else(|| panic!("안내에 명령이 없다: {err}"));
            let (dir, rest) = command.trim_start_matches("git --git-dir=\"").split_once('"').unwrap();
            let args: Vec<&str> = rest.split_whitespace().collect();
            assert!(args.contains(&"--no-deref"), "브랜치를 따라가 옮기면 안 된다: {command}");
            let out = Command::new("git").arg(format!("--git-dir={dir}")).args(&args).output().unwrap();
            assert!(out.status.success(), "{command}: {}", String::from_utf8_lossy(&out.stderr));
        };
        let by_hand = if case == "owner-branch" {
            git(&workspace, &["switch", "-q", "-c", "owner-wip"]);
            write(&workspace, "src/owner.mjs", "export const owner = 1;\n");
            git(&workspace, &["add", "-A"]);
            git(&workspace, &["commit", "-q", "--no-verify", "-m", "owner secret plan"]);
            Some(git(&workspace, &["rev-parse", "HEAD"]))
        } else {
            git(&workspace, &["switch", "-q", &link.branch]);
            None
        };
        write(&workspace, "src/mul.mjs", "export const mul = 1;\n");
        let commit = || {
            let changes = link.changes(&workspace).unwrap();
            link.commit_as(&workspace, "mul 추가", &changes.tree, false, None, std::slice::from_ref(&own))
        };
        let err = commit().unwrap_err().to_string();
        assert!(err.contains("브랜치를 가리키고") && !err.contains("owner secret plan"), "{case}: {err}");
        assert_eq!(git(&source, &["rev-parse", &link.branch]), own, "{case}: 결과 브랜치를 옮겼다");
        follow(&err);
        if let Some(by_hand) = &by_hand {
            // HEAD 만 분리됐고 소유자의 브랜치는 그 커밋에 그대로 있다. 이제 그 커밋이 하네스의 것이 아니라서 거절한다.
            assert_eq!(&git(&source, &["rev-parse", "owner-wip"]), by_hand, "소유자의 브랜치를 옮겼다");
            let err = commit().unwrap_err().to_string();
            assert!(err.contains("1개"), "{err}");
            follow(&err);
            assert_eq!(&git(&source, &["rev-parse", "owner-wip"]), by_hand, "소유자의 브랜치를 옮겼다");
        }
        assert_eq!(git(&workspace, &["rev-parse", "HEAD"]), own, "{case}");
        let next = commit().unwrap_or_else(|e| panic!("{case}: {e:#}")).commit;
        assert_eq!(git(&source, &["rev-parse", &link.branch]), next, "{case}");
        assert_eq!(git(&workspace, &["rev-parse", "HEAD"]), next, "{case}");
        assert_eq!(git(&source, &["rev-parse", &format!("{next}^")]), own, "{case}");
    }
}

/// 같은 원본 저장소에 연결한 실행들은 서로 기다리지 않고 동시에 변경 조회·체크포인트·커밋을 한다(잠금은 실행마다 따로다).
/// 객체 저장소와 참조를 함께 쓰지만 부딪히지 않고, 실행마다 자기 결과 브랜치에 자기 커밋만 쌓인다.
#[test]
fn runs_on_the_same_repository_work_at_the_same_time() {
    let source = source_repo("parallel-runs");
    let before = (git(&source, &["status", "--porcelain"]), git(&source, &["rev-parse", "HEAD"]));
    let runs: Vec<(String, repo::RepoLink, PathBuf)> = (0..4)
        .map(|n| {
            let id = format!("{n:012x}");
            let run_dir = temp(&format!("parallel-runs-{n}"));
            let link = repo::attach(&source, &run_dir, &id).unwrap();
            (id, link, run_dir.join("workspace"))
        })
        .collect();
    const ROUNDS: usize = 5;
    std::thread::scope(|scope| {
        for (id, link, workspace) in &runs {
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    write(workspace, &format!("src/{id}-{round}.mjs"), &format!("export const v = {round};\n"));
                    link.checkpoint(workspace).unwrap_or_else(|e| panic!("{id} checkpoint {round}: {e:#}"));
                    let changes = link.changes(workspace).unwrap_or_else(|e| panic!("{id} changes {round}: {e:#}"));
                    assert_eq!(changes.files.len(), 1, "{id} {round}");
                    link.commit(workspace, &format!("{id} {round}"), &changes.tree, false).unwrap_or_else(|e| panic!("{id} commit {round}: {e:#}"));
                }
            });
        }
    });
    for (id, link, _) in &runs {
        let subjects = git(&source, &["log", "--format=%s", &link.branch, "--not", "main"]);
        let expected: Vec<String> = (0..ROUNDS).rev().map(|round| format!("{id} {round}")).collect();
        assert_eq!(subjects.lines().collect::<Vec<_>>(), expected, "{id}");
    }
    assert_eq!((git(&source, &["status", "--porcelain"]), git(&source, &["rev-parse", "HEAD"])), before, "원본의 작업 트리와 HEAD 는 그대로다");
}

#[test]
fn author_with_angle_brackets_is_refused() {
    let (source, _origin, link, workspace) = linked("bad-author");
    write(&workspace, "src/sub.mjs", "export const sub = (a, b) => a - b;\n");
    let changes = link.changes(&workspace).unwrap();
    let bad = [
        ("Eve <evil@example.com>", "eve@example.com"),
        ("Eve", "eve@example.com> <x"),
        ("Eve\nCommitter: x", "eve@example.com"),
        ("Eve", "eve@example.com\r"),
        ("", "eve@example.com"),
        ("Eve", "  "),
    ];
    for (name, email) in bad {
        let author = repo::Author { name: name.into(), email: email.into() };
        let err = link.commit_as(&workspace, "sub 추가", &changes.tree, false, Some(&author), &[]).unwrap_err().to_string();
        assert!(err.contains("작성자"), "{name:?} {email:?}: {err}");
    }
    // 거절하면 아무것도 커밋하지 않는다.
    assert_eq!(git(&source, &["branch", "--list", "nexus/*"]), "");
    assert_eq!(git(&workspace, &["rev-parse", "HEAD"]), link.base);
}

#[test]
fn push_sends_only_the_result_branch() {
    let (source, origin, link, workspace) = linked("push");
    let head = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["tag", "local-only"]);
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");

    let pushed = link.push_result("origin", std::slice::from_ref(&commit)).unwrap();
    assert_eq!((pushed.remote.as_str(), pushed.branch.as_str()), ("origin", link.branch.as_str()));
    assert_eq!(pushed.commit, commit);
    assert_eq!(pushed.compare_url, None, "로컬 경로 remote 는 비교 주소를 만들지 않는다");

    // origin 에는 원래 있던 브랜치와 결과 브랜치 하나만 있고, 태그는 가지 않았다.
    let refs = git(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs.lines().collect::<Vec<_>>(), ["refs/heads/main", &format!("refs/heads/{}", link.branch)]);
    assert_eq!(git(&origin, &["rev-parse", &link.branch]), commit);
    assert_eq!(git(&origin, &["rev-parse", "main"]), head);

    // 원본의 현재 브랜치, HEAD, 작업 트리는 그대로이고, 저장소의 훅은 실행되지 않았다.
    assert_eq!(git(&source, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    assert!(std::fs::read_to_string(source.join("README.md")).unwrap().contains("작업 중인 메모"));
    assert!(!source.join("src/sub.mjs").exists());
    assert!(!source.join("hook-ran").exists(), "push 할 때 저장소의 훅을 실행하면 안 된다");

    // 결과 브랜치가 아닌 브랜치를 가리키는 연결은 올리지 않는다.
    let other = repo::RepoLink::restore(link.source.clone(), link.base.clone(), Some("main".into()), "main".into(), 0, &temp("push-other"));
    assert!(other.push_result("origin", &[]).unwrap_err().to_string().contains("nexus/"));
    // remote 이름이 아닌 값은 받지 않는다.
    for remote in ["", "-o", "--force", "a b", "origin:x", "../origin", "https://example.com/x.git", ".", ".."] {
        assert!(link.push_result(remote, std::slice::from_ref(&commit)).is_err(), "{remote:?}");
    }
    assert_eq!(git(&origin, &["for-each-ref", "--format=%(refname)"]).lines().count(), 2);
}

#[test]
fn push_again_after_more_commits_fast_forwards() {
    let (_source, origin, link, workspace) = linked("push-again");
    let first = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    assert_eq!(link.push_result("origin", std::slice::from_ref(&first)).unwrap().commit, first);
    let second = commit_file(&link, &workspace, "src/mul.mjs", "mul 추가");
    let own = [first.clone(), second.clone()];
    let pushed = link.push_result("origin", &own).unwrap();
    assert_eq!(pushed.commit, second);
    assert_eq!(git(&origin, &["rev-parse", &link.branch]), second);
    assert_eq!(git(&origin, &["rev-parse", &format!("{}~1", link.branch)]), first);
    // 바뀐 것이 없어도 다시 올릴 수 있다.
    assert_eq!(link.push_result("origin", &own).unwrap().commit, second);
}

#[test]
fn push_refuses_when_the_owner_has_unpushed_commits_under_the_base() {
    let source = source_repo("ahead");
    let origin = temp("ahead-origin");
    git(&origin, &["init", "-q", "--bare"]);
    git(&source, &["remote", "add", "origin", &origin.to_string_lossy().replace('\\', "/")]);
    git(&source, &["push", "-q", "--no-verify", "origin", "main"]);
    // 소유자가 아직 올리지 않은 커밋 위에서 실행을 시작한다.
    git(&source, &["commit", "-q", "--allow-empty", "--no-verify", "-m", "owner secret plan"]);
    let run_dir = temp("ahead-run");
    let link = repo::attach(&source, &run_dir, RUN_ID).unwrap();
    let workspace = run_dir.join("workspace");
    assert_eq!(link.base_unpushed("origin").unwrap(), 1);
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");

    let err = link.push_result("origin", std::slice::from_ref(&commit)).unwrap_err().to_string();
    assert!(err.contains("1개") && err.contains("origin"), "{err}");
    assert!(!err.contains("owner secret plan"), "소유자의 커밋 제목을 싣지 않는다: {err}");
    assert_eq!(git(&origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "origin 에 새 참조가 생기면 안 된다");
    assert_eq!(git(&source, &["rev-parse", &link.branch]), commit, "커밋은 결과 브랜치에 남는다");

    // 소유자가 먼저 올리면 올릴 수 있다.
    git(&source, &["push", "-q", "--no-verify", "origin", "main"]);
    assert_eq!(link.base_unpushed("origin").unwrap(), 0);
    assert_eq!(link.push_result("origin", std::slice::from_ref(&commit)).unwrap().commit, commit);
}

/// 결과 브랜치에 하네스가 이 실행에서 만들지 않은 커밋(소유자가 손으로 병합하거나 얹은 것)이 있으면, 작성자와 메시지가
/// 하네스의 커밋과 같아도 올리지 않는다. 기록에 커밋이 없는 실행도 거절한다. 브랜치를 되돌리면 다시 올릴 수 있다.
#[test]
fn push_refuses_commits_the_harness_did_not_make_for_this_run() {
    let (source, origin, link, workspace) = linked("foreign");
    let author = repo::Author { name: "홍길동".into(), email: "hong@example.com".into() };
    write(&workspace, "src/sub.mjs", "export const sub = 1;\n");
    let changes = link.changes(&workspace).unwrap();
    let own = link.commit_as(&workspace, "sub 추가", &changes.tree, false, Some(&author), &[]).unwrap().commit;
    assert_eq!(link.foreign_unpushed("origin", std::slice::from_ref(&own)).unwrap(), 0);

    // 소유자가 올리지 않은 커밋을 같은 작성자·메시지로 만들어 결과 브랜치에 병합한다.
    let tree = git(&source, &["rev-parse", "HEAD^{tree}"]);
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(&source).args(["commit-tree", &tree, "-p", &link.base, "-m", "owner secret plan"]);
    cmd.env("GIT_AUTHOR_NAME", "홍길동").env("GIT_AUTHOR_EMAIL", "hong@example.com");
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let side = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(&source).args(["commit-tree", &format!("{own}^{{tree}}"), "-p", &own, "-p", &side, "-m", "sub 추가"]);
    cmd.env("GIT_AUTHOR_NAME", "홍길동").env("GIT_AUTHOR_EMAIL", "hong@example.com");
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let merge = String::from_utf8_lossy(&out.stdout).trim().to_string();
    git(&source, &["update-ref", &format!("refs/heads/{}", link.branch), &merge]);

    assert_eq!(link.foreign_unpushed("origin", std::slice::from_ref(&own)).unwrap(), 2);
    let err = link.push_result("origin", std::slice::from_ref(&own)).unwrap_err().to_string();
    assert!(err.contains("2개") && err.contains("origin") && err.contains(&link.branch), "{err}");
    assert!(!err.contains("owner secret plan") && !err.contains(&side), "커밋 내용을 싣지 않는다: {err}");
    assert_eq!(git(&origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "origin 에 새 참조가 생기면 안 된다");

    // 실행 이벤트에 커밋이 없어도(커밋한 뒤 이벤트를 남기기 전에 멈췄다) 실행 기록 폴더의 `harness-commits` 가 근거가 된다.
    git(&source, &["update-ref", &format!("refs/heads/{}", link.branch), &own]);
    assert_eq!(link.foreign_unpushed("origin", &[]).unwrap(), 0);
    link.check_harness_commits("origin", &[]).unwrap();

    // 두 기록 모두에 커밋이 없으면(예전 실행) 하네스가 만든 커밋도 거절하고 그 사실을 알린다.
    let commits_file = workspace.parent().unwrap().join(repo::COMMITS_FILE);
    let recorded = std::fs::read_to_string(&commits_file).unwrap();
    std::fs::remove_file(&commits_file).unwrap();
    let err = link.push_result("origin", &[]).unwrap_err().to_string();
    assert!(err.contains("1개") && err.contains("기록"), "{err}");
    assert_eq!(git(&origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");

    // 이 실행의 커밋만 남으면 올리고, 다시 올리기와 다음 커밋도 된다.
    assert_eq!(link.push_result("origin", std::slice::from_ref(&own)).unwrap().commit, own);
    assert_eq!(link.push_result("origin", std::slice::from_ref(&own)).unwrap().commit, own);
    std::fs::write(&commits_file, recorded).unwrap();
    let next = commit_file(&link, &workspace, "src/mul.mjs", "mul 추가");
    assert_eq!(link.foreign_unpushed("origin", &[]).unwrap(), 0, "하네스가 만든 새 커밋은 `harness-commits` 에 남는다");
    assert_eq!(link.push_result("origin", &[]).unwrap().commit, next);
    assert_eq!(git(&origin, &["rev-parse", &link.branch]), next);
}

/// 작업 폴더 맨 위의 `.git` 이 연결할 때 만든 그대로일 때만 하네스의 것으로 본다(편집기로 열기 전 확인).
#[test]
fn only_the_dot_git_file_made_when_attaching_counts_as_the_harness_one() {
    let (_source, _origin, link, workspace) = linked("dotgit");
    assert!(link.pinned_dot_git(&workspace));
    assert_eq!(nexus_core::export::agent_repositories(&workspace, link.pinned_dot_git(&workspace)), Vec::<String>::new());
    let original = std::fs::read_to_string(workspace.join(".git")).unwrap();

    std::fs::write(workspace.join(".git"), "gitdir: ../somewhere-else\n").unwrap();
    assert!(!link.pinned_dot_git(&workspace), "다른 곳을 가리키는 .git");
    std::fs::remove_file(workspace.join(".git")).unwrap();
    std::fs::create_dir_all(workspace.join(".git")).unwrap();
    assert!(!link.pinned_dot_git(&workspace), ".git 폴더");
    assert_eq!(nexus_core::export::agent_repositories(&workspace, link.pinned_dot_git(&workspace)), [".git"]);
    std::fs::remove_dir_all(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git"), original).unwrap();
    assert!(link.pinned_dot_git(&workspace));
}

/// 실행 기록의 `repo.committed` 에서 하네스가 만든 커밋을 읽는다.
#[test]
fn harness_commits_come_from_the_run_record() {
    let event = |seq: u64, body: EventBody| RunEvent { seq, ts: 0, run_id: "r".into(), body };
    let committed = |commit: &str| EventBody::RepoCommitted { branch: "nexus/1".into(), commit: commit.into(), files: 1, message: "m".into(), secrets: 0, by: None };
    let events = [
        event(1, committed("aaa")),
        event(2, EventBody::RepoPushed { remote: "origin".into(), branch: "nexus/1".into(), commit: "bbb".into(), by: None }),
        event(3, committed("ccc")),
    ];
    assert_eq!(repo::harness_commits(&events), ["aaa", "ccc"]);
    assert!(repo::harness_commits(&[]).is_empty());
}

#[test]
fn unpushed_tracks_the_remote() {
    let (source, _origin, link, workspace) = linked("unpushed");
    assert!(!link.unpushed("origin").unwrap(), "커밋한 것이 없으면 올릴 것도 없다");
    let first = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    assert!(link.unpushed("origin").unwrap(), "origin 에 결과 브랜치가 아직 없다");
    link.push_result("origin", std::slice::from_ref(&first)).unwrap();
    assert!(!link.unpushed("origin").unwrap());
    assert_eq!(git(&source, &["rev-parse", &format!("refs/remotes/origin/{}", link.branch)]), git(&source, &["rev-parse", &link.branch]));
    let second = commit_file(&link, &workspace, "src/mul.mjs", "mul 추가");
    assert!(link.unpushed("origin").unwrap());
    link.push_result("origin", &[first, second]).unwrap();
    assert!(!link.unpushed("origin").unwrap());
    assert!(link.unpushed("-x").is_err());
}

#[test]
fn push_to_a_missing_remote_fails_fast_and_keeps_the_commit() {
    let (source, _origin, link, workspace) = linked("push-missing");
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");

    let err = link.push_result("nope", std::slice::from_ref(&commit)).unwrap_err().to_string();
    assert!(err.contains("nope"), "{err}");

    git(&source, &["remote", "add", "far", "https://127.0.0.1:1/x.git"]);
    git(&source, &["remote", "add", "far-auth", "https://user:tok-secret@127.0.0.1:1/x.git"]);
    let started = std::time::Instant::now();
    let err = link.push_result("far", std::slice::from_ref(&commit)).unwrap_err().to_string();
    assert!(err.contains("far"), "{err}");
    let err = link.push_result("far-auth", std::slice::from_ref(&commit)).unwrap_err().to_string();
    assert!(!err.contains("tok-secret"), "오류에 자격 증명을 싣지 않는다: {err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30), "{:?}", started.elapsed());

    // 커밋은 결과 브랜치에 그대로 남고, 올라갔다고 보지 않는다.
    assert_eq!(git(&source, &["rev-parse", &link.branch]), commit);
    assert!(link.unpushed("far").unwrap());
}

#[test]
fn push_failure_does_not_show_the_remote_address() {
    let (source, _origin, link, workspace) = linked("push-hidden");
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    let gone = temp("push-hidden-gone").join("missing-origin");
    let gone_url = gone.to_string_lossy().replace('\\', "/");
    git(&source, &["remote", "set-url", "origin", &gone_url]);
    let err = link.push_result("origin", &[commit]).unwrap_err().to_string();
    assert!(err.contains("origin") && err.contains("올리지 못했습니다"), "{err}");
    assert!(!err.contains(&gone_url) && !err.contains(&*gone.to_string_lossy()), "주소(이 PC 의 경로)를 싣지 않는다: {err}");
    assert!(!err.contains("missing-origin"), "{err}");
}

#[test]
fn push_goes_to_the_push_url_and_never_runs_ext_remotes() {
    let (source, origin, link, workspace) = linked("push-url");
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    // 올리는 주소(pushurl)가 따로 있으면 그리로 보낸다.
    let mirror = temp("push-url-mirror");
    git(&mirror, &["init", "-q", "--bare"]);
    git(&source, &["remote", "set-url", "--push", "origin", &mirror.to_string_lossy().replace('\\', "/")]);
    link.push_result("origin", std::slice::from_ref(&commit)).unwrap();
    assert_eq!(git(&mirror, &["rev-parse", &link.branch]), commit);
    assert_eq!(git(&origin, &["for-each-ref", "--format=%(refname)", "refs/heads/nexus"]), "");

    // `ext::` 원격은 명령을 실행하므로 쓰지 않는다.
    let marker = source.join("ext-ran");
    let marker_path = marker.to_string_lossy().replace('\\', "/");
    git(&source, &["remote", "add", "ext", &format!("ext::sh -c touch% {marker_path}")]);
    assert!(link.push_result("ext", std::slice::from_ref(&commit)).is_err());
    assert!(!marker.exists(), "ext 원격의 명령을 실행하면 안 된다");

    // 비교 주소는 올리는 주소로 만들고 자격 증명을 싣지 않는다.
    git(&source, &["remote", "add", "gh", "https://gitlab.example.com/fetch/only.git"]);
    git(&source, &["remote", "set-url", "--push", "gh", "https://user:tok-secret@github.com/o/r.git"]);
    let url = link.compare_url_for("gh").unwrap();
    assert_eq!(url, format!("https://github.com/o/r/compare/main...{}", link.branch));
    assert_eq!(link.compare_url_for("origin"), None, "로컬 경로 remote 는 비교 주소가 없다");
    assert_eq!(link.compare_url_for("nope"), None);
    assert_eq!(link.compare_url_for("-x"), None);
}

#[test]
fn push_that_hangs_is_stopped_at_the_limit() {
    let (source, _origin, link, workspace) = linked("push-hang");
    let commit = commit_file(&link, &workspace, "src/sub.mjs", "sub 추가");
    // 연결은 받지만 아무 답도 하지 않는 서버
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
    git(&source, &["remote", "add", "slow", &format!("http://user:hang-secret@127.0.0.1:{port}/x.git")]);
    // 시작한 커밋은 이미 그 remote 에 있다고 적어 둔다(가져온 적이 있는 remote). 그래야 push 까지 간다.
    git(&source, &["update-ref", "refs/remotes/slow/main", "main"]);

    let started = std::time::Instant::now();
    let err = link.push_result_within("slow", std::slice::from_ref(&commit), std::time::Duration::from_secs(2)).unwrap_err().to_string();
    let took = started.elapsed();
    assert!(err.contains("시간 제한"), "{err}");
    assert!(!err.contains("hang-secret"), "{err}");
    assert!(took < std::time::Duration::from_secs(15), "{took:?}");
    assert_eq!(git(&source, &["rev-parse", &link.branch]), commit);
    assert!(link.unpushed("slow").unwrap());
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
