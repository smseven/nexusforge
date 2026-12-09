//! 참조 문서 폴더 훑기, 폴더 밖 경로 막기, 항상 참조 배분.

use std::path::{Path, PathBuf};

use nexus_core::attachments::Kind;
use nexus_core::config::HarnessConfig;
use nexus_core::reference::{prepare, resolve, scan, DemoteReason, Demoted, SkipReason, Skipped};

/// 한글과 공백이 든 경로의 빈 문서 폴더
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("참조 문서 {} {name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn put(root: &Path, rel: &str, data: impl AsRef<[u8]>) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reference").join(name)).unwrap()
}

const ZIP: &[u8] = b"PK\x03\x04\x00\x00\xff\xfe\x00binary";

#[test]
fn splits_always_and_on_demand_and_skips_noise() {
    let root = folder("split");
    put(&root, "항상/핵심.md", "# 핵심");
    put(&root, "ALWAYS/규칙.txt", "규칙");
    put(&root, "기능/결제.md", "# 결제");
    put(&root, ".git/x", "x");
    put(&root, "node_modules/a.md", "a");
    put(&root, "target/b.md", "b");
    put(&root, ".숨김.md", "h");
    put(&root, "백업.zip", ZIP);
    // 폴더 바로 아래가 아닌 `항상` 은 항상 참조가 아니다.
    put(&root, "기능/항상/깊은.md", "x");

    let index = scan(&root, &HarnessConfig::default()).unwrap();
    let docs: Vec<(&str, bool)> = index.docs.iter().map(|d| (d.path.as_str(), d.always)).collect();
    assert_eq!(docs, [("ALWAYS/규칙.txt", true), ("기능/결제.md", false), ("기능/항상/깊은.md", false), ("항상/핵심.md", true)]);
    assert_eq!(index.skipped, [Skipped { path: "백업.zip".into(), reason: SkipReason::Format }]);
}

#[test]
fn size_and_protected_paths_are_skipped() {
    let root = folder("size");
    put(&root, "큰.txt", vec![b'a'; 1024 * 1024 + 1]);
    put(&root, "secret/a.md", "x");
    put(&root, "ok.md", "x");
    let mut cfg = HarnessConfig::default();
    cfg.guardrails.blocked_paths = vec!["secret".into()];
    let index = scan(&root, &cfg).unwrap();
    assert_eq!(index.docs.len(), 1);
    assert_eq!(
        index.skipped,
        [
            Skipped { path: "secret/a.md".into(), reason: SkipReason::Protected },
            Skipped { path: "큰.txt".into(), reason: SkipReason::Size },
        ]
    );
}

#[test]
fn caps_the_index_at_500() {
    let root = folder("cap");
    for i in 0..502 {
        put(&root, &format!("f{i:03}.md"), "x");
    }
    let index = scan(&root, &HarnessConfig::default()).unwrap();
    assert_eq!(index.docs.len(), 500);
    assert_eq!(index.docs[499].path, "f499.md");
    let limited: Vec<&str> = index.skipped.iter().filter(|s| s.reason == SkipReason::Limit).map(|s| s.path.as_str()).collect();
    assert_eq!(limited, ["f500.md", "f501.md"]);
}

#[test]
fn resolve_rejects_escapes_and_links() {
    let root = folder("resolve");
    put(&root, "기능/결제.md", "x");
    let outside = folder("outside");
    put(&outside, "비밀.md", "secret");

    assert!(resolve(&root, "기능/결제.md").unwrap().is_file());
    for bad in ["../x", "기능/../../x", "C:/Windows/win.ini", "/etc/passwd", "\\\\server\\share", "", "기능", "없는.md", ".git/config"] {
        assert!(resolve(&root, bad).is_err(), "{bad}");
    }

    // 폴더 밖을 가리키는 링크는 목록에 올리지 않고 읽지도 않는다.
    let link = root.join("밖으로");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, &link).is_ok()
        || std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
    if !made {
        eprintln!("SKIPPED link: 링크를 만들 수 없습니다");
        return;
    }
    assert!(link.join("비밀.md").is_file(), "링크 자체는 열린다");
    let index = scan(&root, &HarnessConfig::default()).unwrap();
    assert!(index.docs.iter().all(|d| !d.path.contains("비밀")), "{:?}", index.docs);
    assert!(resolve(&root, "밖으로/비밀.md").is_err());
}

