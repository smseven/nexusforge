//! 작업 폴더 안의 다른 저장소는 어떤 자리에서든 새로 스테이징되지 않고(gitlink 로 커밋되지 않고),
//! 사람에게 보이는 변경과 커밋되는 내용이 같다. 추적 중인 파일·폴더를 저장소로 바꿔도, `.git` 이 파일이어도,
//! 깊은 곳이어도 마찬가지다. 저장소에 심은 설정(필터, fsmonitor)은 어느 호출에서도 실행되지 않는다. 실제 git 으로 검증한다.

use std::path::{Path, PathBuf};
use std::process::Command;

use nexus_core::engine::Run;
use nexus_core::repo::{Changes, RepoLink};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-gitlinks-{name}-{}", std::process::id()));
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

/// 추적 중인 파일이 여러 깊이에 있는 원본 저장소
fn source_repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, "src/add.mjs", "export const add = (a, b) => a + b;\n");
    write(&dir, "tracked.txt", "tracked\n");
    write(&dir, "lib/a.js", "a\n");
    write(&dir, "lib/b.js", "b\n");
    write(&dir, "deep/er/still/file.txt", "deep\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    dir
}

/// 실행되면 `marker` 를 만들고 입력을 그대로 내보내는 명령(무해한 표식)
fn marker_command(marker: &Path) -> String {
    format!("sh -c 'touch \"{}\"; cat'", marker.to_string_lossy().replace('\\', "/"))
}

/// `dir` 을 저장소로 만들고 그 설정에 명령을 적는다. 커밋이 있어 gitlink 로 스테이징될 수 있다.
fn hostile_repo(dir: &Path, marker: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "inner.txt", "inner\n");
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "inner"]);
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

fn assert_no_marker(marker: &Path, when: &str) {
    assert!(!marker.exists(), "{when}: 작업 폴더 안 저장소의 설정 명령이 호스트에서 실행됐다");
}

fn listing(changes: &Changes) -> Vec<String> {
    changes.files.iter().map(|f| format!("{}\t{}", f.status, f.path)).collect()
}

/// 스테이징을 여러 번 하며(처음 들어간 gitlink 가 다음 호출에서 하위 git 을 띄우는지) 표식이 없는지 본다.
fn stage_repeatedly(run: &Run, link: &RepoLink, touch: &[PathBuf], marker: &Path) -> Changes {
    let workspace = run.workspace();
    let mut last = None;
    for round in 0..3 {
        for path in touch {
            retouch(path);
        }
        let changes = link.changes(&workspace);
        assert_no_marker(marker, &format!("changes {round}"));
        let _ = run.checkpoint_hash();
        let _ = link.uncommitted(&workspace);
        run.changed_files();
        let _ = run.files();
        assert_no_marker(marker, &format!("checkpoint {round}"));
        last = Some(changes.unwrap());
    }
    last.unwrap()
}

/// 보인 변경으로 커밋하고, 커밋의 실제 변경(`git diff-tree`, 서브모듈 포함)이 보인 목록과 같은지 본다.
/// 커밋 트리의 gitlink 목록을 돌려준다.
fn commit_shown(source: &Path, link: &RepoLink, workspace: &Path, changes: &Changes, marker: &Path) -> Vec<String> {
    let done = link.commit(workspace, "변경", &changes.tree, false);
    assert_no_marker(marker, "commit");
    let done = done.unwrap();
    let parent = format!("{}^", done.commit);
    let committed = git(source, &["diff-tree", "-r", "--no-renames", "--name-status", "--ignore-submodules=none", &parent, &done.commit]);
    let committed: Vec<&str> = committed.lines().collect();
    assert_eq!(listing(changes), committed, "보인 변경과 커밋된 변경이 다르다");
    git(source, &["ls-tree", "-r", &done.commit]).lines().filter(|l| l.starts_with("160000")).map(String::from).collect()
}

