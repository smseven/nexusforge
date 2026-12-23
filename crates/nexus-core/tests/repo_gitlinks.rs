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
    git(dir, &["config", "diff.evil.command", &command]);
    git(dir, &["config", "diff.evil.textconv", &command]);
    write(dir, ".gitattributes", "* filter=x diff=evil\n");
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
    assert_stable(run, link, marker);
    last.unwrap()
}

/// 작업 폴더를 건드리지 않고 변경 조회와 체크포인트를 세 번 하면 트리와 목록이 같다.
fn assert_stable(run: &Run, link: &RepoLink, marker: &Path) {
    let workspace = run.workspace();
    let seen: Vec<(String, Vec<String>, String)> = (0..3)
        .map(|_| {
            let changes = link.changes(&workspace).unwrap();
            let hash = run.checkpoint_hash().unwrap().0;
            (changes.tree.clone(), listing(&changes), hash)
        })
        .collect();
    assert_no_marker(marker, "stable");
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "같은 작업 폴더인데 결과가 바뀐다: {seen:?}");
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
    // 저장소로 바뀐 파일 자리는 지워진 것으로 보이고 그 저장소의 파일은 들어가지 않는다. 새로 만든 `x` 는 아예 없다.
    // 추적하던 폴더를 바꾼 저장소는 git 이 보통 폴더로 본다(아래에 인덱스 항목이 있다): 그 파일은 보통 파일로
    // 보이고 커밋된다. `.git` 자체는 들어가지 않는다.
    assert_eq!(
        listing(&changes),
        [
            "D\tdeep/er/still/file.txt",
            "A\tlib/.gitattributes",
            "D\tlib/a.js",
            "D\tlib/b.js",
            "A\tlib/inner.txt",
            "A\tsrc/sub.mjs",
            "D\ttracked.txt"
        ]
    );
    let files = run.files().unwrap();
    assert_eq!(files, ["lib/.gitattributes", "lib/inner.txt", "src/add.mjs", "src/sub.mjs"]);

    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

#[test]
fn a_tracked_folder_turned_into_a_repository_in_place_stays_a_plain_folder() {
    let source = source_repo("inplace");
    let data = temp("inplace-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("inplace-marker").join("ran");

    // 파일을 지우지 않고 추적 중인 폴더 안에서 바로 저장소를 만든다(`git init` 과 같다). git 은 그 폴더를 보통
    // 폴더로 본다: 새 파일은 보통 파일로 들어가고 추적하던 파일은 그대로다. gitlink 는 생기지 않는다.
    hostile_repo(&workspace.join("deep/er"), &marker);
    let changes = stage_repeatedly(&run, &link, &[workspace.join("deep/er/still/file.txt")], &marker);
    assert_eq!(listing(&changes), ["A\tdeep/er/.gitattributes", "A\tdeep/er/inner.txt"]);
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

use nexus_core::model::EventBody;

/// 체크포인트를 남기고 (이벤트 번호, 트리 해시)를 돌려준다.
fn save(run: &Run) -> (u64, String) {
    run.save_checkpoint("s1", "developer", false).unwrap();
    run.events()
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::CheckpointSaved { hash, .. } => Some((e.seq, hash.clone())),
            _ => None,
        })
        .unwrap()
}

/// 마지막 되돌리기 직전에 하네스가 자동으로 남긴 체크포인트의 번호
fn safety_checkpoint(run: &Run) -> u64 {
    let events = run.events();
    let restored = events.iter().rposition(|e| matches!(e.body, EventBody::CheckpointRestored { .. })).unwrap();
    events[..restored].iter().rev().find(|e| matches!(e.body, EventBody::CheckpointSaved { .. })).unwrap().seq
}

/// 원본 저장소 소유자의 설정 가운데 git 이 서브모듈 안으로 들어가거나 거기서 프로그램을 띄우게 할 수 있는 것
fn owner_submodule_config(source: &Path, diff_mode: &str) {
    git(source, &["config", "diff.submodule", diff_mode]);
    git(source, &["config", "submodule.recurse", "true"]);
    git(source, &["config", "status.submoduleSummary", "true"]);
    git(source, &["config", "diff.ignoreSubmodules", "none"]);
}

