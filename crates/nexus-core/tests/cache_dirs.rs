//! 빌드 캐시 폴더(`CACHEDIR.TAG`)는 작업 결과가 아니다: 파일 목록, 체크포인트, 저장소 변경과 커밋에서 빠진다.

use std::path::{Path, PathBuf};
use std::process::Command;

use nexus_core::checkpoint;
use nexus_core::engine::Run;

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# test cache\n";

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-cachedir-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 소스, 태그가 붙은 캐시 둘, 그리고 서명이 틀린 가짜 표시가 든 폴더.
fn fill(workspace: &Path) {
    write(workspace, "src/main.rs", "fn main() {}\n");
    write(workspace, "target/CACHEDIR.TAG", TAG);
    write(workspace, "target/debug/app", "binary");
    write(workspace, ".cache/CACHEDIR.TAG", TAG);
    write(workspace, ".cache/go-build/00/abc", "cache");
    write(workspace, "notes/CACHEDIR.TAG", "not a real tag\n");
    write(workspace, "notes/todo.md", "- keep me\n");
}

#[test]
fn tagged_folders_are_not_part_of_an_empty_folder_run() {
    let run = Run::new("interactive", &temp("plain")).unwrap();
    let workspace = run.workspace();
    fill(&workspace);
    assert!(checkpoint::is_cache_dir(&workspace.join("target")));
    assert!(!checkpoint::is_cache_dir(&workspace.join("notes")), "서명이 틀린 표시는 캐시로 보지 않는다");
    assert_eq!(run.files().unwrap(), ["notes/CACHEDIR.TAG", "notes/todo.md", "src/main.rs"]);

    // 캐시가 바뀌어도 체크포인트 해시는 그대로다.
    let (before, count) = run.checkpoint_hash().unwrap();
    assert_eq!(count, 3);
    write(&workspace, "target/debug/app", "rebuilt");
    write(&workspace, ".cache/go-build/01/def", "more cache");
    assert_eq!(run.checkpoint_hash().unwrap().0, before);
    write(&workspace, "src/main.rs", "fn main() { println!(); }\n");
    assert_ne!(run.checkpoint_hash().unwrap().0, before);

    run.snapshot("t1").unwrap();
    let saved = run.dir().join("checkpoints/t1");
    assert!(saved.join("src/main.rs").is_file());
    assert!(!saved.join("target").exists() && !saved.join(".cache").exists(), "스냅샷에 캐시를 복사하지 않는다");
}

#[test]
fn tagged_folders_stay_out_of_repository_changes_and_commits() {
    let source = temp("repo");
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Tester"]);
    git(&source, &["config", "user.email", "tester@example.invalid"]);
    git(&source, &["config", "commit.gpgsign", "false"]);
    write(&source, "src/main.rs", "fn main() {}\n");
    write(&source, "web/page.tsx", "export default function Page() { return null; }\n");
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "first"]);

    let run = Run::with_repo("interactive", &temp("repo-data"), &source).unwrap();
    let workspace = run.workspace();
    let link = run.repo().unwrap().clone();
    fill(&workspace);
    // 추적 중인 폴더 안의 캐시, 새로 만든 폴더 안에 깊이 들어 있는 캐시.
    write(&workspace, "web/.next/CACHEDIR.TAG", TAG);
    write(&workspace, "web/.next/server/page.js", "compiled");
    write(&workspace, "web/page.tsx", "export default function Page() { return <main />; }\n");
    write(&workspace, "crates/extra/src/lib.rs", "pub fn x() {}\n");
    write(&workspace, "crates/extra/target/CACHEDIR.TAG", TAG);
    write(&workspace, "crates/extra/target/debug/libextra.rlib", "binary");

    let files = run.files().unwrap();
    assert_eq!(files, ["crates/extra/src/lib.rs", "notes/CACHEDIR.TAG", "notes/todo.md", "src/main.rs", "web/page.tsx"]);
    let changes = link.changes(&workspace).unwrap();
    let listed: Vec<String> = changes.files.iter().map(|f| format!("{} {}", f.status, f.path)).collect();
    assert_eq!(listed, ["A crates/extra/src/lib.rs", "A notes/CACHEDIR.TAG", "A notes/todo.md", "M web/page.tsx"]);
    assert!(!changes.diff.contains("compiled") && !changes.diff.contains("binary"));

    let done = link.commit(&workspace, "작업", &changes.tree, false).unwrap();
    assert_eq!(done.files, 4);
    let committed = git(&source, &["ls-tree", "-r", "--name-only", &link.branch]);
    assert!(!committed.contains("target/") && !committed.contains(".cache/") && !committed.contains(".next/"), "{committed}");
    // 캐시가 더 바뀌어도 커밋할 변경은 없다.
    write(&workspace, ".cache/go-build/02/ghi", "even more");
    write(&workspace, "web/.next/server/page.js", "recompiled");
    assert!(link.changes(&workspace).unwrap().files.is_empty());
}
