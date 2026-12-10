//! 커밋 전 시크릿 재스캔과 실행 삭제(worktree 정리). 실제 git 으로 검증한다.

use std::path::{Path, PathBuf};
use std::process::Command;

use nexus_core::engine::Run;
use nexus_core::model::EventBody;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-cleanup-{name}-{}", std::process::id()));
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

/// 커밋 하나를 가진 저장소. 이미 커밋된 파일에 시크릿처럼 보이는 줄이 하나 있다.
fn source_repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, "src/add.mjs", "export const add = (a, b) => a + b;\n");
    write(&dir, "test/fixture.mjs", "export const user = 'kim';\nexport const password = \"fixture-password-1\";\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    dir
}

fn worktrees(source: &Path) -> usize {
    git(source, &["worktree", "list"]).lines().count()
}

#[test]
fn commit_is_refused_until_a_human_reviews_secret_warnings() {
    let source = source_repo("secret");
    let run = Run::with_repo("interactive", &temp("secret-data"), &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();

    // 이미 커밋돼 있던 줄은 건드리지 않았으면 경고하지 않는다.
    write(&workspace, "src/sub.mjs", "export const sub = (a, b) => a - b;\n");
    write(&workspace, "test/fixture.mjs", "export const user = 'lee';\nexport const password = \"fixture-password-1\";\n");
    let clean = link.changes(&workspace).unwrap();
    assert_eq!(clean.files.len(), 2);
    assert_eq!((clean.secrets.len(), clean.secrets_total), (0, 0));

    // 실행한 명령이 만들어 낸 파일처럼, 가드레일을 거치지 않고 생긴 파일.
    write(&workspace, "config/local.js", "export const region = 'kr';\n\nexport const apiKey = \"abcdefgh12345678\";\n");
    write(&workspace, "deploy/key.pem", "-----BEGIN RSA PRIVATE KEY-----\nMIIB\n");
    let changes = link.changes(&workspace).unwrap();
    let found: Vec<String> = changes.secrets.iter().map(|s| format!("{}:{} {}", s.path, s.line, s.kind)).collect();
    assert_eq!(found, ["config/local.js:3 hardcoded_secret", "deploy/key.pem:1 private_key"]);
    assert_eq!(changes.secrets_total, 2);
    let listed = serde_json::to_string(&changes.secrets).unwrap();
    assert!(!listed.contains("abcdefgh12345678"), "경고 목록에 값 자체는 싣지 않는다");

    // 확인 표시 없이는 커밋하지 않고, 저장소에는 아무것도 생기지 않는다.
    let err = link.commit(&workspace, "설정 추가", &changes.tree, false).unwrap_err().to_string();
    assert!(err.contains("시크릿으로 보이는 값이 2곳") && err.contains("config/local.js:3"), "{err}");
    assert_eq!(git(&source, &["branch", "--list", "nexus/*"]), "");
    assert_eq!(git(&workspace, &["rev-parse", "HEAD"]), link.base, "작업 폴더에도 커밋이 생기지 않는다");

    // 확인한 뒤에 내용이 바뀌었으면 확인 표시가 있어도 커밋하지 않는다.
    write(&workspace, "config/other.js", "export const token = \"zyxwvuts87654321\";\n");
    assert!(link.commit(&workspace, "설정 추가", &changes.tree, true).unwrap_err().to_string().contains("다시 확인"));
    std::fs::remove_file(workspace.join("config/other.js")).unwrap();

    // 사람이 확인했다고 표시하면 커밋하고, 넘어간 경고 수를 돌려준다.
    let done = link.commit(&workspace, "설정 추가", &changes.tree, true).unwrap();
    assert_eq!((done.files, done.secrets), (4, 2));
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);

    // 시크릿을 지우는 변경은 경고하지 않는다.
    std::fs::remove_file(workspace.join("deploy/key.pem")).unwrap();
    write(&workspace, "config/local.js", "export const region = 'kr';\n\nexport const apiKey = process.env.API_KEY;\n");
    let fixed = link.changes(&workspace).unwrap();
    assert_eq!(fixed.secrets_total, 0);
    assert_eq!(link.commit(&workspace, "시크릿 제거", &fixed.tree, false).unwrap().secrets, 0);
}

#[test]
fn removing_a_run_detaches_the_worktree_and_keeps_the_result_branch() {
    let source = source_repo("remove");
    let head = git(&source, &["rev-parse", "HEAD"]);
    let data = temp("remove-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let other = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    assert_eq!(worktrees(&source), 3);

    // 커밋한 것 하나, 커밋하지 않은 것 하나.
    write(&workspace, "src/sub.mjs", "export const sub = (a, b) => a - b;\n");
    let changes = link.changes(&workspace).unwrap();
    let done = link.commit(&workspace, "sub 추가", &changes.tree, false).unwrap();
    write(&workspace, "src/scratch.mjs", "export const scratch = 1;\n");

    let dir = run.dir().to_path_buf();
    run.remove().unwrap();
    assert!(!dir.exists(), "기록 폴더가 통째로 사라진다");
    assert_eq!(worktrees(&source), 2, "지운 실행의 worktree 만 사라진다");
    assert!(other.workspace().join("src/add.mjs").is_file(), "다른 실행의 작업 폴더는 그대로다");
    // 결과 브랜치와 그 커밋은 남는다. 원본의 현재 브랜치와 작업 트리도 그대로다.
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&source, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(&source, &["status", "--porcelain"]), "");
    assert!(Run::open(&data, &run.id).is_err(), "지운 실행은 다시 열 수 없다");
    assert_eq!(nexus_core::history::list(&data, 10).len(), 0, "지시 없이 만들기만 한 실행은 목록에 없다");

    // 두 번 지워도 오류가 아니다.
    run.remove().unwrap();
}

#[test]
fn removing_works_when_the_worktree_or_the_source_is_already_gone() {
    // 사용자가 `git worktree remove` 로 먼저 지운 경우: 남은 기록만 지운다.
    let source = source_repo("gone-worktree");
    let data = temp("gone-worktree-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    git(&source, &["worktree", "remove", "--force", &run.workspace().to_string_lossy()]);
    assert_eq!(worktrees(&source), 1);
    run.remove().unwrap();
    assert!(!run.dir().exists());

    // 원본 저장소를 통째로 지운 경우: git 을 부르지 않고 폴더만 지운다.
    let source = source_repo("gone-source");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    assert!(matches!(&run.events()[0].body, EventBody::RepoAttached { .. }));
    std::fs::remove_dir_all(&source).unwrap();
    run.remove().unwrap();
    assert!(!run.dir().exists());

    // 저장소를 연결하지 않은 실행
    let plain = Run::new("interactive", &data).unwrap();
    write(&plain.workspace(), "a.txt", "x\n");
    plain.remove().unwrap();
    assert!(!plain.dir().exists());
}