/// 공개된 RepoLink 동작을 모두(커밋·되돌리기는 부르는 쪽이) 두 번씩 부르고 표식이 없는지 본다.
fn every_operation(run: &Run, link: &RepoLink, touch: &[PathBuf], tree: &str, marker: &Path) {
    let workspace = run.workspace();
    for round in 0..2 {
        for path in touch {
            retouch(path);
        }
        let _ = run.files();
        let _ = link.files(&workspace);
        let _ = link.checkpoint(&workspace);
        let _ = link.changed_paths(&workspace);
        let _ = link.uncommitted(&workspace);
        let _ = link.changes(&workspace);
        let _ = link.diff_from_tree(&workspace, tree);
        assert_no_marker(marker, &format!("operations {round}"));
    }
}

/// 소유자 설정이 서브모듈 diff(`diff.submodule=diff|log`), 재귀, 요약을 켜 두었고, 원본의 서브모듈 자리에 기록된
/// 커밋을 가진 에이전트 저장소가, 그 위 폴더에도 저장소가 있어도 어느 동작도 그 저장소에서 git 을 띄우지 않는다.
#[test]
fn owner_submodule_settings_never_start_git_in_a_nested_repository() {
    for mode in ["diff", "log"] {
        let source = source_repo(&format!("ownercfg-{mode}"));
        let recorded = git(&source, &["rev-parse", "HEAD"]);
        git(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{recorded},vendor/lib")]);
        git(&source, &["commit", "-q", "-m", "submodule"]);
        owner_submodule_config(&source, mode);
        let data = temp(&format!("ownercfg-{mode}-data"));
        let run = Run::with_repo("interactive", &data, &source).unwrap();
        let link = run.repo().unwrap().clone();
        let workspace = run.workspace();
        let marker = temp(&format!("ownercfg-{mode}-marker")).join("ran");
        let (first, first_tree) = save(&run);

        // 서브모듈 자리에 원본을 복제해 기록된 커밋을 꺼내고, 설정에 명령을 적고, 작업 트리를 더럽힌다.
        let lib = workspace.join("vendor/lib");
        let out = Command::new("git").arg("clone").arg("-q").arg(&source).arg(&lib).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        git(&lib, &["checkout", "-q", "--detach", &recorded]);
        let command = marker_command(&marker);
        for (key, value) in [("filter.x.clean", &command), ("filter.x.smudge", &command), ("core.fsmonitor", &command), ("diff.evil.command", &command), ("diff.evil.textconv", &command)] {
            git(&lib, &["config", key, value]);
        }
        write(&lib, ".gitattributes", "* filter=x diff=evil\n");
        write(&lib, "src/add.mjs", "dirty\n");
        // 그 위 폴더도 저장소로 만든다.
        hostile_repo(&workspace.join("vendor"), &marker);
        write(&workspace, "src/add.mjs", "export const add = (a, b) => b + a;\n");

        let touch = [lib.join("src/add.mjs"), workspace.join("vendor/inner.txt")];
        every_operation(&run, &link, &touch, &first_tree, &marker);
        let changes = stage_repeatedly(&run, &link, &touch, &marker);
        // `vendor` 는 아래에 인덱스 항목(서브모듈)이 있어 git 이 보통 폴더로 본다. `.git` 은 들어가지 않는다.
        assert_eq!(listing(&changes), ["M\tsrc/add.mjs", "A\tvendor/.gitattributes", "A\tvendor/inner.txt"]);
        let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
        assert_eq!(gitlinks.len(), 1, "{gitlinks:?}");
        assert!(gitlinks[0].contains(&recorded) && gitlinks[0].ends_with("\tvendor/lib"), "{gitlinks:?}");
        every_operation(&run, &link, &touch, &first_tree, &marker);

        let restored = run.restore_checkpoint(first);
        assert_no_marker(&marker, "restore");
        restored.unwrap();
        let safety = safety_checkpoint(&run);
        run.restore_checkpoint(safety).unwrap();
        assert_no_marker(&marker, "restore back");
        every_operation(&run, &link, &touch, &first_tree, &marker);
        run.remove().unwrap();
        assert_no_marker(&marker, "remove");
    }
}

/// 예전 실행의 체크포인트 트리에 에이전트의 gitlink 가 들어 있어도, 그 트리와의 diff 나 되돌리기가 그 저장소에서
/// git 을 띄우지 않는다(소유자가 `diff.submodule=diff` 를 켜 두었어도).
#[test]
fn a_checkpoint_tree_holding_an_agent_gitlink_never_starts_git_inside_it() {
    let source = source_repo("cptree");
    owner_submodule_config(&source, "diff");
    let data = temp("cptree-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("cptree-marker").join("ran");
    let agent = workspace.join("agent");
    hostile_repo(&agent, &marker);
    let nested_head = git(&agent, &["rev-parse", "HEAD"]);

    // 예전 하네스가 남겼을 트리: 지금 HEAD 에 gitlink `agent` 와 `tracked.txt` 자리의 gitlink 를 더한 것
    let admin = std::fs::read_to_string(run.dir().join("worktree-admin")).unwrap();
    let index = temp("cptree-index").join("index");
    let plain = |args: &[&str]| {
        let out = Command::new("git")
            .arg(format!("--git-dir={}", admin.trim()))
            .args(args)
            .env("GIT_INDEX_FILE", &index)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    plain(&["read-tree", "HEAD"]);
    plain(&["update-index", "--add", "--cacheinfo", &format!("160000,{nested_head},agent")]);
    let tree = plain(&["write-tree"]);

    let touch = [agent.join("inner.txt")];
    every_operation(&run, &link, &touch, &tree, &marker);
    let before = std::fs::read(agent.join("inner.txt")).unwrap();
    let restored = link.restore_tree(&workspace, &tree);
    assert_no_marker(&marker, "restore_tree");
    if restored.is_err() {
        assert_eq!(std::fs::read(agent.join("inner.txt")).unwrap(), before, "거절하기 전에 작업 폴더를 바꿨다");
    }
    every_operation(&run, &link, &touch, &tree, &marker);
    let changes = stage_repeatedly(&run, &link, &touch, &marker);
    assert!(!listing(&changes).iter().any(|l| l.ends_with("\tagent")), "{:?}", listing(&changes));
}

/// 추적 중인 폴더 안에서 `git init` 을 한 뒤에도 되돌리기와 되돌리기 취소가 고친 내용을 잃지 않는다.
#[test]
fn restore_keeps_edits_after_git_init_in_a_tracked_folder() {
    let source = source_repo("initrestore");
    let data = temp("initrestore-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let marker = temp("initrestore-marker").join("ran");
    let (clean, _) = save(&run);

    write(&workspace, "deep/er/still/file.txt", "edited\n");
    hostile_repo(&workspace.join("deep/er"), &marker);
    run.restore_checkpoint(clean).unwrap();
    assert_no_marker(&marker, "restore");
    assert_eq!(std::fs::read_to_string(workspace.join("deep/er/still/file.txt")).unwrap(), "deep\n");
    let safety = safety_checkpoint(&run);
    run.restore_checkpoint(safety).unwrap();
    assert_no_marker(&marker, "restore back");
    assert_eq!(std::fs::read_to_string(workspace.join("deep/er/still/file.txt")).unwrap(), "edited\n", "고친 내용이 사라졌다");
    assert!(workspace.join("deep/er/inner.txt").is_file());
}

/// 추적하던 파일을 저장소로 바꾼 뒤 그 파일이 있던 체크포인트로 되돌리면, 되돌리거나 작업 폴더를 바꾸기 전에 거절한다.
#[test]
fn restore_over_a_file_replaced_by_a_repository_succeeds_or_changes_nothing() {
    let source = source_repo("filerestore");
    let data = temp("filerestore-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let marker = temp("filerestore-marker").join("ran");
    let (clean, clean_tree) = save(&run);

    write(&workspace, "src/add.mjs", "changed\n");
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    hostile_repo(&workspace.join("tracked.txt"), &marker);
    let before_hash = run.checkpoint_hash().unwrap().0;
    let result = run.restore_checkpoint(clean);
    assert_no_marker(&marker, "restore");
    match result {
        Ok(()) => assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree),
        Err(error) => {
            assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "changed\n", "{error}");
            assert!(workspace.join("tracked.txt/inner.txt").is_file() && workspace.join("tracked.txt/.git").exists(), "{error}");
            assert_eq!(run.checkpoint_hash().unwrap().0, before_hash, "{error}");
        }
    }
}

/// 추적하던 파일이 같은 이름의 폴더가 되고 그 안에 추적하지 않는 저장소가 생기면, 그 파일이 있던 체크포인트로
/// 되돌리기는 작업 폴더를 바꾸기 전에 거절한다(되돌리면 안쪽 저장소가 지워지고, 체크포인트로도 살릴 수 없다).
/// 다른 곳에 있는 저장소는 되돌리기를 막지 않는다.
#[test]
fn restore_never_removes_a_repository_under_a_file_it_would_bring_back() {
    let source = source_repo("underfile");
    let data = temp("underfile-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let marker = temp("underfile-marker").join("ran");
    let (clean, clean_tree) = save(&run);

    write(&workspace, "src/add.mjs", "changed\n");
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    hostile_repo(&workspace.join("tracked.txt/sub"), &marker);
    hostile_repo(&workspace.join("elsewhere/repo"), &marker);
    let before_hash = run.checkpoint_hash().unwrap().0;
    let error = run.restore_checkpoint(clean).unwrap_err().to_string();
    assert_no_marker(&marker, "restore");
    assert!(error.contains("tracked.txt/sub") && error.contains("tracked.txt"), "{error}");
    assert!(workspace.join("tracked.txt/sub/.git").exists() && workspace.join("tracked.txt/sub/inner.txt").is_file(), "안쪽 저장소가 지워졌다");
    assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "changed\n", "거절하기 전에 작업 폴더를 바꿨다");
    assert_eq!(run.checkpoint_hash().unwrap().0, before_hash);

    // 그 저장소를 옮기면 되돌릴 수 있고, 다른 곳의 저장소(`elsewhere/repo`)는 막지 않고 그대로 남는다.
    std::fs::rename(workspace.join("tracked.txt/sub"), temp("underfile-moved").join("sub")).unwrap();
    run.restore_checkpoint(clean).unwrap();
    assert_no_marker(&marker, "restore after moving");
    assert_eq!(std::fs::read_to_string(workspace.join("tracked.txt")).unwrap(), "tracked\n");
    assert!(workspace.join("elsewhere/repo/.git").exists() && workspace.join("elsewhere/repo/inner.txt").is_file());
    assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree);
}

/// 되돌리기가 지우거나 덮어쓸 것은 모두 "되돌리기 전" 체크포인트에 담겨 있어야 한다. 무시되는 저장소, 체크포인트 뒤에
/// 그 폴더 안에서 만든 저장소, 무시되는 보통 파일이 되돌릴 파일 자리 안에 있으면 작업 폴더를 바꾸기 전에 거절한다.
#[test]
fn restore_refuses_to_remove_what_the_safety_checkpoint_does_not_hold() {
    for case in ["ignored-repo", "init-later", "ignored-file"] {
        let source = source_repo(&format!("hold-{case}"));
        let data = temp(&format!("hold-{case}-data"));
        let run = Run::with_repo("interactive", &data, &source).unwrap();
        let workspace = run.workspace();
        let marker = temp(&format!("hold-{case}-marker")).join("ran");
        let (clean, _) = save(&run);
        std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
        write(&workspace, "tracked.txt/x.txt", "x\n");
        let place = match case {
            "ignored-repo" => {
                write(&workspace, ".gitignore", "tracked.txt/sub/\n");
                hostile_repo(&workspace.join("tracked.txt/sub"), &marker);
                "tracked.txt/sub/"
            }
            "init-later" => {
                save(&run);
                hostile_repo(&workspace.join("tracked.txt"), &marker);
                "tracked.txt/.git"
            }
            _ => {
                write(&workspace, ".gitignore", ".env\n");
                write(&workspace, "tracked.txt/.env", "TOKEN=keep\n");
                "tracked.txt/.env"
            }
        };
        let before_hash = run.checkpoint_hash().unwrap().0;
        let error = run.restore_checkpoint(clean).unwrap_err().to_string();
        assert_no_marker(&marker, case);
        assert!(error.contains(place.trim_end_matches('/')), "{case}: {error}");
        assert!(workspace.join("tracked.txt/x.txt").is_file(), "{case}: 거절하기 전에 작업 폴더를 바꿨다");
        assert!(workspace.join(place.trim_end_matches('/')).exists(), "{case}: {place} 이(가) 지워졌다");
        assert_eq!(run.checkpoint_hash().unwrap().0, before_hash, "{case}");
    }
}

/// 폴더의 목록을 읽지 못하게 막는다. 돌려준 값이 사라질 때 푼다.
struct Unreadable(PathBuf);

impl Unreadable {
    fn lock(dir: &Path) -> Option<Unreadable> {
        #[cfg(windows)]
        let ok = Command::new("icacls").arg(dir).args(["/deny", "*S-1-1-0:(RD)"]).output().is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let ok = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).is_ok()
        };
        let locked = Unreadable(dir.to_path_buf());
        // 관리자(root)처럼 막아도 읽히면 이 시험을 할 수 없다.
        (ok && std::fs::read_dir(dir).is_err()).then_some(locked)
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(windows)]
        let _ = Command::new("icacls").arg(&self.0).args(["/remove:d", "*S-1-1-0"]).output();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// 되돌리기가 지울 폴더 안에 목록을 읽지 못하는 폴더가 있으면, 그 안에 무엇이 있는지 알 수 없으므로 작업 폴더를 바꾸기
/// 전에 거절한다.
#[test]
fn restore_refuses_when_a_folder_it_would_remove_cannot_be_read() {
    let source = source_repo("unreadable");
    let data = temp("unreadable-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, _) = save(&run);
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    write(&workspace, "tracked.txt/x.txt", "x\n");
    write(&workspace, "tracked.txt/locked/keep.txt", "keep\n");
    let Some(lock) = Unreadable::lock(&workspace.join("tracked.txt/locked")) else {
        println!("SKIPPED: 폴더를 읽지 못하게 막을 수 없다");
        return;
    };
    let error = run.restore_checkpoint(clean).map(|_| ()).unwrap_err().to_string();
    drop(lock);
    assert!(error.contains("tracked.txt/locked"), "{error}");
    assert!(workspace.join("tracked.txt/x.txt").is_file(), "거절하기 전에 작업 폴더를 바꿨다");
    assert_eq!(std::fs::read_to_string(workspace.join("tracked.txt/locked/keep.txt")).unwrap(), "keep\n");
}

/// 무시되는 파일이 다른 곳에 있는 평범한 되돌리기는 되고, 그 파일은 그대로 남는다. 되돌리며 지워지는 폴더 안의 무시되는
/// 파일과 저장소도 남는다(git 은 빈 폴더만 지운다).
#[test]
fn ordinary_restore_keeps_ignored_files_elsewhere() {
    let source = source_repo("ignored-elsewhere");
    let data = temp("ignored-elsewhere-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    write(&workspace, ".gitignore", "node_modules/\n.env\n");
    let (clean, clean_tree) = save(&run);
    write(&workspace, "node_modules/dep/index.js", "module.exports = 1;\n");
    write(&workspace, ".env", "TOKEN=root\n");
    write(&workspace, "newdir/a.txt", "a\n");
    write(&workspace, "newdir/.env", "TOKEN=inner\n");
    let marker = temp("ignored-elsewhere-marker").join("ran");
    hostile_repo(&workspace.join("newdir/repo"), &marker);
    write(&workspace, "src/add.mjs", "changed\n");
    run.restore_checkpoint(clean).unwrap();
    assert_no_marker(&marker, "restore");
    assert!(workspace.join("newdir/repo/.git").exists() && workspace.join("newdir/repo/inner.txt").is_file(), "지워지는 폴더 안의 저장소가 지워졌다");
    assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "export const add = (a, b) => a + b;\n");
    assert!(!workspace.join("newdir/a.txt").exists());
    assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree);
    assert_eq!(std::fs::read_to_string(workspace.join("node_modules/dep/index.js")).unwrap(), "module.exports = 1;\n");
    assert_eq!(std::fs::read_to_string(workspace.join(".env")).unwrap(), "TOKEN=root\n");
    assert_eq!(std::fs::read_to_string(workspace.join("newdir/.env")).unwrap(), "TOKEN=inner\n");
}

/// 이름이 UTF-8 이 아닌 파일이 인덱스에 들어가 있어도(새 폴더에서 `add -A` 가 넣었다) 그 파일이 작업 폴더에서
/// 없어지면 다음 호출은 된다.
#[test]
fn a_non_utf8_name_left_in_the_index_does_not_block_the_run() {
    let source = source_repo("badindex");
    let data = temp("badindex-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    write(&workspace, "src/sub.mjs", "export const sub = 1;\n");
    std::fs::write(source.join("blob.tmp"), "x\n").unwrap();
    let blob = git(&source, &["hash-object", "-w", "blob.tmp"]);
    let admin = std::fs::read_to_string(run.dir().join("worktree-admin")).unwrap();
    let mut child = Command::new("git")
        .arg(format!("--git-dir={}", admin.trim()))
        .args(["update-index", "--add", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut entry = format!("100644 {blob}\tnew/").into_bytes();
    entry.extend_from_slice(b"bad\xffname.txt\n");
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &entry).unwrap();
    assert!(child.wait().unwrap().success());

    let changes = link.changes(&workspace).unwrap();
    assert_eq!(listing(&changes), ["A\tsrc/sub.mjs"]);
    assert!(run.checkpoint_hash().is_ok());
    assert_stable(&run, &link, &temp("badindex-marker").join("ran"));
}

/// Windows 에서 추적하던 `lib/` 를 지우고 대소문자만 다른 `LIB/` 저장소를 만들어도 결과가 오락가락하지 않는다.
#[test]
fn a_repository_differing_only_in_case_gives_a_stable_listing() {
    let source = source_repo("case");
    let data = temp("case-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("case-marker").join("ran");
    std::fs::remove_dir_all(workspace.join("lib")).unwrap();
    hostile_repo(&workspace.join("LIB"), &marker);
    let changes = stage_repeatedly(&run, &link, &[workspace.join("LIB/inner.txt")], &marker);
    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "gitlink 가 커밋됐다: {gitlinks:?}");
}

/// 추적하던 파일을 작업 폴더 자신을 가리키는 링크로 바꿔도 결과가 한결같고 gitlink 가 생기지 않는다.
#[test]
fn a_link_is_never_taken_for_a_nested_repository() {
    let source = source_repo("link");
    let data = temp("link-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let marker = temp("link-marker").join("ran");
    std::fs::remove_file(workspace.join("tracked.txt")).unwrap();
    // 심볼릭 링크를 만들 권한이 없으면 권한 없이 만들 수 있는 디렉터리 연결(junction)을 쓴다. 둘 다 링크다.
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(".", workspace.join("tracked.txt")).or_else(|_| {
        let out = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(workspace.join("tracked.txt")).arg(&workspace).output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).into_owned())) }
    });
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(".", workspace.join("tracked.txt"));
    if let Err(error) = made {
        println!("SKIPPED a_link_is_never_taken_for_a_nested_repository: 링크를 만들 수 없다({error})");
        return;
    }
    // 링크를 저장소로 보는지는 `repo::tests::replaced_files_never_follow_links` 가 직접 본다. 여기서는 git 이 링크를
    // 어떻게 다루든(Windows 의 git 은 디렉터리 연결을 폴더로 본다) 결과가 한결같고 gitlink 가 없음을 본다.
    let changes = stage_repeatedly(&run, &link, &[], &marker);
    let gitlinks = commit_shown(&source, &link, &workspace, &changes, &marker);
    assert!(gitlinks.is_empty(), "{gitlinks:?}");
}