#[test]
fn missing_folder_is_an_error() {
    let root = folder("missing");
    assert!(scan(&root.join("없음"), &HarnessConfig::default()).is_err());
    put(&root, "file.md", "x");
    assert!(scan(&root.join("file.md"), &HarnessConfig::default()).is_err());
}

#[tokio::test]
async fn always_overflow_is_demoted_in_name_order() {
    let root = folder("overflow");
    put(&root, "항상/a.md", "가".repeat(15_000));
    put(&root, "항상/b.md", "나".repeat(8_000));
    put(&root, "항상/c.md", "다".repeat(10));
    let prepared = prepare(scan(&root, &HarnessConfig::default()).unwrap(), &[]).await;
    let always: Vec<&str> = prepared.always_text.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(always, ["항상/a.md"]);
    assert_eq!(prepared.always_chars, 15_000);
    assert_eq!(
        prepared.demoted,
        [
            Demoted { path: "항상/b.md".into(), reason: DemoteReason::Chars },
            Demoted { path: "항상/c.md".into(), reason: DemoteReason::Chars },
        ]
    );
    assert_eq!(prepared.on_demand.len(), 2);
    assert_eq!(prepared.summary().always, ["항상/a.md"]);
}

#[tokio::test]
async fn pdf_in_always_depends_on_engine() {
    let root = folder("pdf");
    for i in 1..=7 {
        put(&root, &format!("항상/정책{i}.pdf"), b"%PDF-1.7\nbody");
    }
    let index = scan(&root, &HarnessConfig::default()).unwrap();

    let text_only = prepare(index.clone(), &[]).await;
    assert!(text_only.always_media.is_empty());
    assert_eq!(text_only.demoted.len(), 7);
    assert!(text_only.demoted.iter().all(|d| d.reason == DemoteReason::Engine));
    assert!(text_only.on_demand.iter().all(|d| d.unreadable_by_engine));
    assert!(text_only.unreadable("항상/정책1.pdf"));

    let with_pdf = prepare(index, &[Kind::Pdf]).await;
    // 항상 참조는 호출당 자리의 절반(3개)까지만 쓴다. 나머지는 요청한 문서와 대화에 붙인 자료의 자리다.
    assert_eq!(with_pdf.always_media.len(), 3);
    assert_eq!(with_pdf.demoted.len(), 4);
    assert_eq!(with_pdf.demoted[0], Demoted { path: "항상/정책4.pdf".into(), reason: DemoteReason::Media });
    assert!(!with_pdf.unreadable("항상/정책7.pdf"));
}

#[tokio::test]
async fn broken_document_is_skipped_not_fatal() {
    let root = folder("broken");
    put(&root, "항상/깨진.docx", &fixture("spec.docx")[..20_000]);
    put(&root, "항상/명세.docx", fixture("spec.docx"));
    put(&root, "기능/결제.md", "머리말\n# 결제 흐름\n본문");
    put(&root, "기능/정산.hwp", fixture("spec.hwp"));
    let prepared = prepare(scan(&root, &HarnessConfig::default()).unwrap(), &[]).await;
    assert_eq!(prepared.skipped, [Skipped { path: "항상/깨진.docx".into(), reason: SkipReason::Broken }]);
    assert_eq!(prepared.always_text.len(), 1);
    assert!(prepared.always_text[0].1 .0.contains("파란고래-7341"));
    let pay = prepared.on_demand.iter().find(|d| d.entry.path == "기능/결제.md").unwrap();
    assert_eq!((pay.title.as_deref(), pay.lines), (Some("결제 흐름"), Some(3)));
    assert!(prepared.find("기능/정산.hwp").is_some());
    assert!(prepared.find("항상/깨진.docx").is_none());
}

#[tokio::test]
async fn summary_caps_skipped_at_50() {
    let root = folder("skipped");
    for i in 0..60 {
        put(&root, &format!("b{i:02}.zip"), ZIP);
    }
    let summary = prepare(scan(&root, &HarnessConfig::default()).unwrap(), &[]).await.summary();
    assert_eq!((summary.skipped.len(), summary.skipped_more, summary.on_demand), (50, 10, 0));
}

