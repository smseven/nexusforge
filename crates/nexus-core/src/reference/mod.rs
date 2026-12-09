//! 참조 문서 폴더. 사용자가 프로젝트마다 고른 폴더의 문서를 에이전트가 참조하게 한다.
//!
//! - 폴더 바로 아래 `항상`(또는 `always`) 폴더의 문서는 매 엔진 호출의 프롬프트에 싣는다.
//! - 나머지는 목록만 싣고, 에이전트가 `reference` 동작으로 필요할 때 읽는다.
//! - 문서는 작업 폴더 밖에 그대로 두고 하네스가 읽어 넘긴다. 엔진의 도구는 켜지 않고,
//!   내용을 이벤트나 감사 로그에 싣지 않는다. 쓰는 경로는 없다.

use serde::{Deserialize, Serialize};

pub mod convert;
mod plan;
mod scan;

pub use plan::{prepare, DemoteReason, Demoted, OnDemand, Prepared, Summary};
pub use scan::{resolve, scan, DocEntry, Index, Skipped};

/// 참조 문서의 종류. 글과 문서는 글로 넘기고, PDF 와 이미지는 엔진이 받을 때만 그대로 넘긴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocKind {
    /// md, txt, 코드 등(UTF-8 또는 CP949)
    Text,
    /// Office(docx, xlsx, pptx, doc, xls, ppt)와 한글(hwp, hwpx). Markdown 으로 바꿔 넘긴다.
    Document,
    Pdf,
    Image,
}

/// 문서를 목록에서 뺀 이유
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkipReason {
    /// 읽을 수 없는 형식
    Format,
    Size,
    /// 하네스의 보호 경로(`blocked_paths`)
    Protected,
    /// 글로 바꾸지 못했다(깨진 파일, 암호 걸린 옛 형식 문서)
    Broken,
    /// 암호가 걸린 docx·xlsx·pptx
    Encrypted,
    /// 목록 상한을 넘었다
    Limit,
}

/// 항상 참조로 프롬프트에 싣는 글의 한도(문자). 브리프와 같다.
pub const ALWAYS_CHARS: usize = crate::brief::BRIEF_LIMIT;
/// 목록에 올리는 문서 수의 상한
pub const MAX_ENTRIES: usize = 500;
/// Office·한글 문서 하나의 최대 크기
pub const DOCUMENT_MAX: usize = 20 * 1024 * 1024;
/// 바꾼 글의 최대 길이(문자). 넘으면 자르고 잘렸다고 알린다.
pub const CONVERTED_MAX_CHARS: usize = 2_000_000;
/// 엔진 호출 하나에 함께 넘기는 이미지·PDF 의 최대 개수와 크기. 참조 문서와 대화에 붙인 자료가 나눠 쓴다.
pub const MEDIA_PER_CALL: usize = 6;
pub const MEDIA_BYTES_PER_CALL: usize = 20 * 1024 * 1024;
/// 그중 항상 참조가 쓸 수 있는 몫. 나머지는 에이전트가 요청한 문서와 대화에 붙인 자료의 자리다.
pub const ALWAYS_MEDIA_MAX: usize = 3;
pub const ALWAYS_MEDIA_BYTES: usize = 10 * 1024 * 1024;
/// 훑는 파일 수와 폴더 깊이의 상한. 넘으면 참조 문서 폴더로 쓸 수 없다고 알린다(드라이브 전체를 고른 경우 등).
pub const MAX_WALK_FILES: usize = 5_000;
pub const MAX_WALK_DEPTH: usize = 12;
/// `reference` 동작 한 번에 돌려주는 글의 최대 길이(문자)
pub const WINDOW_CHARS: usize = 8_000;
/// 이보다 긴 줄은 이 길이로 나눠 여러 줄로 센다. 줄바꿈 없는 긴 글도 나눠 읽을 수 있어야 한다.
const WINDOW_LINE: usize = 2_000;

/// 글을 읽기 단위의 줄로 나눈다. 너무 긴 줄은 `WINDOW_LINE` 문자씩 자른다.
fn window_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while rest.chars().count() > WINDOW_LINE {
            let cut = rest.char_indices().nth(WINDOW_LINE).map(|(i, _)| i).unwrap_or(rest.len());
            lines.push(&rest[..cut]);
            rest = &rest[cut..];
        }
        lines.push(rest);
    }
    lines
}

/// 읽기 단위로 센 줄 수. 목록에 보여 주는 줄 수와 `from` 이 같은 기준을 쓴다.
pub fn line_count(text: &str) -> usize {
    window_lines(text).len()
}

/// 참조 문서의 `from` 번째 줄(1부터)에서 시작해 `WINDOW_CHARS` 안에 들어가는 만큼을 돌려준다.
/// 끝까지 보여 주지 못했으면 이어 읽는 방법을 `reference` 동작으로 알려 준다.
pub fn window(path: &str, text: &str, from: Option<usize>) -> String {
    let lines = window_lines(text);
    let total = lines.len();
    let start = from.unwrap_or(1).max(1);
    if start > total.max(1) {
        return format!("(the document has only {total} lines)");
    }
    let mut shown = String::new();
    let mut used = 0usize;
    let mut end = start - 1;
    for line in lines.iter().skip(start - 1) {
        let length = line.chars().count() + 1;
        if used > 0 && used + length > WINDOW_CHARS {
            break;
        }
        shown.push_str(line);
        shown.push('\n');
        used += length;
        end += 1;
    }
    if start == 1 && end >= total {
        return shown;
    }
    if end >= total {
        format!("{shown}(lines {start}-{end} of {total}; end of document)")
    } else {
        format!(
            "{shown}(lines {start}-{end} of {total}. NOT the whole document: to continue use {{\"type\":\"reference\",\"path\":\"{path}\",\"from\":{}}}. Reference documents are read-only.)",
            end + 1
        )
    }
}
