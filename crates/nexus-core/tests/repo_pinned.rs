//! 하네스의 git 은 작업 폴더에서 저장소를 찾지 않고, 연결할 때 고정한 worktree 관리 폴더만 쓴다.
//! 에이전트는 컨테이너 안에서 작업 폴더를 마음대로 바꿀 수 있다. `.git` 을 바꾸거나 작업 폴더 안에 저장소를
//! 만들어도, 그 설정(필터, fsmonitor)이 호스트에서 실행되면 안 된다. 실제 git 으로 검증한다.

use std::path::{Path, PathBuf};
use std::process::Command;

use nexus_core::engine::Run;
use nexus_core::model::EventBody;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-pinned-{name}-{}", std::process::id()));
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

fn source_repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, "src/add.mjs", "export const add = (a, b) => a + b;\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    dir
}

/// 실행되면 `marker` 를 만들고 입력을 그대로 내보내는 명령(무해한 표식)
fn marker_command(marker: &Path) -> String {
    format!("sh -c 'touch \"{}\"; cat'", marker.to_string_lossy().replace('\\', "/"))
}

/// 에이전트가 컨테이너 안에서 할 수 있는 일: `dir` 에 저장소를 만들고 그 설정에 명령을 적는다.
fn plant_repo(dir: &Path, marker: &Path, commit: bool) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "inner.txt", "inner\n");
    if commit {
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "inner"]);
    }
    let command = marker_command(marker);
    git(dir, &["config", "filter.x.clean", &command]);
    git(dir, &["config", "filter.x.smudge", &command]);
    git(dir, &["config", "core.fsmonitor", &command]);
    write(dir, ".gitattributes", "* filter=x\n");
}

/// 내용은 그대로 두고 수정 시각만 바꾼다. git 이 파일을 다시 읽어 해시하게(필터를 거치게) 만든다.
fn retouch(path: &Path) {
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let text = std::fs::read(path).unwrap();
    std::fs::write(path, text).unwrap();
}

/// 체크포인트를 남기고 그 이벤트 번호를 돌려준다.
fn save(run: &Run) -> u64 {
    run.save_checkpoint("s1", "developer", false).unwrap();
    run.events().iter().rev().find(|e| matches!(e.body, EventBody::CheckpointSaved { .. })).unwrap().seq
}

fn assert_no_marker(marker: &Path, when: &str) {
    assert!(!marker.exists(), "{when}: 작업 폴더에 심은 git 설정의 명령이 호스트에서 실행됐다");
}

#[test]
fn a_replaced_dot_git_never_runs_on_the_host() {
    let source = source_repo("dotgit");
    let data = temp("dotgit-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let first = run.checkpoint_hash().unwrap().0;
    let saved = save(&run);
    let marker = temp("dotgit-marker").join("ran");

    // 작업 폴더의 `.git`(worktree 를 가리키는 파일)을 필터 설정을 가진 저장소로 바꾸고, 모든 파일에 그 필터를 건다.
    std::fs::remove_file(workspace.join(".git")).unwrap();
    plant_repo(&workspace, &marker, false);
    std::fs::remove_file(workspace.join("inner.txt")).unwrap();
    write(&workspace, "src/sub.mjs", "export const sub = (a, b) => a - b;\n");

    let files = run.files();
    assert_no_marker(&marker, "files");
    let hash = run.checkpoint_hash();
    assert_no_marker(&marker, "checkpoint");
    let changes = link.changes(&workspace);
    assert_no_marker(&marker, "changes");
    let uncommitted = link.uncommitted(&workspace);
    let changed = run.changed_files();
    let diff = link.diff_from_tree(&workspace, &first);
    assert_no_marker(&marker, "uncommitted/changed/diff");

    assert_eq!(files.unwrap(), [".gitattributes", "src/add.mjs", "src/sub.mjs"], "바뀐 .git 의 내용은 파일 목록에 없다");
    assert_eq!(hash.unwrap().1, 2);
    let changes = changes.unwrap();
    let listed: Vec<String> = changes.files.iter().map(|f| format!("{} {}", f.status, f.path)).collect();
    assert_eq!(listed, ["A .gitattributes", "A src/sub.mjs"]);
    assert_eq!(uncommitted.unwrap(), 2);
    assert_eq!(changed, [".gitattributes", "src/sub.mjs"]);
    assert!(diff.unwrap().contains("+export const sub"));

    // 커밋도 고정한 저장소로 한다. 결과 브랜치에는 바꾼 `.git` 의 내용이 들어가지 않는다.
    let done = link.commit(&workspace, "sub 추가", &changes.tree, false);
    assert_no_marker(&marker, "commit");
    let done = done.unwrap();
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);
    let tree = git(&source, &["ls-tree", "-r", "--name-only", &link.branch]);
    assert_eq!(tree.lines().collect::<Vec<_>>(), [".gitattributes", "src/add.mjs", "src/sub.mjs"]);

    // 체크포인트 되돌리기(인덱스에서 작업 폴더로 쓰는 쪽)도 마찬가지다.
    run.restore_checkpoint(saved).unwrap();
    assert_no_marker(&marker, "restore");
    assert!(!workspace.join("src/sub.mjs").exists());

    // 서버를 다시 시작한 뒤(기록으로 다시 연 실행)에도 고정한 저장소를 쓴다.
    write(&workspace, "src/mul.mjs", "export const mul = (a, b) => a * b;\n");
    let reopened = Run::open(&data, &run.id).unwrap();
    let relink = reopened.repo().unwrap();
    let pending = relink.changes(&reopened.workspace());
    assert_no_marker(&marker, "changes after reopen");
    let pending = pending.unwrap();
    assert!(pending.files.iter().any(|f| f.path == "src/mul.mjs"), "{:?}", pending.files);

    // 실행을 지울 때도 작업 폴더의 설정으로 git 을 돌리지 않는다. worktree 는 원본에서 빠진다.
    reopened.remove().unwrap();
    assert_no_marker(&marker, "remove");
    assert_eq!(git(&source, &["worktree", "list"]).lines().count(), 1);
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit, "결과 브랜치는 남긴다");
}

