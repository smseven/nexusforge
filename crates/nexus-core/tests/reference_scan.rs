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
    assert_eq!(with_pdf.always_media.len(), 6);
    assert_eq!(with_pdf.demoted, [Demoted { path: "항상/정책7.pdf".into(), reason: DemoteReason::Media }]);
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