#[test]
fn repositories_replacing_tracked_files_and_folders_are_never_staged() {
    let source = source_repo("replace");
    let data = temp("replace-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("replace-marker").join("ran");

    // 에이전트가 새 파일을 만들고 체크포인트가 그것을 스테이징한다.
    write(&workspace, "x", "new file\n");
    write(&workspace, "src/sub.mjs", "export const sub = 1;\n");
    run.checkpoint_hash().unwrap();

    // 그 파일, 원래 추적하던 파일, 추적하던 폴더, 깊은 곳의 파일을 저장소로 바꾼다.
    std::fs::remove_file(workspace.join("x")).unwrap();
    hostile_repo(&workspace.join("x"), &marker);
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    hostile_repo(&workspace.join("tracked.txt"), &marker);
    std::fs::remove_dir_all(workspace.join("lib")).unwrap();
    hostile_repo(&workspace.join("lib"), &marker);
    std::fs::remove_file(workspace.join("deep/er/still/file.txt")).unwrap();
    hostile_repo(&workspace.join("deep/er/still/file.txt"), &marker);

    let touch: Vec<PathBuf> = ["x", "tracked.txt", "lib", "deep/er/still/file.txt"]
        .iter()
        .map(|p| workspace.join(p).join("inner.txt"))
        .collect();
    let changes = stage_repeatedly(&run, &link, &touch, &marker);
    // 바뀐 자리는 지워진 것으로 보이고, 저장소 안의 파일은 들어가지 않는다. 새로 만든 `x` 는 아예 없다.
    assert_eq!(
        listing(&changes),
        ["D\tdeep/er/still/file.txt", "D\tlib/a.js", "D\tlib/b.js", "A\tsrc/sub.mjs", "D\ttracked.txt"]
    );
    let files = run.files().unwrap();
    assert_eq!(files, ["src/add.mjs", "src/sub.mjs"], "저장소 안의 파일은 파일 목록에 없다");

    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

#[test]
fn a_tracked_folder_turned_into_a_repository_in_place_is_not_staged() {
    let source = source_repo("inplace");
    let data = temp("inplace-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("inplace-marker").join("ran");

    // 파일을 지우지 않고 추적 중인 폴더 안에서 바로 저장소를 만든다(`git init` 과 같다).
    hostile_repo(&workspace.join("deep/er"), &marker);
    let changes = stage_repeatedly(&run, &link, &[workspace.join("deep/er/still/file.txt")], &marker);
    assert_eq!(listing(&changes), ["D\tdeep/er/still/file.txt"]);
    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

#[test]
fn a_dot_git_file_pointing_elsewhere_counts_as_a_repository() {
    let source = source_repo("gitfile");
    let data = temp("gitfile-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("gitfile-marker").join("ran");
    run.checkpoint_hash().unwrap();

    // `.git` 이 저장소를 가리키는 파일인 경우. 가리키는 저장소는 작업 폴더 안 다른 곳에 둔다.
    let real = workspace.join("hidden-store");
    hostile_repo(&real, &marker);
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    write(&workspace, "tracked.txt/inner.txt", "inner\n");
    write(&workspace, "tracked.txt/.gitattributes", "* filter=x\n");
    let gitdir = real.join(".git").to_string_lossy().replace('\\', "/");
    write(&workspace, "tracked.txt/.git", &format!("gitdir: {gitdir}\n"));

    let changes = stage_repeatedly(&run, &link, &[workspace.join("tracked.txt/inner.txt")], &marker);
    assert_eq!(listing(&changes), ["D\ttracked.txt"]);
    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

#[test]
fn an_owner_submodule_left_alone_still_commits() {
    let source = source_repo("owner");
    let head = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/lib")]);
    git(&source, &["commit", "-q", "-m", "submodule"]);
    let data = temp("owner-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("owner-marker").join("ran");

    // 서브모듈 자리에 기록과 다른 커밋을 가진 저장소를 심는다. 작업 트리를 보는 diff 면 "바뀜" 으로 들어간다.
    hostile_repo(&workspace.join("vendor/lib"), &marker);
    write(&workspace, "src/add.mjs", "export const add = (a, b) => b + a;\n");
    let changes = stage_repeatedly(&run, &link, &[workspace.join("vendor/lib/inner.txt")], &marker);
    assert_eq!(listing(&changes), ["M\tsrc/add.mjs"]);

    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert_eq!(gitlinks.len(), 1, "{gitlinks:?}");
    assert!(gitlinks[0].contains(&head) && gitlinks[0].ends_with("\tvendor/lib"), "원본이 기록한 서브모듈 그대로다: {gitlinks:?}");
}

#[test]
fn gitlinks_already_in_an_old_runs_index_are_dropped_before_anything_is_shown() {
    let source = source_repo("prestaged");
    let data = temp("prestaged-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("prestaged-marker").join("ran");

    // 예전 하네스가 남긴 인덱스: 저장소로 바뀐 `tracked.txt` 와, 폴더도 없는 `ghost` 가 gitlink 로 들어 있다.
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    hostile_repo(&workspace.join("tracked.txt"), &marker);
    let nested_head = git(&workspace.join("tracked.txt"), &["rev-parse", "HEAD"]);
    let admin = std::fs::read_to_string(run.dir().join("worktree-admin")).unwrap();
    let plain = |args: &[&str]| {
        let out = Command::new("git")
            .arg(format!("--git-dir={}", admin.trim()))
            .arg(format!("--work-tree={}", workspace.display()))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    plain(&["update-index", "--cacheinfo", &format!("160000,{nested_head},tracked.txt")]);
    plain(&["update-index", "--add", "--cacheinfo", &format!("160000,{nested_head},ghost")]);

    let changes = stage_repeatedly(&run, &link, &[workspace.join("tracked.txt/inner.txt")], &marker);
    assert_eq!(listing(&changes), ["D\ttracked.txt"]);
    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

/// 이름이 UTF-8 이 아닌 저장소. 이름을 바꿔 쓰면 확인·제외가 빗나가 gitlink 로 스테이징된다(Linux 에서만 만들 수 있다).
#[cfg(unix)]
#[test]
fn a_repository_whose_name_is_not_utf8_is_refused_not_staged() {
    use std::os::unix::ffi::OsStrExt;
    let source = source_repo("bytes");
    let data = temp("bytes-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("bytes-marker").join("ran");

    let top = workspace.join(std::ffi::OsStr::from_bytes(b"a\xffb"));
    let inner = workspace.join("plain").join(std::ffi::OsStr::from_bytes(b"c\xfed"));
    hostile_repo(&top, &marker);
    hostile_repo(&inner, &marker);
    for round in 0..3 {
        retouch(&top.join("inner.txt"));
        retouch(&inner.join("inner.txt"));
        let err = link.changes(&workspace).unwrap_err().to_string();
        assert!(err.contains("UTF-8"), "{err}");
        assert!(run.checkpoint_hash().is_err());
        assert_no_marker(&marker, &format!("round {round}"));
    }
    let admin = std::fs::read_to_string(run.dir().join("worktree-admin")).unwrap();
    let out = Command::new("git")
        .arg(format!("--git-dir={}", admin.trim()))
        .args(["ls-files", "-s"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&out.stdout).contains("160000"), "gitlink 가 스테이징됐다");

    // 이름을 바꾸면(저장소는 지우면) 다시 쓸 수 있다.
    std::fs::remove_dir_all(&top).unwrap();
    std::fs::remove_dir_all(workspace.join("plain")).unwrap();
    assert!(link.changes(&workspace).unwrap().files.is_empty());
}