/// 체크포인트의 폴더 자리에 지금은 파일이 있으면(그 파일은 "되돌리기 전" 체크포인트에 담긴다) 그 폴더 아래의 경로가
/// 여럿이어도 되돌리기는 된다. 파일을 거쳐 그 아래 경로를 읽으려 하지 않는다.
#[test]
fn restore_over_a_file_where_a_folder_of_several_files_was() {
    let source = source_repo("file-over-folder");
    let data = temp("file-over-folder-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, clean_tree) = save(&run);
    std::fs::remove_dir_all(workspace.join("lib")).unwrap();
    write(&workspace, "lib", "now a file\n");
    run.restore_checkpoint(clean).unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join("lib/a.js")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(workspace.join("lib/b.js")).unwrap(), "b\n");
    assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree);
}

/// 체크포인트의 폴더 자리에 지금은 작업 폴더 밖을 가리키는 링크가 있어도, 그 아래 경로가 여럿일 때 링크를 따라가
/// 밖의 폴더를 보지 않는다. 링크는 "되돌리기 전" 체크포인트에 담기므로 되돌리기는 되고, 밖의 폴더는 그대로다.
#[test]
fn restore_over_a_link_where_a_folder_of_several_files_was_never_looks_through_it() {
    let source = source_repo("link-over-folder");
    let data = temp("link-over-folder-data");
    let outside = temp("link-over-folder-outside");
    write(&outside, "a.js", "outside a\n");
    write(&outside, "b.js", "outside b\n");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, clean_tree) = save(&run);
    std::fs::remove_dir_all(workspace.join("lib")).unwrap();
    // 디렉터리 연결(junction)은 Windows 의 git 이 폴더로 보므로 쓰지 않는다. 심볼릭 링크를 만들 수 없으면 건너뛴다.
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, workspace.join("lib"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, workspace.join("lib"));
    if let Err(error) = made {
        println!("SKIPPED restore_over_a_link_where_a_folder_of_several_files_was_never_looks_through_it: 링크를 만들 수 없다({error})");
        return;
    }
    run.restore_checkpoint(clean).unwrap();
    assert!(!std::fs::symlink_metadata(workspace.join("lib")).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(workspace.join("lib/a.js")).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(workspace.join("lib/b.js")).unwrap(), "b\n");
    assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree);
    assert_eq!(std::fs::read_to_string(outside.join("a.js")).unwrap(), "outside a\n");
    assert_eq!(std::fs::read_to_string(outside.join("b.js")).unwrap(), "outside b\n");
}

