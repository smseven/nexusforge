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
