//! 대화에 첨부한 자료. 사용자가 대화창에서 넘긴 이미지, PDF, 글 파일을 실행 기록 폴더
//! (`<데이터 폴더>/runs/<id>/attachments`)에 보관한다. 작업 폴더 밖이라 에이전트의 산출물이나
//! 저장소 변경에 섞이지 않는다.
//!
//! - 이미지와 PDF 는 엔진이 받을 수 있을 때 그대로 넘긴다.
//! - 글 파일은 내용을 프롬프트에 싣는다.
//! - 종류는 파일 이름이나 브라우저가 알려 준 형식이 아니라 내용으로 판정한다.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// 이미지 하나의 최대 크기. 엔진(API)이 받는 한도에 맞춘다.
pub const IMAGE_MAX: usize = 5 * 1024 * 1024;
pub const PDF_MAX: usize = 20 * 1024 * 1024;
pub const TEXT_MAX: usize = 1024 * 1024;
/// 지시 하나에 붙일 수 있는 자료 수
pub const PER_MESSAGE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Pdf,
    Text,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "이미지",
            Kind::Pdf => "PDF",
            Kind::Text => "글 파일",
        }
    }
}

/// 첨부 하나의 정보. 이벤트와 화면에는 이것만 싣고, 내용은 보관 폴더에서 읽는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// 보관한 파일 이름(안전한 글자로 바꾸고, 겹치면 번호를 붙였다)
    pub name: String,
    pub kind: Kind,
    pub media_type: String,
    pub bytes: usize,
}

/// 내용으로 종류를 판정한다. 받을 수 없는 형식이면 None.
pub fn classify(data: &[u8]) -> Option<(Kind, &'static str)> {
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some((Kind::Image, "image/png"));
    }
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some((Kind::Image, "image/jpeg"));
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some((Kind::Image, "image/gif"));
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some((Kind::Image, "image/webp"));
    }
    if data.starts_with(b"%PDF-") {
        return Some((Kind::Pdf, "application/pdf"));
    }
    // 글: UTF-8 이고 NUL 이 없어야 한다. 그 밖의 이진 파일은 받지 않는다.
    let text = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    (!text.contains(&0) && std::str::from_utf8(text).is_ok()).then_some((Kind::Text, "text/plain"))
}

/// 화면이 보낸 base64 문자열을 내용으로 바꾼다. `data:...;base64,` 머리가 붙어 있으면 뗀다.
pub fn decode(data: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    let body = data.split_once(";base64,").map(|(_, body)| body).unwrap_or(data);
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|_| anyhow::anyhow!("첨부 내용을 읽을 수 없습니다(base64 가 아닙니다)"))
}

/// 보관하기 전에 받을 수 있는 자료인지 확인한다: 형식, 크기, 그리고 이미지·PDF 는 엔진이 받는지.
/// `media_kinds` 는 이 대화의 엔진이 글과 함께 받는 자료 종류다. 글 파일은 엔진과 무관하게 받는다.
pub fn check(name: &str, data: &[u8], media_kinds: &[Kind]) -> Result<Kind> {
    let shown = safe_name(name);
    if data.is_empty() {
        bail!("'{shown}' 은(는) 빈 파일입니다");
    }
    let Some((kind, _)) = classify(data) else {
        bail!("'{shown}' 은(는) 읽을 수 없는 형식입니다. 이미지(PNG, JPEG, GIF, WebP), PDF, 글·코드 파일을 넘길 수 있습니다");
    };
    let max = match kind {
        Kind::Image => IMAGE_MAX,
        Kind::Pdf => PDF_MAX,
        Kind::Text => TEXT_MAX,
    };
    if data.len() > max {
        bail!("'{shown}' 이(가) 너무 큽니다({:.1}MB). {}은(는) {}MB 까지 넘길 수 있습니다", data.len() as f64 / 1_048_576.0, kind.label(), max / 1_048_576);
    }
    if kind != Kind::Text && !media_kinds.contains(&kind) {
        bail!("'{shown}': 지금 고른 AI 엔진은 {}을(를) 받을 수 없습니다. 글·코드 파일은 넘길 수 있습니다", kind.label());
    }
    Ok(kind)
}

