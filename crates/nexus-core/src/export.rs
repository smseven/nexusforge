//! 작업 결과 꺼내기: ZIP 으로 묶기, 고른 폴더로 복사하기, 탐색기나 편집기로 열기.
//! 사람이 파일 탭에서 요청했을 때만 부른다. 파일 목록은 실행의 목록(`Run::files`)이라 빌드 캐시와 링크는 빠진다.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

use crate::guardrails::resolve_within;

/// ZIP 으로 묶을 수 있는 최대 크기(압축 전). 넘으면 폴더로 내보내게 한다.
const ARCHIVE_LIMIT: u64 = 500 * 1024 * 1024;

/// 작업 폴더의 파일을 ZIP 하나로 묶는다.
pub fn archive(workspace: &Path, files: &[String]) -> Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut total = 0u64;
    for rel in files {
        let path = resolve_within(workspace, rel).map_err(|v| anyhow!("'{rel}': {}", v.detail))?;
        total += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if total > ARCHIVE_LIMIT {
            bail!("작업 결과가 너무 커서 ZIP 으로 묶을 수 없습니다({}MB 초과). 폴더로 내보내세요", ARCHIVE_LIMIT / 1_048_576);
        }
        zip.start_file(rel.as_str(), options)?;
        zip.write_all(&std::fs::read(&path).with_context(|| format!("{rel} 을(를) 읽지 못했습니다"))?)?;
    }
    Ok(zip.finish()?.into_inner())
}

/// 작업 폴더의 파일을 `parent` 아래의 새 폴더(`nexusforge-<실행 id>`)로 복사하고 그 경로를 돌려준다.
/// 이미 있으면 번호를 붙인다. 있던 파일을 덮어쓰지 않는다.
pub fn copy_to(workspace: &Path, files: &[String], parent: &Path, run_id: &str) -> Result<PathBuf> {
    crate::folders::reject_unc(parent)?;
    if !parent.is_absolute() || !parent.is_dir() {
        bail!("내보낼 폴더를 찾을 수 없습니다: {}", parent.display());
    }
    if parent.canonicalize()?.starts_with(workspace.canonicalize()?) {
        bail!("작업 폴더 안으로는 내보낼 수 없습니다");
    }
    let target = (1..1000)
        .map(|n| parent.join(if n == 1 { format!("nexusforge-{run_id}") } else { format!("nexusforge-{run_id}-{n}") }))
        .find(|p| !p.exists())
        .ok_or_else(|| anyhow!("내보낼 폴더 이름을 정하지 못했습니다"))?;
    std::fs::create_dir(&target).with_context(|| format!("폴더를 만들지 못했습니다: {}", target.display()))?;
    for rel in files {
        let source = resolve_within(workspace, rel).map_err(|v| anyhow!("'{rel}': {}", v.detail))?;
        let dest = target.join(rel);
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::copy(&source, &dest).with_context(|| format!("{rel} 을(를) 복사하지 못했습니다"))?;
    }
    Ok(target)
}

/// 작업 폴더를 여는 프로그램
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Opener {
    /// 파일 탐색기
    Folder,
    /// VS Code (`code` 명령)
    Editor,
}

/// PATH 에서 `code` 실행 파일을 찾는다. 이름만 주고 실행하면 지금 폴더의 같은 이름 파일이 실행될 수 있어 전체 경로를 쓴다.
fn find_editor() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["code.cmd", "code.exe"] } else { &["code"] };
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

/// 편집기로 열기 전에 살펴보는 폴더의 최대 수. 넘으면 끝까지 보지 못했다고 알린다(확인 없이 열지 않는다).
pub const EDITOR_SCAN_LIMIT: usize = 20_000;