#[test]
fn cap_keeps_the_always_folder_and_huge_folders_are_refused() {
    // `항상` 은 이름순으로 맨 뒤지만, 상한에 걸려도 먼저 담긴다.
    let root = folder("cap-always");
    for i in 0..501 {
        put(&root, &format!("docs/f{i:03}.md"), "x");
    }
    put(&root, "항상/규칙.md", "x");
    let index = scan(&root, &HarnessConfig::default()).unwrap();
    assert_eq!(index.docs.len(), 500);
    assert!(index.docs.iter().any(|d| d.path == "항상/규칙.md" && d.always));
    let limited: Vec<&str> = index.skipped.iter().filter(|s| s.reason == SkipReason::Limit).map(|s| s.path.as_str()).collect();
    assert_eq!(limited, ["docs/f499.md", "docs/f500.md"]);

    // 드라이브 전체처럼 파일이 너무 많은 폴더는 끝까지 훑지 않고 거절한다.
    let huge = folder("huge");
    for i in 0..=nexus_core::reference::MAX_WALK_FILES {
        put(&huge, &format!("d{}/f{i}.bin", i % 50), "");
    }
    let error = scan(&huge, &HarnessConfig::default()).unwrap_err().to_string();
    assert!(error.contains("파일이 너무 많습니다"), "{error}");
}

#[test]
fn window_splits_long_lines_and_points_back_to_the_reference_action() {
    use nexus_core::reference::{line_count, window, WINDOW_CHARS};
    // 줄바꿈이 없는 긴 글도 통째로 싣지 않고 나눠 읽는다.
    let one_line = "가".repeat(50_000);
    assert_eq!(line_count(&one_line), 25);
    let first = window("큰.md", &one_line, None);
    assert!(first.chars().count() < WINDOW_CHARS + 300, "{}", first.chars().count());
    assert!(first.contains(r#"{"type":"reference","path":"큰.md","from":4}"#), "{}", first.lines().last().unwrap());
    assert!(!first.contains("edit"), "참조 문서는 고칠 수 없다");
    let last = window("큰.md", &one_line, Some(25));
    assert!(last.ends_with("(lines 25-25 of 25; end of document)"));
    assert_eq!(window("큰.md", &one_line, Some(26)), "(the document has only 25 lines)");
    // 짧은 글은 그대로다.
    assert_eq!(window("a.md", "one
two", None), "one
two
");
}

#[test]
fn failed_conversion_is_remembered_until_the_file_changes() {
    use nexus_core::reference::convert::cached_text;
    use nexus_core::reference::DocKind;
    let root = folder("cache-fail");
    put(&root, "깨진.docx", &fixture("spec.docx")[..20_000]);
    let path = root.join("깨진.docx");
    let first = cached_text(&path, DocKind::Document).unwrap_err().to_string();
    assert_eq!(cached_text(&path, DocKind::Document).unwrap_err().to_string(), first);
    // 파일을 고치면 다시 바꾼다.
    std::fs::write(&path, fixture("spec.docx")).unwrap();
    assert!(cached_text(&path, DocKind::Document).unwrap().0.contains("파란고래-7341"));
}

/// 암호를 건 docx·xlsx·pptx 는 zip 이 아니라 `EncryptedPackage` 를 담은 OLE 파일이다.
#[test]
fn password_protected_office_file_is_reported_as_encrypted() {
    const OLE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    let root = folder("encrypted");
    let mut locked = OLE.to_vec();
    locked.extend(vec![0u8; 6000]);
    locked.extend("EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes));
    locked.extend(vec![0u8; 100]);
    put(&root, "잠긴.xlsx", locked);
    // 확장자만 docx 인 다른 OLE 파일은 그대로 읽을 수 없는 형식이다.
    let mut renamed = OLE.to_vec();
    renamed.extend(vec![0u8; 6000]);
    put(&root, "가짜.docx", renamed);
    let index = scan(&root, &HarnessConfig::default()).unwrap();
    assert!(index.docs.is_empty());
    assert_eq!(
        index.skipped,
        [
            Skipped { path: "가짜.docx".into(), reason: SkipReason::Format },
            Skipped { path: "잠긴.xlsx".into(), reason: SkipReason::Encrypted },
        ]
    );
    assert_eq!(serde_json::to_string(&SkipReason::Encrypted).unwrap(), "\"encrypted\"");
}