/// 보관할 파일 이름의 최대 길이(글자)
const NAME_LIMIT: usize = 80;

/// 보관할 파일 이름. 경로 구분자와 제어 문자, 연속 점(`..`)을 없애고 길이를 제한한다.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let mut cleaned: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '(' | ')') { c } else { '_' })
        .collect();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", ".");
    }
    let cleaned = cleaned.trim_matches(|c| c == '.' || c == ' ').to_string();
    let limited: String = cleaned.chars().take(NAME_LIMIT).collect();
    // 자른 자리가 점이나 공백이면 떼어 낸다. 그대로 두면 다시 정리했을 때 이름이 달라져 읽을 수 없게 된다.
    let limited = limited.trim_matches(|c| c == '.' || c == ' ').to_string();
    let stem = limited.split('.').next().unwrap_or(&limited).trim_end().to_lowercase();
    let is_device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if limited.is_empty() || is_device {
        "attachment".into()
    } else {
        limited
    }
}

/// 실행 하나의 첨부 보관 폴더
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// `run_dir` 은 실행 기록 폴더(`<데이터 폴더>/runs/<id>`)
    pub fn new(run_dir: &Path) -> Self {
        Self { dir: run_dir.join("attachments") }
    }

    /// 자료를 판정하고 보관한다. 받을 수 없는 형식이거나 너무 크면 이유와 함께 거절한다.
    /// 엔진이 받는 종류인지는 `check` 로 먼저 확인한다.
    pub fn save(&self, name: &str, data: &[u8]) -> Result<Attachment> {
        let shown = safe_name(name);
        let kind = check(name, data, &[Kind::Image, Kind::Pdf])?;
        let media_type = classify(data).map(|(_, media_type)| media_type).unwrap_or("application/octet-stream");
        std::fs::create_dir_all(&self.dir)?;
        // 같은 이름이 있으면 확장자 앞에 번호를 붙인다.
        let (stem, ext) = match shown.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
            _ => (shown.clone(), String::new()),
        };
        let mut stored = shown.clone();
        let mut n = 2;
        while self.dir.join(&stored).exists() {
            // 번호를 붙여도 길이 제한 안에 들게 이름 앞부분을 줄인다. 넘으면 보관한 자료를 다시 읽지 못한다.
            let suffix = format!("-{n}{ext}");
            let room = NAME_LIMIT.saturating_sub(suffix.chars().count());
            let short: String = stem.chars().take(room).collect();
            stored = safe_name(&format!("{}{suffix}", short.trim_end_matches(['.', ' '])));
            n += 1;
        }
        std::fs::write(self.dir.join(&stored), data)?;
        Ok(Attachment { name: stored, kind, media_type: media_type.into(), bytes: data.len() })
    }

    /// 보관한 자료를 읽는다. 이름은 보관할 때 정한 이름 그대로여야 한다.
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        if name.is_empty() || name != safe_name(name) || name.contains("..") {
            bail!("첨부 이름이 아닙니다");
        }
        std::fs::read(self.dir.join(name)).map_err(|_| anyhow::anyhow!("첨부 '{name}' 을(를) 찾을 수 없습니다"))
    }

    /// 보관한 글 파일의 내용. BOM 은 뗀다.
    pub fn read_text(&self, name: &str) -> Result<String> {
        let data = self.read(name)?;
        let text = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data);
        Ok(String::from_utf8_lossy(text).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];

    #[test]
    fn classifies_by_content_not_by_name() {
        assert_eq!(classify(&PNG), Some((Kind::Image, "image/png")));
        assert_eq!(classify(&[0xff, 0xd8, 0xff, 0xe0]), Some((Kind::Image, "image/jpeg")));
        assert_eq!(classify(b"GIF89a..."), Some((Kind::Image, "image/gif")));
        assert_eq!(classify(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some((Kind::Image, "image/webp")));
        assert_eq!(classify(b"%PDF-1.7\n"), Some((Kind::Pdf, "application/pdf")));
        assert_eq!(classify("한글 메모\nline 2".as_bytes()), Some((Kind::Text, "text/plain")));
        assert_eq!(classify(b"\xef\xbb\xbfwith bom"), Some((Kind::Text, "text/plain")));
        // 이진 파일(zip, 실행 파일)과 깨진 UTF-8 은 받지 않는다.
        assert_eq!(classify(b"PK\x03\x04\x00\x00binary"), None);
        assert_eq!(classify(&[0xff, 0xfe, 0x41, 0x00]), None);
    }

    #[test]
    fn stores_under_safe_unique_names_and_enforces_limits() {
        let dir = std::env::temp_dir().join(format!("nexusforge-attach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(&dir);

        let first = store.save("../../etc/화면 캡처.png", &PNG).unwrap();
        assert_eq!((first.name.as_str(), first.kind, first.bytes), ("화면 캡처.png", Kind::Image, 12));
        let second = store.save("화면 캡처.png", &PNG).unwrap();
        assert_eq!(second.name, "화면 캡처-2.png");
        // 이름이 .txt 여도 내용이 이미지면 이미지다.
        assert_eq!(store.save("notes.txt", &PNG).unwrap().kind, Kind::Image);
        let note = store.save("C:\\secret\\<메모>.md", "# 제목\n".as_bytes()).unwrap();
        assert_eq!((note.name.as_str(), note.kind), ("_메모_.md", Kind::Text));
        assert_eq!(store.read_text("_메모_.md").unwrap(), "# 제목\n");
        assert!(dir.join("attachments").join("화면 캡처.png").is_file(), "실행 기록 폴더의 attachments 아래에 둔다");

        // 길이 제한에 걸리는 이름도 번호를 붙여 보관한 뒤 다시 읽을 수 있다.
        let long = format!("{}.md", "가".repeat(120));
        let names: Vec<String> = (0..3).map(|_| store.save(&long, "# 긴 이름\n".as_bytes()).unwrap().name).collect();
        assert!(names.iter().all(|n| n.chars().count() <= NAME_LIMIT), "{names:?}");
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), 3, "{names:?}");
        for name in &names {
            assert_eq!(store.read_text(name).unwrap(), "# 긴 이름\n");
        }
        // 잘린 자리가 점이어도, 이름 가운데 연속 점(`..`)이나 장치 이름이 있어도 보관하고 다시 읽을 수 있다.
        let dotted = format!("{}.{}.txt", "a".repeat(79), "b");
        let saved = store.save(&dotted, b"x").unwrap();
        assert_eq!(store.read_text(&saved.name).unwrap(), "x");
        let double_dot = store.save("report..final.txt", b"ok").unwrap();
        assert_eq!(store.read_text(&double_dot.name).unwrap(), "ok");
        let dev = store.save("CON.txt", b"dev").unwrap();
        assert_eq!(store.read_text(&dev.name).unwrap(), "dev");

        assert!(store.save("empty.txt", b"").unwrap_err().to_string().contains("빈 파일"));
        assert!(store.save("app.zip", b"PK\x03\x04\x00\x00binary").unwrap_err().to_string().contains("읽을 수 없는 형식"));
        let big = vec![b'a'; TEXT_MAX + 1];
        assert!(store.save("big.txt", &big).unwrap_err().to_string().contains("너무 큽니다"));

        // 엔진이 받지 않는 종류는 보관하기 전에 거절한다. 글 파일은 엔진과 무관하게 받는다.
        assert!(check("shot.png", &PNG, &[]).unwrap_err().to_string().contains("받을 수 없습니다"));
        assert_eq!(check("shot.png", &PNG, &[Kind::Image]).unwrap(), Kind::Image);
        assert_eq!(check("a.md", b"# hi", &[]).unwrap(), Kind::Text);
        assert_eq!(decode("data:image/png;base64,iVBORw0KGgo=").unwrap(), &PNG[..8]);
        assert_eq!(decode("aGk=").unwrap(), b"hi");
        assert!(decode("not base64 !!").is_err());

        // 보관한 이름이 아니면 읽지 않는다.
        assert!(store.read("../audit.jsonl").is_err());
        assert!(store.read("없는 파일.png").is_err());
        assert!(store.read("").is_err());
    }
}