/// VS Code 의 git 기능은 작업 영역을 신뢰하면 폴더에서 찾은 git 저장소의 설정(필터, fsmonitor 등)대로 git 을
/// 실행한다. 그래서 편집기로 열기 전에 작업 폴더에서 에이전트가 만들었을 수 있는 저장소의 자리(`.git`)를 찾는다.
/// 맨 위의 `.git` 은 `pinned_root`(저장소를 연결한 실행에서 하네스가 만든 그대로인 것, `RepoLink::pinned_dot_git`)이면
/// 빼고, 그 밖의 `.git`(파일이든 폴더든 링크든)은 모두 돌려준다. `.git` 없이 폴더 자체가 저장소 모양인 곳
/// ([`is_git_directory`], 맨 위는 `pinned_root` 가 아닐 때만)은 그 폴더(`/` 로 끝남, 맨 위는 `./`)를 돌려준다.
/// 링크는 따라가지 않고, 빌드 캐시나 `node_modules` 도 건너뛰지 않는다. 폴더가 [`EDITOR_SCAN_LIMIT`] 개를 넘으면 그 사실을
/// 한 줄로 더한다.
pub fn agent_repositories(workspace: &Path, pinned_root: bool) -> Vec<String> {
    let is_dot_git = |name: &str| if cfg!(windows) { name.eq_ignore_ascii_case(".git") } else { name == ".git" };
    let mut found = Vec::new();
    let mut pending = vec![(workspace.to_path_buf(), String::new())];
    let mut visited = 0;
    while let Some((dir, rel)) = pending.pop() {
        visited += 1;
        if visited > EDITOR_SCAN_LIMIT {
            found.push(format!("(폴더가 {EDITOR_SCAN_LIMIT}개를 넘어 끝까지 확인하지 못했습니다)"));
            break;
        }
        // git 은 폴더마다 `.git` 다음으로 그 폴더 자체가 저장소인지 본다. 맨 위에 하네스의 `.git` 이 있으면 그것을 먼저 쓴다.
        if !(rel.is_empty() && pinned_root) && is_git_directory(&dir) {
            found.push(if rel.is_empty() { "./".to_string() } else { rel.clone() });
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if is_dot_git(&name) {
                if !(rel.is_empty() && pinned_root) {
                    found.push(format!("{rel}{name}"));
                }
            } else if kind.is_dir() {
                // 링크(디렉터리 연결 포함)는 `is_dir` 이 아니다. 따라가지 않는다.
                pending.push((entry.path(), format!("{rel}{name}/")));
            }
        }
    }
    found.sort();
    found
}

/// `dir` 이 `.git` 없이도 git 이 저장소로 쓰는 폴더인지. git 의 `is_git_directory` 기준을 따른다: `HEAD` 가 올바른 참조이고,
/// `commondir` 이 있거나 `objects` 와 `refs` 가 있다. `commondir` 이 가리키는 곳은 따라가지 않고 있으면 저장소로 센다
/// (더 많이 알리는 쪽). 링크는 따라가지 않고 링크 자체도 자리로 센다.
fn is_git_directory(dir: &Path) -> bool {
    let present = |name: &str| std::fs::symlink_metadata(dir.join(name)).is_ok();
    valid_head(&dir.join("HEAD")) && (present("commondir") || (present("objects") && present("refs")))
}

/// git 의 `validate_headref` 기준: `refs/` 를 가리키는 링크, `ref: refs/...` 이거나 커밋 번호(16진 40자로 시작)인 파일.
/// 다른 곳을 가리키는 링크는 git 이 따라가 읽으므로 올바른 것으로 센다(더 많이 알리는 쪽).
fn valid_head(head: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(head) else { return false };
    if meta.file_type().is_symlink() {
        return true;
    }
    if !meta.is_file() {
        return false;
    }
    let Ok(bytes) = std::fs::read(head) else { return false };
    let text = &bytes[..bytes.len().min(256)];
    if let Some(rest) = text.strip_prefix(b"ref:") {
        let rest = rest.trim_ascii_start();
        return rest.starts_with(b"refs/");
    }
    // git 은 앞의 40자가 16진수면 뒤는 보지 않는다.
    text.len() >= 40 && text[..40].iter().all(u8::is_ascii_hexdigit)
}