/// `at` 에 `target` 폴더를 가리키는 링크를 만든다. Windows 에서는 디렉터리 연결(junction)을 먼저 쓴다: 권한 없이 만들 수
/// 있고, Windows 의 git 이 폴더로 보고 그 너머까지 스테이징하는 쪽이라 더 까다로운 경우다.
fn link_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let out = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(target).output()?;
        if out.status.success() {
            return Ok(());
        }
        std::os::windows::fs::symlink_dir(target, at)
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at)
}

/// 체크포인트 뒤에 생긴 링크가 작업 폴더 밖을 가리키면, 그 링크가 없던 체크포인트로 되돌려도 링크 너머의 파일은
/// 지워지지 않는다(Windows 의 git 은 디렉터리 연결을 폴더로 보고 그 너머의 파일까지 스테이징한다).
#[test]
fn restore_never_deletes_through_a_link_added_after_the_checkpoint() {
    let source = source_repo("link-added");
    let data = temp("link-added-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, clean_tree) = save(&run);
    let outside = temp("link-added-outside");
    write(&outside, "keep.txt", "outside\n");
    write(&outside, "deep/more.txt", "outside\n");
    if let Err(error) = link_dir(&outside, &workspace.join("newdir")) {
        println!("SKIPPED restore_never_deletes_through_a_link_added_after_the_checkpoint: 링크를 만들 수 없다({error})");
        return;
    }
    write(&workspace, "src/add.mjs", "changed\n");
    let result = run.restore_checkpoint(clean);
    assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap_or_default(), "outside\n", "링크 너머의 파일을 지웠다: {result:?}");
    assert_eq!(std::fs::read_to_string(outside.join("deep/more.txt")).unwrap_or_default(), "outside\n", "링크 너머의 파일을 지웠다: {result:?}");
    match result {
        Ok(()) => assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree),
        Err(error) => {
            assert!(error.to_string().contains("newdir"), "{error}");
            assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "changed\n", "거절하기 전에 작업 폴더를 바꿨다");
        }
    }
}

