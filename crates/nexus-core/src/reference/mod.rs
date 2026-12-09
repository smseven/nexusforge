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
    /// 글로 바꾸지 못했다(깨진 파일, 암호 걸린 파일)
    Broken,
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