/// 작업 폴더를 연다. 경로는 하네스가 정한 것이고, 셸을 거치지 않고 인자 하나로 넘긴다.
pub fn open(workspace: &Path, opener: Opener) -> Result<()> {
    if !workspace.is_dir() {
        bail!("작업 폴더가 없습니다");
    }
    let path = std::path::absolute(workspace)?;
    let mut command = match opener {
        Opener::Folder if cfg!(windows) => Command::new("explorer.exe"),
        Opener::Folder if cfg!(target_os = "macos") => Command::new("open"),
        Opener::Folder => Command::new("xdg-open"),
        Opener::Editor => Command::new(find_editor().ok_or_else(|| {
            anyhow!("VS Code 의 'code' 명령을 찾을 수 없습니다. VS Code 를 설치하고 PATH 에 추가하세요")
        })?),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // 탐색기는 성공해도 종료 코드가 1 이라 결과를 보지 않는다.
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("프로그램을 열지 못했습니다")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 편집기로 열기 전에 맨 위와 깊은 곳의 `.git`(파일이든 폴더든)을 찾는다. 하네스가 만든 맨 위의 `.git` 은 빼고,
    /// 링크는 따라가지 않는다.
    #[test]
    fn finds_repositories_an_agent_could_have_made() {
        let base = std::env::temp_dir().join(format!("nexus-export-repos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let workspace = base.join("workspace");
        std::fs::create_dir_all(workspace.join("src/deep/er")).unwrap();
        std::fs::create_dir_all(workspace.join("node_modules/pkg/.git")).unwrap();
        std::fs::write(workspace.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(workspace.join("src/deep/er/.git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(workspace.join("src/plain.txt"), "x\n").unwrap();
        assert_eq!(agent_repositories(&workspace, false), [".git", "node_modules/pkg/.git", "src/deep/er/.git"]);
        assert_eq!(agent_repositories(&workspace, true), ["node_modules/pkg/.git", "src/deep/er/.git"]);

        // 링크(권한이 없으면 디렉터리 연결)는 따라가지 않는다.
        let outside = base.join("outside");
        std::fs::create_dir_all(outside.join(".git")).unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside, workspace.join("link")).is_ok() || {
            Command::new("cmd").args(["/C", "mklink", "/J"]).arg(workspace.join("link")).arg(&outside).output().is_ok_and(|o| o.status.success())
        };
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, workspace.join("link")).is_ok();
        assert!(made, "링크(또는 디렉터리 연결)를 만들지 못했다");
        assert!(workspace.join("link/.git").exists());
        assert_eq!(agent_repositories(&workspace, true), ["node_modules/pkg/.git", "src/deep/er/.git"]);

        std::fs::remove_dir_all(workspace.join("node_modules")).unwrap();
        std::fs::remove_file(workspace.join("src/deep/er/.git")).unwrap();
        assert!(agent_repositories(&workspace, true).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `.git` 이 없어도 git 이 저장소로 쓰는 폴더(올바른 `HEAD` 와 `objects`·`refs`, 또는 `commondir`)를 찾는다.
    /// 이름만 비슷한 보통 폴더(HEAD 내용이 참조가 아닌 것, `objects` 나 `refs` 가 없는 것)는 알리지 않는다.
    #[test]
    fn finds_repositories_laid_out_without_a_dot_git() {
        let base = std::env::temp_dir().join(format!("nexus-export-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let workspace = base.join("workspace");
        let bare = |rel: &str, head: &str, parts: &[&str]| {
            let dir = workspace.join(rel);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("HEAD"), head).unwrap();
            for part in parts {
                std::fs::create_dir_all(dir.join(part)).unwrap();
            }
        };
        bare("src/bare", "ref: refs/heads/main\n", &["objects", "refs"]);
        bare("detached", &format!("{}\n", "a".repeat(40)), &["objects", "refs"]);
        bare("linked", "ref: refs/heads/x\n", &[]);
        std::fs::write(workspace.join("linked/commondir"), "../elsewhere\n").unwrap();
        // 이름만 비슷한 보통 폴더
        bare("docs/not-a-ref", "hello\n", &["objects", "refs"]);
        bare("docs/no-objects", "ref: refs/heads/main\n", &["refs"]);
        bare("docs/no-refs", "ref: refs/heads/main\n", &["objects"]);
        std::fs::create_dir_all(workspace.join("docs/head-folder/HEAD")).unwrap();
        std::fs::create_dir_all(workspace.join("docs/head-folder/objects")).unwrap();
        std::fs::create_dir_all(workspace.join("docs/head-folder/refs")).unwrap();
        assert_eq!(agent_repositories(&workspace, false), ["detached/", "linked/", "src/bare/"]);

        // 작업 폴더 맨 위가 그런 모양이어도 찾는다. 하네스가 만든 `.git` 이 있으면 git 은 그것을 먼저 쓴다.
        std::fs::write(workspace.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(workspace.join("objects")).unwrap();
        std::fs::create_dir_all(workspace.join("refs")).unwrap();
        assert_eq!(agent_repositories(&workspace, false), ["./", "detached/", "linked/", "src/bare/"]);
        std::fs::write(workspace.join(".git"), "gitdir: elsewhere\n").unwrap();
        assert_eq!(agent_repositories(&workspace, true), ["detached/", "linked/", "src/bare/"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn exports_every_listed_file_without_overwriting() {
        let base = std::env::temp_dir().join(format!("nexus-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let workspace = base.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(workspace.join("src/한글.mjs"), "export {}\n").unwrap();
        std::fs::write(workspace.join("README.md"), "# a\n").unwrap();
        let files = vec!["README.md".to_string(), "src/한글.mjs".to_string()];

        let data = archive(&workspace, &files).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, files);
        assert!(archive(&workspace, &["../secret".to_string()]).is_err());

        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let first = copy_to(&workspace, &files, &out, "abc").unwrap();
        std::fs::write(first.join("README.md"), "edited").unwrap();
        let second = copy_to(&workspace, &files, &out, "abc").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(first.join("README.md")).unwrap(), "edited");
        assert_eq!(std::fs::read_to_string(second.join("src/한글.mjs")).unwrap(), "export {}\n");
        assert!(copy_to(&workspace, &files, &workspace.join("src"), "abc").is_err(), "작업 폴더 안으로는 안 된다");
        assert!(copy_to(&workspace, &files, &base.join("none"), "abc").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