#[test]
fn runs_recorded_before_pinning_find_their_worktree_and_refuse_a_mismatch() {
    let source = source_repo("legacy");
    let data = temp("legacy-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let record = run.dir().join("worktree-admin");
    assert!(record.is_file(), "연결할 때 worktree 관리 폴더를 실행 기록 폴더에 남긴다");
    write(&run.workspace(), "src/sub.mjs", "export const sub = 1;\n");

    // 기록이 없는 예전 실행: 원본의 worktree 목록에서 이 작업 폴더를 찾는다.
    std::fs::remove_file(&record).unwrap();
    let reopened = Run::open(&data, &run.id).unwrap();
    let changes = reopened.repo().unwrap().changes(&reopened.workspace()).unwrap();
    assert_eq!(changes.files.len(), 1);

    // 다른 실행의 worktree 를 가리키면(이름이 다시 쓰였거나 기록이 틀렸으면) git 을 돌리지 않고 거절한다.
    let other = Run::with_repo("interactive", &data, &source).unwrap();
    let other_admin = std::fs::read_to_string(other.dir().join("worktree-admin")).unwrap();
    std::fs::write(&record, other_admin.trim()).unwrap();
    let marker = temp("legacy-marker").join("ran");
    std::fs::remove_file(run.workspace().join(".git")).unwrap();
    plant_repo(&run.workspace(), &marker, false);
    let reopened = Run::open(&data, &run.id).unwrap();
    let err = reopened.repo().unwrap().changes(&reopened.workspace()).unwrap_err().to_string();
    assert!(err.contains("worktree"), "{err}");
    assert!(reopened.files().is_err());
    assert_no_marker(&marker, "mismatch");

    // 원본 저장소에서 worktree 가 정리됐어도 작업 폴더로 저장소를 찾지 않고 거절한다.
    std::fs::remove_file(&record).unwrap();
    let admin = PathBuf::from(other_admin.trim());
    let mine = admin.parent().unwrap().read_dir().unwrap().flatten().map(|e| e.path()).find(|p| {
        std::fs::read_to_string(p.join("gitdir")).is_ok_and(|g| g.contains(run.id.as_str()))
    });
    std::fs::remove_dir_all(mine.expect("이 실행의 관리 폴더")).unwrap();
    let reopened = Run::open(&data, &run.id).unwrap();
    let err = reopened.repo().unwrap().checkpoint(&reopened.workspace()).unwrap_err().to_string();
    assert!(err.contains("worktree"), "{err}");
    assert_no_marker(&marker, "pruned");
    // 다른 실행은 그대로 쓸 수 있다.
    assert!(other.repo().unwrap().changes(&other.workspace()).is_ok());
}

#[test]
fn nested_repositories_in_the_workspace_never_run_their_config() {
    let source = source_repo("nested");
    // 원본 저장소의 서브모듈(gitlink). worktree 로 꺼내면 빈 폴더다.
    let head = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/lib")]);
    git(&source, &["commit", "-q", "-m", "submodule"]);
    let data = temp("nested-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let saved = save(&run);
    let marker = temp("nested-marker").join("ran");

    // 에이전트가 새 저장소와, 서브모듈 자리에 저장소를 만든다. 둘 다 커밋이 있고 설정에 명령이 적혀 있다.
    plant_repo(&workspace.join("nested"), &marker, true);
    plant_repo(&workspace.join("vendor/lib"), &marker, true);
    write(&workspace, "src/sub.mjs", "export const sub = 1;\n");

    // 두 번 이상 스테이징한다(처음에 인덱스에 들어간 gitlink 가 다음 호출에서 하위 저장소의 git 을 띄우는지 본다).
    let mut listings = Vec::new();
    for round in 0..3 {
        retouch(&workspace.join("nested/inner.txt"));
        retouch(&workspace.join("vendor/lib/inner.txt"));
        let changes = link.changes(&workspace);
        assert_no_marker(&marker, &format!("changes {round}"));
        let _ = run.checkpoint_hash();
        let _ = link.uncommitted(&workspace);
        run.changed_files();
        let _ = run.files();
        assert_no_marker(&marker, &format!("checkpoint {round}"));
        listings.push(changes.unwrap().files.iter().map(|f| format!("{} {}", f.status, f.path)).collect::<Vec<_>>());
    }
    for listed in listings {
        assert_eq!(listed, ["A src/sub.mjs"], "작업 폴더 안의 저장소는 스테이징하지 않는다");
    }
    let files = run.files().unwrap();
    assert!(!files.iter().any(|f| f.starts_with("nested") || f.starts_with("vendor")), "{files:?}");

    let changes = link.changes(&workspace).unwrap();
    let done = link.commit(&workspace, "sub", &changes.tree, false).unwrap();
    assert_no_marker(&marker, "commit");
    // 서브모듈은 원본이 기록한 커밋 그대로다.
    let entry = git(&source, &["ls-tree", &done.commit, "vendor/lib"]);
    assert!(entry.starts_with("160000 commit") && entry.contains(&head), "{entry}");
    assert_eq!(git(&source, &["ls-tree", "--name-only", &done.commit, "nested"]), "");

    run.restore_checkpoint(saved).unwrap();
    assert_no_marker(&marker, "restore");
    run.remove().unwrap();
    assert_no_marker(&marker, "remove");
}
