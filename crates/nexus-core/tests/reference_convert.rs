//! 참조 문서의 형식 판정과 글 변환.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nexus_core::reference::convert::{cached_text, detect, to_text};
use nexus_core::reference::DocKind;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reference").join(name)
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-refconv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn head(path: &Path) -> Vec<u8> {
    let data = std::fs::read(path).unwrap();
    data[..data.len().min(4096)].to_vec()
}

#[test]
fn converts_every_office_and_hangul_fixture() {
    for name in ["spec.docx", "features.xlsx", "flow.pptx", "features.xls", "flow.ppt", "spec.hwp", "spec.hwpx"] {
        let path = fixture(name);
        assert_eq!(detect(name, &head(&path)), Some(DocKind::Document), "{name}");
        let (text, truncated) = to_text(&path, DocKind::Document).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert!(text.contains("파란고래-7341"), "{name}: {text}");
        assert!(!truncated);
    }
    let doc = fixture("sample.doc");
    assert_eq!(detect("sample.doc", &head(&doc)), Some(DocKind::Document));
    assert!(to_text(&doc, DocKind::Document).unwrap().0.contains("I am a test document"));
}

#[test]
fn broken_and_fake_files_fail_without_panicking() {
    let docx = temp("broken.docx");
    std::fs::write(&docx, &std::fs::read(fixture("spec.docx")).unwrap()[..20_000]).unwrap();
    assert!(to_text(&docx, DocKind::Document).is_err());
    let hwp = temp("broken.hwp");
    std::fs::write(&hwp, &std::fs::read(fixture("spec.hwp")).unwrap()[..6_000]).unwrap();
    assert!(to_text(&hwp, DocKind::Document).is_err());

    // 확장자만 doc 인 글은 글로 본다. 문서 확장자가 아닌 zip 은 받지 않는다.
    assert_eq!(detect("fake.doc", b"not a doc"), Some(DocKind::Text));
    assert_eq!(detect("x.zip", b"PK\x03\x04\x00\x00\xff\xfe\x00binary"), None);
    assert_eq!(detect("a.pdf", b"%PDF-1.7\n"), Some(DocKind::Pdf));
    assert_eq!(detect("a.png", &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0]), Some(DocKind::Image));
    // 내용이 zip 이 아닌데 확장자만 docx 인 이진 파일
    assert_eq!(detect("x.docx", &[0xff, 0xfe, 0x00, 0x01]), None);
}

#[test]
fn decodes_utf8_bom_and_cp949_text() {
    let (cp949, _, bad) = encoding_rs::EUC_KR.encode("한글 메모");
    assert!(!bad);
    let memo = temp("memo.txt");
    std::fs::write(&memo, &cp949).unwrap();
    assert_eq!(detect("memo.txt", &cp949), Some(DocKind::Text));
    assert_eq!(to_text(&memo, DocKind::Text).unwrap().0, "한글 메모");

    let bom = temp("bom.md");
    std::fs::write(&bom, b"\xef\xbb\xbf# title").unwrap();
    assert_eq!(to_text(&bom, DocKind::Text).unwrap().0, "# title");
}

#[test]
fn cache_reconverts_only_changed_files() {
    let path = temp("cached.md");
    std::fs::write(&path, "one").unwrap();
    let first = cached_text(&path, DocKind::Text).unwrap();
    let again = cached_text(&path, DocKind::Text).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    std::fs::write(&path, "changed content").unwrap();
    let third = cached_text(&path, DocKind::Text).unwrap();
    assert!(!Arc::ptr_eq(&first, &third));
    assert_eq!(third.0, "changed content");
}
