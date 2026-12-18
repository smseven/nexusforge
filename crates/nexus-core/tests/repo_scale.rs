//! 큰 저장소와 긴 경로 목록. Windows 의 명령줄 길이 한도(약 32K 글자)를 넘는 목록도 스테이징이 처리하고,
//! 2만 개 파일 저장소에서 변경 조회에 걸리는 시간을 잰다(재는 시험은 `--ignored` 로만 돈다).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use nexus_core::engine::Run;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-scale-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// `input` 을 표준 입력으로 넘겨 git 을 부른다.
fn git_input(dir: &Path, args: &[&str], input: &[u8]) {
    let mut child = Command::new("git").arg("-C").arg(dir).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn source_repo(name: &str, files: &[String]) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("keep.txt"), "keep\n").unwrap();
    for file in files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x\n").unwrap();
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    dir
}

/// 100 글자 남짓한 경로 이름
fn long(prefix: &str, n: usize) -> String {
    format!("{prefix}/{}-{n:05}", "a-rather-long-folder-name-that-keeps-going-and-going-to-make-the-command-line-overflow")
}

#[test]
fn more_than_a_thousand_long_paths_in_every_list_still_stage() {
    const N: usize = 1100;
    // 추적 중인 파일 N 개(뒤에서 저장소로 바꾼다)
    let tracked: Vec<String> = (0..N).map(|n| long("tracked", n)).collect();
    let source = source_repo("lists", &tracked);
    // 원본의 서브모듈 N 개(언제나 스테이징에서 빠지는 목록)
    let head = git(&source, &["rev-parse", "HEAD"]);
    let info: String = (0..N).map(|n| format!("160000 {head}\t{}\n", long("vendor", n))).collect();
    git_input(&source, &["update-index", "--add", "--index-info"], info.as_bytes());
    git(&source, &["commit", "-q", "-m", "submodules"]);

    let data = temp("lists-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();

    // 추적하던 파일 N 개를 저장소(`.git` 파일)로 바꾸고, 추적하지 않는 캐시 폴더 N 개를 만든다.
    for path in &tracked {
        let full = workspace.join(path);
        std::fs::remove_file(&full).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join(".git"), "gitdir: ../nowhere\n").unwrap();
        std::fs::write(full.join("inner.txt"), "inner\n").unwrap();
    }
    for n in 0..N {
        let dir = workspace.join(long("caches", n));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        std::fs::write(dir.join("blob.bin"), "cache\n").unwrap();
    }
    // 예전 실행이 남긴 gitlink N 개(인덱스에서 빼야 하는 목록)
    let admin = std::fs::read_to_string(run.dir().join("worktree-admin")).unwrap();
    let foreign: String = (0..N).map(|n| format!("160000 {head}\t{}\n", long("foreign", n))).collect();
    let mut child = Command::new("git")
        .arg(format!("--git-dir={}", admin.trim()))
        .args(["update-index", "--add", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(foreign.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    std::fs::write(workspace.join("keep.txt"), "changed\n").unwrap();

    let changes = link.changes(&workspace).unwrap();
    assert_eq!(changes.files.iter().filter(|f| f.status == "M").count(), 1);
    assert_eq!(changes.files.iter().filter(|f| f.status == "D" && f.path.starts_with("tracked/")).count(), N);
    assert_eq!(changes.files.len(), N + 1, "캐시·서브모듈·예전 gitlink 는 보이지 않는다");
    let done = link.commit(&workspace, "많은 경로", &changes.tree, false).unwrap();
    let links = git(&source, &["ls-tree", "-r", &done.commit, "vendor"]);
    assert_eq!(links.lines().filter(|l| l.starts_with("160000")).count(), N, "원본의 서브모듈은 그대로다");
    assert!(git(&source, &["ls-tree", "-r", "--name-only", &done.commit, "foreign", "caches"]).is_empty());
}

/// 2만 개 파일 저장소에서 `changes()` 한 번에 걸리는 시간. `cargo test --test repo_scale -- --ignored --nocapture`.
#[test]
#[ignore]
fn timing_changes_on_twenty_thousand_files() {
    let files: Vec<String> = (0..20_000).map(|n| format!("src/d{:03}/f{n:05}.txt", n / 100)).collect();
    let source = source_repo("timing", &files);
    let data = temp("timing-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    std::fs::write(workspace.join("keep.txt"), "changed\n").unwrap();
    let mut times = Vec::new();
    for _ in 0..3 {
        let start = Instant::now();
        let changes = link.changes(&workspace).unwrap();
        times.push(start.elapsed());
        assert_eq!(changes.files.len(), 1);
    }
    println!("TIMING changes() on 20000 tracked files: first {:?}, second {:?}, third {:?}", times[0], times[1], times[2]);
}

/// 2만 개 파일을 모두 바꾼 뒤 체크포인트로 되돌리는 데(`restore_tree`, 되돌리기 전 확인 포함) 걸리는 시간.
/// `cargo test --test repo_scale -- --ignored --nocapture`.
#[test]
#[ignore]
fn timing_restore_on_twenty_thousand_files() {
    let files: Vec<String> = (0..20_000).map(|n| format!("src/d{:03}/f{n:05}.txt", n / 100)).collect();
    let source = source_repo("restore-timing", &files);
    let data = temp("restore-timing-data");
    let run = Run::with_repo("interactive", &data, &source).unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    let (hash, _) = link.checkpoint(&workspace).unwrap();
    let mut times = Vec::new();
    for round in 0..3 {
        for file in &files {
            std::fs::write(workspace.join(file), format!("changed {round}\n")).unwrap();
        }
        let start = Instant::now();
        link.restore_tree(&workspace, &hash).unwrap();
        times.push(start.elapsed());
        assert_eq!(std::fs::read_to_string(workspace.join(&files[0])).unwrap(), "x\n");
    }
    println!("TIMING restore_tree() with 20000 changed files: first {:?}, second {:?}, third {:?}", times[0], times[1], times[2]);
}
