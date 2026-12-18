//! 샌드박스 이미지 정의: `templates/images/<id>/`(image.toml, Dockerfile, 받아 둘 패키지 목록).
//!
//! 샌드박스는 네트워크가 없어 컨테이너 안에서 패키지를 받을 수 없다. 그래서 스택마다 도구와 자주 쓰는 의존성을
//! 미리 받아 둔 이미지를 정의 파일로 두고, 사람이 Studio 에서 누르면 하네스가 `docker build` 로 만든다.
//! 하네스 설정의 `sandbox.image` 가 정의의 `tag` 와 같으면 그 정의로 만들 수 있다.
//!
//! 빌드는 하네스 자신의 동작이다(에이전트의 명령이 아니다). 인자는 고정하고 셸을 거치지 않으며,
//! 빌드 컨텍스트는 콘텐츠 폴더의 `templates/images` 뿐이다. 빌드할 때만 네트워크를 쓴다.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// 정의를 만든 내용의 해시를 남기는 이미지 라벨
pub const DEFINITION_LABEL: &str = "nexusforge.definition";
/// 모든 이미지가 함께 쓰는 파일(시작 스크립트)이 있는 폴더. 정의가 아니다.
const COMMON: &str = "common";

#[derive(Deserialize)]
struct Meta {
    name: String,
    description: String,
    tag: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageDefinition {
    /// 폴더 이름
    pub id: String,
    pub name: String,
    pub description: String,
    /// 만들 이미지의 이름. 하네스의 `sandbox.image` 에 이 값을 적는다.
    pub tag: String,
    /// 정의 폴더와 공용 폴더 내용의 해시(앞 12자리). 만든 이미지의 라벨과 다르면 정의가 바뀐 것이다.
    pub hash: String,
}

fn images_dir(root: &Path) -> PathBuf {
    root.join("templates").join("images")
}

fn collect(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(&path, base, out)?;
        } else {
            let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// 정의 폴더와 공용 폴더의 파일(경로와 내용)로 해시를 만든다. 줄바꿈 차이(CRLF)는 같은 내용으로 본다.
fn definition_hash(images: &Path, id: &str) -> Result<String> {
    let mut files = Vec::new();
    for folder in [id, COMMON] {
        let dir = images.join(folder);
        if dir.is_dir() {
            collect(&dir, images, &mut files)?;
        }
    }
    files.sort();
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        let bytes = std::fs::read(&path)?;
        let bytes = if bytes.contains(&0) { bytes } else { String::from_utf8_lossy(&bytes).replace("\r\n", "\n").into_bytes() };
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(&bytes);
        hasher.update([0]);
    }
    Ok(hex::encode(hasher.finalize())[..12].to_string())
}

/// `<root>/templates/images/*/image.toml` 을 모두 읽는다. 폴더가 없으면 빈 목록.
pub fn load_definitions(root: &Path) -> Result<Vec<ImageDefinition>> {
    let images = images_dir(root);
    let mut defs = Vec::new();
    let Ok(entries) = std::fs::read_dir(&images) else { return Ok(defs) };
    for entry in entries {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        let meta_path = entry.path().join("image.toml");
        if id == COMMON || !meta_path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&meta_path)?;
        let meta: Meta = toml::from_str(&text).with_context(|| format!("이미지 정의 오류: {id}/image.toml"))?;
        if !entry.path().join("Dockerfile").is_file() {
            bail!("이미지 정의 '{id}' 에 Dockerfile 이 없습니다");
        }
        defs.push(ImageDefinition { hash: definition_hash(&images, &id)?, id, name: meta.name, description: meta.description, tag: meta.tag });
    }
    defs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(defs)
}

/// 이 이미지 이름으로 만들 수 있는 정의
pub fn find_for<'a>(defs: &'a [ImageDefinition], image: &str) -> Option<&'a ImageDefinition> {
    let image = image.trim();
    defs.iter().find(|d| d.tag == image)
}

fn docker() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new("docker");
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// 이 PC 에 있는 이미지가 어떤 정의로 만들어졌는지(라벨의 해시). 이미지가 없거나 라벨이 없으면 None.
pub async fn built_hash(image: &str) -> Option<String> {
    let format = format!("{{{{ index .Config.Labels \"{DEFINITION_LABEL}\" }}}}");
    let out = docker().args(["image", "inspect", "--format", &format, image]).stdin(Stdio::null()).output().await.ok()?;
    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !value.is_empty() && value != "<no value>").then_some(value)
}

/// `docker build` 인자. 컨텍스트는 `templates/images` 이고, 정의 폴더의 Dockerfile 을 쓴다.
fn build_args(root: &Path, def: &ImageDefinition) -> Vec<String> {
    let images = images_dir(root);
    vec![
        "build".into(),
        "--progress=plain".into(),
        "--pull".into(),
        "-t".into(),
        def.tag.clone(),
        "--label".into(),
        format!("{DEFINITION_LABEL}={}", def.hash),
        "-f".into(),
        images.join(&def.id).join("Dockerfile").to_string_lossy().into_owned(),
        images.to_string_lossy().into_owned(),
    ]
}

