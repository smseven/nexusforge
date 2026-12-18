//! 서버가 물려받은 git 환경 변수(`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`)가 하네스의 git 을 다른 저장소로
//! 돌리지 못한다. 그래도 소유자 자신의 git 설정(전역 설정의 LFS 같은 필터)은 그대로 쓴다.
//! 경로 패턴·속성을 읽는 방식, 표준 출력을 돌리는 환경 변수도 하네스의 고정한 명령의 뜻을 바꾸지 못한다.
//! 프로세스 환경을 바꾸므로 이 파일에는 시험을 하나만 둔다.

use std::path::{Path, PathBuf};
use std::process::Command;

use nexus_core::engine::Run;

const REDIRECTS: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];

/// 소유자의 환경에 있을 수 있는, 경로 패턴·속성·표준 출력의 해석을 바꾸는 변수
const REINTERPRETS: [&str; 6] =
    ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS", "GIT_ATTR_SOURCE", "GIT_REDIRECT_STDOUT"];

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-gitenv-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 시험 쪽의 git 은 바꾼 환경을 물려받지 않는다.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for name in REDIRECTS.iter().chain(&REINTERPRETS) {
        cmd.env_remove(name);
    }
    let out = cmd.arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo(name: &str) -> PathBuf {
    let dir = temp(name);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Tester"]);
    git(&dir, &["config", "user.email", "tester@example.invalid"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), format!("{name}\n")).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", name]);
    dir
}

#[test]
fn inherited_git_environment_cannot_redirect_the_harness() {
    let source = repo("source");
    let decoy = repo("decoy");
    let decoy_head = git(&decoy, &["rev-parse", "HEAD"]);
    let index = temp("index").join("index");
    std::env::set_var("GIT_DIR", decoy.join(".git"));
    std::env::set_var("GIT_WORK_TREE", &decoy);
    std::env::set_var("GIT_INDEX_FILE", &index);

    let data = temp("data");
    let run = Run::with_repo("interactive", &data, &source);
    let run = run.unwrap();
    let link = run.repo().unwrap().clone();
    let workspace = run.workspace();
    assert_eq!(std::fs::read_to_string(workspace.join("a.txt")).unwrap().trim(), "source");
    std::fs::write(workspace.join("b.txt"), "b\n").unwrap();
    let changes = link.changes(&workspace).unwrap();
    assert_eq!(changes.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
    let done = link.commit(&workspace, "b", &changes.tree, false).unwrap();

    for name in REDIRECTS {
        std::env::remove_var(name);
    }
    assert_eq!(git(&source, &["rev-parse", &link.branch]), done.commit);
    assert_eq!(git(&decoy, &["rev-parse", "HEAD"]), decoy_head);
    assert_eq!(git(&decoy, &["branch", "--list", "nexus/*"]), "");
    assert!(!index.exists(), "물려받은 GIT_INDEX_FILE 을 쓰면 안 된다");

    // 소유자의 전역 설정에 있는 필터(예: git-lfs)는 작업 폴더의 .gitattributes 로 고른 파일에 그대로 쓰인다.
    let global = temp("global").join("gitconfig");
    std::fs::write(&global, "[filter \"upper\"]\n\tclean = tr a-z A-Z\n\tsmudge = cat\n").unwrap();
    std::env::set_var("GIT_CONFIG_GLOBAL", &global);
    std::fs::write(workspace.join(".gitattributes"), "*.up filter=upper\n").unwrap();
    std::fs::write(workspace.join("note.up"), "shout\n").unwrap();
    let changes = link.changes(&workspace).unwrap();
    let done = link.commit(&workspace, "up", &changes.tree, false).unwrap();
    assert_eq!(git(&source, &["show", &format!("{}:note.up", done.commit)]), "SHOUT");

    // 경로 패턴을 글자 그대로(또는 대소문자 무시, glob/noglob)로 읽게 하거나, 속성을 다른 곳에서 읽게 하거나,
    // 표준 출력을 파일로 돌려도(Windows) 작업 폴더 안의 저장소는 빠지고 보인 변경 그대로 커밋된다.
    let nested = workspace.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    std::fs::write(nested.join("inner.txt"), "inner\n").unwrap();
    git(&nested, &["add", "-A"]);
    git(&nested, &["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "inner"]);
    std::fs::write(workspace.join("c.txt"), "c\n").unwrap();
    let captured = temp("redirect").join("stdout.txt");
    for (name, value) in REINTERPRETS.iter().zip(["1", "1", "1", "1", "refs/heads/no-such-branch"]) {
        std::env::set_var(name, value);
    }
    std::env::set_var("GIT_REDIRECT_STDOUT", &captured);
    let attempt = link.changes(&workspace).and_then(|changes| link.commit(&workspace, "c", &changes.tree, false).map(|done| (changes, done)));
    for name in REINTERPRETS {
        std::env::remove_var(name);
    }
    let (changes, done) = attempt.unwrap();
    assert_eq!(changes.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["c.txt"]);
    let tree = git(&source, &["ls-tree", "-r", "--name-only", &done.commit]);
    assert_eq!(tree.lines().collect::<Vec<_>>(), [".gitattributes", "a.txt", "b.txt", "c.txt", "note.up"]);
    // 필터 설정은 끝까지 둔다. 지우면 git 이 필터 없이 note.up 을 다시 읽어 바뀐 파일로 볼 수 있다(Linux 의 git 2.34).
    std::env::remove_var("GIT_CONFIG_GLOBAL");
}
