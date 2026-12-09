//! 형식 판정과 글 변환. Office 문서는 `undoc`, 한글 문서는 `unhwp` 로 Markdown 으로 바꾼다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::{anyhow, bail, Result};

use super::{DocKind, CONVERTED_MAX_CHARS};
use crate::attachments::{classify, Kind};

const ZIP_HEAD: &[u8] = b"PK\x03\x04";
const OLE_HEAD: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default()
}

/// CP949(EUC-KR)로 깨짐 없이 풀리는가. 파일 앞부분만 볼 때는 마지막 글자가 잘렸을 수 있어 끝의 2바이트는 봐준다.
fn decodes_as_korean(data: &[u8]) -> bool {
    let (_, _, bad) = encoding_rs::EUC_KR.decode(data);
    if !bad {
        return true;
    }
    data.len() > 2 && !encoding_rs::EUC_KR.decode(&data[..data.len() - 1]).2
}

/// UTF-8 로 풀리는가. 앞부분만 볼 때 마지막 글자가 잘린 것은 봐준다.
fn decodes_as_utf8(data: &[u8]) -> bool {
    match std::str::from_utf8(data) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

/// 이름(확장자)과 파일 앞부분으로 종류를 정한다. 받을 수 없는 형식이면 None.
pub fn detect(name: &str, head: &[u8]) -> Option<DocKind> {
    if head.is_empty() {
        return None;
    }
    let ext = extension(name);
    let zip = head.starts_with(ZIP_HEAD);
    let ole = head.starts_with(OLE_HEAD);
    if zip || ole {
        let known = if zip {
            matches!(ext.as_str(), "docx" | "xlsx" | "pptx" | "hwpx")
        } else {
            matches!(ext.as_str(), "doc" | "xls" | "ppt" | "hwp")
        };
        return known.then_some(DocKind::Document);
    }
    match classify(head) {
        Some((Kind::Image, _)) => return Some(DocKind::Image),
        Some((Kind::Pdf, _)) => return Some(DocKind::Pdf),
        _ => {}
    }
    let text = head.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(head);
    if text.contains(&0) {
        return None;
    }
    (decodes_as_utf8(text) || decodes_as_korean(text)).then_some(DocKind::Text)
}

fn decode_text(data: &[u8]) -> Result<String> {
    let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    if let Ok(text) = std::str::from_utf8(data) {
        return Ok(text.to_string());
    }
    let (text, _, bad) = encoding_rs::EUC_KR.decode(data);
    if bad {
        bail!("글자 인코딩을 알 수 없습니다(UTF-8, CP949 가 아닙니다)");
    }
    Ok(text.into_owned())
}

/// 글·문서를 글로 바꾼다. 돌려주는 값은 (글, 잘렸는지).
pub fn to_text(path: &Path, kind: DocKind) -> Result<(String, bool)> {
    let text = match kind {
        DocKind::Text => decode_text(&std::fs::read(path)?)?,
        DocKind::Document => {
            let ext = extension(&path.to_string_lossy());
            let owned = path.to_path_buf();
            // 변환 라이브러리가 깨진 파일에서 패닉해도 그 파일만 실패로 친다.
            let converted = std::panic::catch_unwind(move || {
                if ext == "hwp" || ext == "hwpx" {
                    unhwp::to_markdown(&owned).map_err(|e| e.to_string())
                } else {
                    undoc::to_markdown(&owned).map_err(|e| e.to_string())
                }
            });
            match converted {
                Ok(Ok(text)) => text,
                Ok(Err(e)) => bail!("문서를 열 수 없습니다: {e}"),
                Err(_) => bail!("문서를 여는 중 오류가 났습니다"),
            }
        }
        DocKind::Pdf | DocKind::Image => return Err(anyhow!("글로 바꾸는 형식이 아닙니다")),
    };
    if text.chars().count() > CONVERTED_MAX_CHARS {
        return Ok((text.chars().take(CONVERTED_MAX_CHARS).collect(), true));
    }
    Ok((text, false))
}

type Cached = (u64, SystemTime, DocKind, Arc<(String, bool)>);

fn cache() -> &'static Mutex<HashMap<PathBuf, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `to_text` 의 결과를 경로·크기·수정 시각으로 담아 둔다. 파일이 바뀌면 다시 바꾼다.
pub fn cached_text(path: &Path, kind: DocKind) -> Result<Arc<(String, bool)>> {
    let meta = std::fs::metadata(path)?;
    let (size, modified) = (meta.len(), meta.modified()?);
    if let Some((s, m, k, text)) = cache().lock().unwrap().get(path) {
        if (*s, *m, *k) == (size, modified, kind) {
            return Ok(text.clone());
        }
    }
    let text = Arc::new(to_text(path, kind)?);
    cache().lock().unwrap().insert(path.to_path_buf(), (size, modified, kind, text.clone()));
    Ok(text)
}