/// 정의로 이미지를 만든다. 진행 로그는 한 줄씩 `on_line` 으로 넘긴다. 몇 분 걸린다.
pub async fn build(root: &Path, def: &ImageDefinition, mut on_line: impl FnMut(String)) -> Result<()> {
    let mut child = docker()
        .args(build_args(root, def))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("docker 를 실행하지 못했습니다. Docker 가 설치돼 있는지 확인하세요")?;
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout piped")).lines();
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr piped")).lines();
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        tokio::select! {
            line = stdout.next_line(), if out_open => match line {
                Ok(Some(line)) => on_line(line),
                _ => out_open = false,
            },
            line = stderr.next_line(), if err_open => match line {
                Ok(Some(line)) => on_line(line),
                _ => err_open = false,
            },
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        bail!("이미지를 만들지 못했습니다(종료 코드 {:?}). 로그의 마지막 부분을 확인하세요", status.code());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nexusforge-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let images = dir.join("templates/images");
        std::fs::create_dir_all(images.join("common")).unwrap();
        std::fs::create_dir_all(images.join("go/warmup")).unwrap();
        std::fs::write(images.join("common/nexus-entry"), "#!/bin/sh\n\"$@\"\n").unwrap();
        std::fs::write(images.join("go/image.toml"), "name = \"Go\"\ndescription = \"d\"\ntag = \"nexusforge/go:1\"\n").unwrap();
        std::fs::write(images.join("go/Dockerfile"), "FROM golang:1-alpine\n").unwrap();
        std::fs::write(images.join("go/warmup/go.mod"), "module warmup\n").unwrap();
        dir
    }

    #[test]
    fn loads_definitions_and_matches_by_tag() {
        let root = root("load");
        let defs = load_definitions(&root).unwrap();
        assert_eq!(defs.len(), 1, "공용 폴더는 정의가 아니다");
        assert_eq!((defs[0].id.as_str(), defs[0].tag.as_str()), ("go", "nexusforge/go:1"));
        assert_eq!(defs[0].hash.len(), 12);
        assert!(find_for(&defs, " nexusforge/go:1 ").is_some());
        assert!(find_for(&defs, "golang:1-alpine").is_none());
        assert!(load_definitions(&root.join("missing")).unwrap().is_empty());
    }

    #[test]
    fn hash_follows_every_file_of_the_definition_and_the_common_folder_but_not_line_endings() {
        let root = root("hash");
        let images = root.join("templates/images");
        let first = load_definitions(&root).unwrap()[0].hash.clone();
        std::fs::write(images.join("go/warmup/go.mod"), "module warmup\r\n").unwrap();
        assert_eq!(load_definitions(&root).unwrap()[0].hash, first, "줄바꿈만 다르면 같은 정의다");
        std::fs::write(images.join("go/warmup/go.mod"), "module warmup2\n").unwrap();
        let second = load_definitions(&root).unwrap()[0].hash.clone();
        assert_ne!(second, first, "받아 둘 목록이 바뀌면 다른 정의다");
        std::fs::write(images.join("common/nexus-entry"), "#!/bin/sh\nexec \"$@\"\n").unwrap();
        assert_ne!(load_definitions(&root).unwrap()[0].hash, second, "공용 시작 스크립트도 정의의 일부다");
    }

    #[test]
    fn rejects_a_definition_without_a_dockerfile_or_with_a_broken_manifest() {
        let root = root("broken");
        let images = root.join("templates/images");
        std::fs::remove_file(images.join("go/Dockerfile")).unwrap();
        assert!(load_definitions(&root).unwrap_err().to_string().contains("Dockerfile"));
        std::fs::write(images.join("go/Dockerfile"), "FROM x\n").unwrap();
        std::fs::write(images.join("go/image.toml"), "name = \"Go\"\n").unwrap();
        assert!(load_definitions(&root).is_err());
    }

    #[test]
    fn build_uses_fixed_arguments_and_only_the_images_folder_as_context() {
        let root = root("args");
        let def = &load_definitions(&root).unwrap()[0];
        let args = build_args(&root, def);
        assert_eq!(args[..5], ["build", "--progress=plain", "--pull", "-t", "nexusforge/go:1"]);
        assert_eq!(args[6], format!("nexusforge.definition={}", def.hash));
        assert!(args[8].replace('\\', "/").ends_with("templates/images/go/Dockerfile"));
        assert!(args[9].replace('\\', "/").ends_with("templates/images"));
        assert_eq!(args.len(), 10);
    }

    #[test]
    fn every_project_image_definition_loads_and_each_preset_image_is_defined_or_public() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let defs = load_definitions(&root).unwrap();
        let ids: Vec<&str> = defs.iter().map(|d| d.id.as_str()).collect();
        for id in ["go", "nextjs", "rust", "spring-boot", "tauri"] {
            assert!(ids.contains(&id), "{id} 정의가 있어야 한다: {ids:?}");
        }
        for preset in crate::templates::load_templates(&root).unwrap() {
            let image = &preset.config.sandbox.image;
            if image.starts_with("nexusforge/") {
                let def = find_for(&defs, image).unwrap_or_else(|| panic!("프리셋 {} 의 이미지 {image} 에 정의가 없다", preset.id));
                // 프리셋이 알려 주는 패키지는 정의 폴더 어딘가(받아 둘 목록)에 적혀 있어야 한다.
                let mut files = Vec::new();
                collect(&images_dir(&root).join(&def.id), &images_dir(&root), &mut files).unwrap();
                let text: String = files.iter().map(|(_, p)| std::fs::read_to_string(p).unwrap_or_default()).collect();
                for package in &preset.config.sandbox.packages {
                    let name = package.split_whitespace().next().unwrap_or_default();
                    assert!(text.contains(name), "프리셋 {} 의 패키지 {name} 이(가) 이미지 정의 {} 에 없다", preset.id, def.id);
                }
            }
        }
    }
}