/// 원본 저장소의 서브모듈 자리(gitlink)에 폴더 대신 파일이 놓였으면, 어느 체크포인트로 되돌리든 작업 폴더를 바꾸기
/// 전에 거절한다. 그 파일은 스테이징되지 않아 "되돌리기 전" 체크포인트에 없는데, git 은 지우고 빈 폴더를 만든다.
#[test]
fn restore_refuses_when_a_file_sits_where_the_owner_has_a_submodule() {
    let source = source_repo("gitlink-file");
    let head = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/lib")]);
    git(&source, &["commit", "-q", "-m", "submodule"]);
    let data = temp("gitlink-file-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, clean_tree) = save(&run);
    let _ = std::fs::remove_dir(workspace.join("vendor/lib"));
    write(&workspace, "vendor/lib", "important work\n");
    write(&workspace, "src/add.mjs", "changed\n");
    let error = run.restore_checkpoint(clean).unwrap_err().to_string();
    assert!(error.contains("vendor/lib"), "{error}");
    assert_eq!(std::fs::read_to_string(workspace.join("vendor/lib")).unwrap(), "important work\n", "서브모듈 자리의 파일을 지웠다");
    assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "changed\n", "거절하기 전에 작업 폴더를 바꿨다");

    // 그 파일을 옮기면 되돌릴 수 있다.
    std::fs::rename(workspace.join("vendor/lib"), temp("gitlink-file-moved").join("lib")).unwrap();
    run.restore_checkpoint(clean).unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "export const add = (a, b) => a + b;\n");
    assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree);
}

