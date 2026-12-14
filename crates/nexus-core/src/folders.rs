//! 이 PC 의 폴더 둘러보기. Studio 의 폴더 고르는 창이 저장소나 프로젝트 폴더의 경로를 얻는 데 쓴다.
//! 브라우저는 고른 폴더의 실제 경로를 알려 주지 않으므로, 서버가 폴더 이름만 알려 준다.
//! 파일 이름과 내용은 돌려주지 않는다.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;

/// 한 폴더에서 돌려주는 하위 폴더의 최대 개수
const LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
    /// 이 폴더가 git 저장소의 최상위인지(`.git` 이 있는지)
    pub repo: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    /// 지금 보고 있는 폴더
    pub path: String,
    /// 상위 폴더. 드라이브나 루트면 없다.
    pub parent: Option<String>,
    /// 지금 폴더가 git 저장소의 최상위인지
    pub repo: bool,
    /// 하위 폴더(이름순). 숨김 폴더와 시스템 폴더는 뺀다.
    pub dirs: Vec<Folder>,
    /// 하위 폴더가 너무 많아 일부만 돌려줬는지
    pub truncated: bool,
    /// 바로 갈 수 있는 시작점: 드라이브(또는 `/`)
    pub roots: Vec<Folder>,
    /// 사용자 홈 폴더
    pub home: Option<String>,
}

fn is_repo(dir: &Path) -> bool {
    // worktree 나 서브모듈은 `.git` 이 파일이다. 둘 다 저장소의 최상위로 본다.
    dir.join(".git").exists()
}

fn folder(path: &Path, name: String) -> Folder {
    Folder { name, path: path.to_string_lossy().into_owned(), repo: is_repo(path) }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).filter(|p| p.is_dir())
}

fn roots() -> Vec<Folder> {
    if cfg!(windows) {
        // A, B 는 없는 플로피 드라이브를 기다리게 할 수 있어 건너뛴다.
        ('C'..='Z')
            .map(|letter| PathBuf::from(format!("{letter}:\\")))
            .filter(|drive| drive.is_dir())
            .map(|drive| {
                let name = drive.to_string_lossy().trim_end_matches('\\').to_string();
                Folder { name, path: drive.to_string_lossy().into_owned(), repo: false }
            })
            .collect()
    } else {
        vec![Folder { name: "/".into(), path: "/".into(), repo: false }]
    }
}

/// 숨김 폴더와 시스템 폴더. 저장소나 프로젝트를 여기서 고를 일은 없다.
fn hidden(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('$') || name.eq_ignore_ascii_case("System Volume Information")
}

/// Windows 네트워크 공유 경로(UNC: `\\host\share`)와 장치 경로(`\\?\...`, `\\.\...`)를 거부한다.
/// 로컬 API 에서 UNC 경로를 열면 외부 서버로 SMB 요청이 나가거나 오래 멈출 수 있다.
pub fn reject_unc(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\") || (cfg!(windows) && raw.starts_with("//")) {
        bail!("네트워크 공유 경로(UNC)는 사용할 수 없습니다");
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if matches!(prefix.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_)) {
            bail!("네트워크 공유 경로(UNC)나 장치 경로는 사용할 수 없습니다");
        }
    }
    Ok(())
}

/// `path` 폴더의 하위 폴더를 돌려준다. `path` 가 없으면 홈 폴더(없으면 첫 드라이브)에서 시작한다.
pub fn list(path: Option<&Path>) -> Result<Listing> {
    let roots = roots();
    let home = home();
    let dir = match path {
        Some(path) => {
            reject_unc(path)?;
            if !path.is_absolute() {
                bail!("전체 경로를 적어야 합니다 (예: {})", if cfg!(windows) { r"D:\work\my-repo" } else { "/home/me/my-repo" });
            }
            path.to_path_buf()
        }
        None => match (&home, roots.first()) {
            (Some(home), _) => home.clone(),
            (None, Some(root)) => PathBuf::from(&root.path),
            (None, None) => bail!("둘러볼 수 있는 폴더가 없습니다"),
        },
    };
    if !dir.is_dir() {
        bail!("폴더를 찾을 수 없습니다: {}", dir.display());
    }
    let entries = std::fs::read_dir(&dir).with_context(|| format!("폴더를 열 수 없습니다: {}", dir.display()))?;
    let mut dirs: Vec<Folder> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            (!hidden(&name) && path.is_dir()).then(|| folder(&path, name))
        })
        .collect();
    dirs.sort_by_key(|f| f.name.to_lowercase());
    let truncated = dirs.len() > LIMIT;
    dirs.truncate(LIMIT);
    Ok(Listing {
        parent: dir.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_string_lossy().into_owned()),
        repo: is_repo(&dir),
        path: dir.to_string_lossy().into_owned(),
        dirs,
        truncated,
        roots,
        home: home.map(|h| h.to_string_lossy().into_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_visible_folders_and_marks_repositories() {
        let base = std::env::temp_dir().join(format!("nexusforge-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for dir in ["beta", "Alpha/.git", ".hidden", "$sys", "gamma/inner"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        std::fs::write(base.join("file.txt"), "x").unwrap();
        // worktree 처럼 `.git` 이 파일인 폴더도 저장소로 본다.
        std::fs::write(base.join("gamma/.git"), "gitdir: elsewhere").unwrap();

        let listing = list(Some(&base)).unwrap();
        let seen: Vec<(&str, bool)> = listing.dirs.iter().map(|f| (f.name.as_str(), f.repo)).collect();
        assert_eq!(seen, [("Alpha", true), ("beta", false), ("gamma", true)], "이름순, 숨김·파일 제외");
        assert!(!listing.repo && !listing.truncated);
        assert_eq!(listing.parent.as_deref(), base.parent().map(|p| p.to_string_lossy().into_owned()).as_deref());
        assert_eq!(PathBuf::from(&listing.dirs[0].path), base.join("Alpha"));
        assert!(!listing.roots.is_empty());

        let inside = list(Some(&base.join("Alpha"))).unwrap();
        assert!(inside.repo && inside.dirs.is_empty(), ".git 은 숨김 폴더라 목록에 없다");
        assert_eq!(inside.parent.map(PathBuf::from), Some(base.clone()));
    }

    #[test]
    fn rejects_relative_and_missing_paths_and_starts_somewhere_by_default() {
        assert!(list(Some(Path::new("relative/dir"))).unwrap_err().to_string().contains("전체 경로"));
        assert!(list(Some(Path::new(r"\\evil-host\share"))).unwrap_err().to_string().contains("UNC"));
        let missing = std::env::temp_dir().join("nexusforge-folders-does-not-exist");
        assert!(list(Some(&missing)).unwrap_err().to_string().contains("찾을 수 없습니다"));
        let start = list(None).unwrap();
        assert!(Path::new(&start.path).is_dir());
    }
}