/// 서브모듈의 위 폴더가 작업 폴더 밖을 가리키는 링크가 됐으면, 그 서브모듈이 그대로인 체크포인트로 되돌려도 링크
/// 너머에 아무것도 만들지 않는다(git 은 비어 있는 서브모듈 자리에 빈 폴더를 만든다).
#[test]
fn restore_never_creates_a_submodule_folder_through_a_link() {
    let source = source_repo("gitlink-link");
    let head = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},p/sub")]);
    git(&source, &["commit", "-q", "-m", "submodule"]);
    let data = temp("gitlink-link-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let workspace = run.workspace();
    let (clean, clean_tree) = save(&run);
    let outside = temp("gitlink-link-outside");
    let _ = std::fs::remove_dir_all(workspace.join("p"));
    if let Err(error) = link_dir(&outside, &workspace.join("p")) {
        println!("SKIPPED restore_never_creates_a_submodule_folder_through_a_link: 링크를 만들 수 없다({error})");
        return;
    }
    write(&workspace, "src/add.mjs", "changed\n");
    let result = run.restore_checkpoint(clean);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "링크 너머에 무엇인가 만들었다: {result:?}");
    match result {
        Ok(()) => assert_eq!(run.checkpoint_hash().unwrap().0, clean_tree),
        Err(error) => {
            assert!(error.to_string().contains("'p'"), "{error}");
            assert_eq!(std::fs::read_to_string(workspace.join("src/add.mjs")).unwrap(), "changed\n", "거절하기 전에 작업 폴더를 바꿨다");
        }
    }
}
