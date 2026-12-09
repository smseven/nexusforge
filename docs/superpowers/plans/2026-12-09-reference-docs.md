# 참조 문서 폴더 구현 계획

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 사용자가 고른 참조 문서 폴더의 문서를 에이전트가 참조하게 한다. `항상/`(`always/`) 아래 문서는 매 호출 프롬프트에 싣고, 나머지는 목록만 싣고 새 동작 `reference` 로 필요할 때 읽게 한다. md·txt(UTF-8·CP949), Office(docx·xlsx·pptx·doc·xls·ppt), 한글(hwp·hwpx)은 글로 바꿔 넘기고, PDF·이미지는 엔진이 받을 때만 그대로 넘긴다.

**Architecture:** 새 모듈 `nexus_core::reference`가 폴더 훑기, 형식 판정·변환(캐시 포함), "항상" 배분, 안전한 읽기를 맡는다. `Run`이 문서 폴더를 들고 `reference.attached` 이벤트로 남기며, 지난 실행을 열 때 이 이벤트로 복원한다. `ChatSession`이 프롬프트 두 절과 `reference` 동작을 처리하므로 대화와 SOP가 같은 경로를 쓴다. 서버는 `referencePath`를 받고 미리 확인 API를 연다. Studio는 저장소 칸 옆에 새 칸을 둔다.

**Tech Stack:** Rust(tokio, axum), `undoc =0.31.0`, `unhwp =0.25.0`, `encoding_rs`, Next.js/TypeScript.

**Spec:** `docs/superpowers/specs/2026-12-09-reference-docs-design.md`

## Global Constraints

- 엔진 CLI 에 도구를 주지 않는다. 참조 문서는 하네스가 읽어 넘기며, 작업 폴더에 복사하지 않는다.
- 문서 내용을 이벤트·감사 로그에 싣지 않는다. 이름, 크기, 개수, 이유만 싣는다.
- `EventBody`(Rust)와 `RunEventBody`(`studio/src/lib/types.ts`)를 같은 작업에서 함께 고친다.
- `folders.rs`, `POST /api/folders` 는 바꾸지 않는다.
- 한도: 항상 참조 글 합계 20,000자(`brief::BRIEF_LIMIT`), 목록 500개, 글 1MB, PDF 20MB, 이미지 5MB, 문서(Office·한글) 20MB, 바꾼 글 2,000,000자에서 자름, 변환 파일당 10초, 호출당 자료 6개·20MB(`chat.rs` 의 `MEDIA_PER_CALL`, `MEDIA_BYTES_PER_CALL`), `skipped` 이벤트·API 는 앞 50개.
- 하위 폴더 이름: 문서 폴더 바로 아래 `항상` 또는 `always`(대소문자 무시).
- 건너뛰는 이름: `.` 으로 시작하는 파일·폴더, `node_modules`, `target`. 링크(심볼릭 링크, 정션)는 따라가지 않는다.
- 시뮬레이션 SOP(엔진 없음)에는 참조 문서를 연결하지 않고 이벤트도 남기지 않는다.
- 이 PC 빌드: Bash 에서 `export PATH="$HOME/.cargo/bin:$PATH" RUSTUP_HOME='D:\rust\rustup' CARGO_HOME='D:\rust\cargo'` 를 앞에 붙인다.
- 화면 문구는 한국어, 프롬프트 문구는 영어(기존 `build_prompt` 와 같다).
- 커밋 메시지는 이 저장소처럼 한국어 한 줄 요약으로 쓰고 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` 를 붙인다.

## Review Focus

- 문서 폴더 안의 정션·심볼릭 링크가 폴더 밖(예: `C:\Users`)을 가리킨다 → 목록에 나오지 않고 `reference` 로도 읽히지 않아야 한다. (Task 2 테스트)
- 작업 도중 사용자가 문서를 지우거나 이름을 바꾼다 → 다음 지시에서 목록이 바뀌고, 지워진 문서를 `reference` 하면 실행이 멈추지 않고 오류 결과만 돌아와야 한다. (Task 5 테스트)
- 암호가 걸렸거나 깨진 docx·hwp, 확장자만 바꾼 파일 → 패닉 없이 `broken`/`format` 으로 제외되고 나머지 문서는 정상이어야 한다. (Task 1 테스트)
- 문서 폴더 경로에 한글·공백이 있다(`D:\프로젝트 문서\참조`) → 훑기, 읽기, 이벤트 경로 표시가 모두 정상이어야 한다. (Task 2 테스트)
- 같은 폴더를 저장소 칸과 참조 칸에 함께 고른다(저장소 안의 `docs/`) → 둘 다 동작하고, 참조 문서는 작업 폴더 사본이 아니라 원본 폴더에서 읽혀야 한다. 변경 목록에 참조 문서가 섞이지 않아야 한다. (Task 8 verify-reference)

---

### Task 1: 형식 판정과 글 변환

**Files:**
- Modify: `crates/nexus-core/Cargo.toml` (의존성: `undoc = { version = "=0.31.0", default-features = false, features = ["docx","xlsx","pptx","doc","xls","ppt","codepages"] }`, `unhwp = { version = "=0.25.0", default-features = false, features = ["hwp5","hwpx"] }`, `encoding_rs = "0.8"`)
- Modify: `crates/nexus-core/src/lib.rs` (`pub mod reference;`)
- Create: `crates/nexus-core/src/reference/mod.rs` (모듈 선언과 공용 타입만)
- Create: `crates/nexus-core/src/reference/convert.rs`
- Create: `crates/nexus-core/tests/fixtures/reference/` 아래 `spec.docx`, `features.xlsx`, `flow.pptx`, `features.xls`, `flow.ppt`, `spec.hwp`, `spec.hwpx`, `sample.doc`, `README.md`(출처)
- Test: `crates/nexus-core/tests/reference_convert.rs`

시험 파일은 스파이크에서 만든 것을 그대로 쓴다: `C:\Users\Kang\AppData\Local\Temp\claude\s\320155199485\scratchpad\samples\` 의 `spec.docx, features.xlsx, flow.pptx, features.xls, flow.ppt, spec.hwp, spec.hwpx` (모두 "파란고래-7341" 을 담고 있다)와 `...\scratchpad\dl\SampleDoc.doc` 를 `sample.doc` 로(Apache POI 시험 자료, Apache-2.0, "I am a test document" 를 담고 있다). 스크래치 폴더가 지워졌으면 `scratchpad\make_ooxml.py`, `make-legacy.ps1`, `make-hwp.ps1` 과 같은 방식으로 다시 만든다. `README.md` 에 각 파일의 출처를 적는다.

**Interfaces:**
- Produces (`reference/mod.rs`):
  ```rust
  pub enum DocKind { Text, Document, Pdf, Image }          // serde lowercase
  pub enum SkipReason { Format, Size, Protected, Broken, Limit }   // serde lowercase
  pub const ALWAYS_CHARS: usize = crate::brief::BRIEF_LIMIT;       // 20_000
  pub const MAX_ENTRIES: usize = 500;
  pub const DOCUMENT_MAX: usize = 20 * 1024 * 1024;
  pub const CONVERTED_MAX_CHARS: usize = 2_000_000;
  ```
- Produces (`reference/convert.rs`):
  ```rust
  /// 이름(확장자)과 앞부분 바이트로 종류를 정한다. 못 정하면 None.
  pub fn detect(name: &str, head: &[u8]) -> Option<DocKind>;
  /// 글·문서를 글로 바꾼다. 결과와 잘림 여부. 실패하면 Err(SkipReason::Broken 사유 문자열)
  pub fn to_text(path: &Path, kind: DocKind) -> anyhow::Result<(String, bool)>;
  /// 경로·크기·수정 시각 열쇠로 결과를 담아 두는 캐시. 프로세스 전역 하나.
  pub fn cached_text(path: &Path, kind: DocKind) -> anyhow::Result<Arc<(String, bool)>>;
  ```
  - `detect` 규칙: `%PDF-` → Pdf. PNG/JPEG/GIF/WebP 머리 → Image(`attachments::classify` 재사용). 확장자 docx·xlsx·pptx·hwpx 이고 머리가 `PK\x03\x04` → Document. 확장자 doc·xls·ppt·hwp 이고 머리가 `D0 CF 11 E0 A1 B1 1A E1` → Document. 그 밖에 NUL 이 없고 UTF-8 로 풀리거나 `encoding_rs::EUC_KR` 로 오류 없이 풀리면 → Text. 나머지 None.
  - `to_text`: Text 는 BOM 제거 후 UTF-8, 실패 시 EUC-KR 로 디코드. Document 는 hwp·hwpx 면 `unhwp::to_markdown(path)`, 나머지는 `undoc::to_markdown(path)`. 변환은 `std::panic::catch_unwind` 로 감싼다. `CONVERTED_MAX_CHARS` 를 넘으면 잘라 `(text, true)`.
  - `cached_text`: `OnceLock<Mutex<HashMap<PathBuf, (u64 size, SystemTime mtime, Arc<..>)>>>`. 10초 제한은 Task 2 의 호출자가 `spawn_blocking` + `tokio::time::timeout` 으로 건다(이 함수는 동기).

- [ ] **Step 1: 실패하는 테스트 작성** — `tests/reference_convert.rs`
  - `converts_every_office_and_hangul_fixture`: 7개 파일 각각 `detect(name, head) == Some(DocKind::Document)` 이고 `to_text(..).0.contains("파란고래-7341")`. `sample.doc` 는 `"I am a test document"` 를 담는다.
  - `broken_and_fake_files_fail_without_panicking`: `spec.docx` 앞 20,000바이트만 쓴 임시 파일과 `spec.hwp` 앞 6,000바이트만 쓴 임시 파일은 `to_text` 가 `Err`. 내용이 `b"not a doc"` 인 `fake.doc` 는 OLE 머리가 없으므로 글 규칙으로 떨어진다: `detect == Some(DocKind::Text)`. 내용이 `PK\x03\x04` + 쓰레기인 `x.zip` 는 `None`.
  - `decodes_utf8_bom_and_cp949_text`: `"한글 메모"` 를 EUC-KR 로 인코딩한 바이트를 쓴 `memo.txt` → `detect == Some(Text)`, `to_text == "한글 메모"`. UTF-8 BOM 붙은 파일도 BOM 없이 돌려준다.
  - `cache_reconverts_only_changed_files`: 같은 파일을 두 번 `cached_text` → 같은 `Arc`(`Arc::ptr_eq`). 내용을 바꿔 쓰면(크기 변경) 다른 `Arc`.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-core --test reference_convert` / Expected: 컴파일 실패(`reference` 모듈 없음)
- [ ] **Step 3: 의존성 추가와 `mod.rs`·`convert.rs` 구현** (위 Interfaces 대로)
- [ ] **Step 4: 통과 확인** — Run: `cargo test -p nexus-core --test reference_convert` / Expected: 4 passed
- [ ] **Step 5: 커밋** — `git add crates/nexus-core/Cargo.toml Cargo.lock crates/nexus-core/src/lib.rs crates/nexus-core/src/reference crates/nexus-core/tests/reference_convert.rs crates/nexus-core/tests/fixtures/reference` / 메시지: `참조 문서: Office·한글 문서와 CP949 글을 글로 바꾼다`

### Task 2: 폴더 훑기와 안전한 경로

**Files:**
- Create: `crates/nexus-core/src/reference/scan.rs`
- Modify: `crates/nexus-core/src/reference/mod.rs` (`pub use scan::*;`)
- Test: `crates/nexus-core/tests/reference_scan.rs`

**Interfaces:**
- Consumes: Task 1 의 `detect`, `DocKind`, `SkipReason`, 한도 상수. `guardrails::check_path(&HarnessConfig, &str)`.
- Produces:
  ```rust
  pub struct DocEntry { pub path: String /* '/' 구분 상대 경로 */, pub kind: DocKind, pub bytes: u64, pub always: bool }
  pub struct Skipped { pub path: String, pub reason: SkipReason }
  pub struct Index { pub folder: PathBuf, pub docs: Vec<DocEntry> /* 이름순 */, pub skipped: Vec<Skipped> }
  /// 폴더를 훑는다. 폴더가 없거나 폴더가 아니면 Err.
  pub fn scan(folder: &Path, cfg: &HarnessConfig) -> anyhow::Result<Index>;
  /// 상대 경로를 문서 폴더 안의 실제 파일로 바꾼다. `..`, 절대 경로, 링크를 거치거나 폴더 밖이면 Err.
  pub fn resolve(folder: &Path, rel: &str) -> anyhow::Result<PathBuf>;
  ```
  - 크기 한도로 `Size`, `blocked_paths` 로 `Protected`, `detect` 가 None 이면 `Format`, 500개를 넘으면 이름순 501번째부터 `Limit`. `Broken` 은 여기서 정하지 않는다(변환할 때 정함, Task 3).
  - `resolve` 는 각 경로 조각에 `symlink_metadata` 를 보고 링크면 거부하고, 마지막에 `canonicalize` 결과가 `canonicalize(folder)` 로 시작하는지 본다.

- [ ] **Step 1: 실패하는 테스트 작성** — `tests/reference_scan.rs`, 임시 폴더 이름은 `"참조 문서 {pid}"`(한글·공백 포함)
  - `splits_always_and_on_demand_and_skips_noise`: `항상/핵심.md`, `ALWAYS/규칙.txt`, `기능/결제.md`, `.git/x`, `node_modules/a.md`, `target/b.md`, `.숨김.md`, `백업.zip`(PK+쓰레기) → docs 경로 `["ALWAYS/규칙.txt", "기능/결제.md", "항상/핵심.md"]`, always 는 앞뒤 둘이 true, skipped 는 `[("백업.zip", Format)]`.
  - `size_and_protected_paths_are_skipped`: 1MB+1 바이트 `큰.txt` → `Size`. `cfg.guardrails.blocked_paths = ["secret"]` 일 때 `secret/a.md` → `Protected`(`.env` 류는 `.` 으로 시작해 목록에도 제외에도 나오지 않는다).
  - `caps_the_index_at_500`: `f000.md`..`f501.md` → docs 500개, skipped 2개 모두 `Limit`.
  - `resolve_rejects_escapes_and_links`: `resolve(folder, "../x")`, `"C:/Windows/win.ini"`, `"/etc/passwd"` 은 Err. 폴더 밖 임시 파일을 가리키는 심볼릭 링크(`std::os::windows::fs::symlink_file`, 권한 없어 실패하면 `mklink /J` 정션을 `Command` 로 만든다. 둘 다 실패하면 이 단언만 건너뛰고 `eprintln!("SKIPPED link")`)는 `scan` 목록에 없고 `resolve` 가 Err.
  - `missing_folder_is_an_error`: `scan(없는 경로)` 가 Err.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-core --test reference_scan -- --nocapture` / Expected: 컴파일 실패
- [ ] **Step 3: `scan`, `resolve` 구현**
- [ ] **Step 4: 통과 확인** — 같은 명령 / Expected: 5 passed, `SKIPPED link` 가 찍히지 않았는지 확인(찍혔으면 보고에 적는다)
- [ ] **Step 5: 커밋** — 메시지: `참조 문서: 폴더를 훑어 항상·필요 시 문서를 나누고 폴더 밖 경로를 막는다`

### Task 3: 항상 참조 배분과 요약

**Files:**
- Create: `crates/nexus-core/src/reference/plan.rs`
- Test: `crates/nexus-core/tests/reference_scan.rs` (같은 파일에 추가)

**Interfaces:**
- Consumes: `Index`, `DocEntry`, `cached_text`, `attachments::Kind`.
- Produces:
  ```rust
  pub enum DemoteReason { Chars, Media, Engine }   // serde lowercase
  pub struct Demoted { pub path: String, pub reason: DemoteReason }
  pub struct Prepared {
      pub folder: PathBuf,
      pub always_text: Vec<(String /*path*/, Arc<(String, bool)>)>,  // 프롬프트에 실을 글
      pub always_media: Vec<DocEntry>,                                 // 매 호출 넘길 PDF·이미지
      pub on_demand: Vec<OnDemand>,                                    // 목록
      pub demoted: Vec<Demoted>,
      pub skipped: Vec<Skipped>,                                       // scan 의 것 + 변환 실패(Broken)
      pub always_chars: usize,
  }
  pub struct OnDemand { pub entry: DocEntry, pub title: Option<String>, pub lines: Option<usize>, pub truncated: bool, pub unreadable_by_engine: bool }
  /// 변환(파일당 10초, spawn_blocking)까지 해서 프롬프트에 쓸 형태로 만든다.
  pub async fn prepare(index: Index, media_kinds: &[Kind]) -> Prepared;
  /// 이벤트·API 용 요약. skipped 는 앞 50개.
  pub struct Summary { pub always: Vec<String>, pub on_demand: usize, pub always_chars: usize, pub demoted: Vec<Demoted>, pub skipped: Vec<Skipped>, pub skipped_more: usize }
  impl Prepared { pub fn summary(&self) -> Summary; }
  ```
  - 배분: always 문서를 이름순으로 본다. 글·문서는 바꾼 글 길이를 더해 `ALWAYS_CHARS` 를 넘으면 그 문서부터는 `Chars` 로 옮긴다(뒤의 짧은 문서도 넣지 않는다: 순서가 예측 가능해야 한다). PDF·이미지는 엔진이 그 종류를 받지 않으면 `Engine`, 받으면 개수 6·합계 20MB 를 넘는 것부터 `Media`.
  - 필요 시 문서의 `title` 은 바꾼 글에서 `#` 으로 시작하는 첫 줄, 없으면 첫 비어 있지 않은 줄, 80자까지. PDF·이미지는 None.
  - 변환 실패·시간 초과는 그 문서를 docs 에서 빼고 `Skipped { reason: Broken }`.

- [ ] **Step 1: 실패하는 테스트 작성**
  - `always_overflow_is_demoted_in_name_order`: `항상/a.md`(15,000자), `항상/b.md`(8,000자), `항상/c.md`(10자) → always_text 는 a 만, demoted 는 `[(항상/b.md, Chars), (항상/c.md, Chars)]`, always_chars 15,000.
  - `pdf_in_always_depends_on_engine`: `항상/정책.pdf`(`%PDF-1.7` 시작) → `prepare(.., &[])` 는 `Demoted Engine` 이고 on_demand 항목의 `unreadable_by_engine == true`. `prepare(.., &[Kind::Pdf])` 는 always_media 에 들어간다. PDF 7개면 7번째가 `Media`.
  - `broken_document_is_skipped_not_fatal`: `항상/깨진.docx`(Task 1 의 잘린 docx) 와 `기능/결제.md` → skipped 에 `(항상/깨진.docx, Broken)`, on_demand 에 결제.md, title 은 그 파일의 `# ` 줄.
  - `summary_caps_skipped_at_50`: Format 으로 빠질 파일 60개 → `summary().skipped.len() == 50`, `skipped_more == 10`.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-core --test reference_scan` / Expected: 컴파일 실패
- [ ] **Step 3: `prepare`, `summary` 구현**
- [ ] **Step 4: 통과 확인** — 같은 명령 / Expected: 9 passed
- [ ] **Step 5: 커밋** — 메시지: `참조 문서: 항상 참조를 한도 안에서 배분하고 넘친 문서를 알린다`

### Task 4: 이벤트 계약과 Run 연결

**Files:**
- Modify: `crates/nexus-core/src/model.rs` (`EventBody` 에 두 변형)
- Modify: `crates/nexus-core/src/engine.rs` (`Run` 필드, `open` 복원)
- Modify: `studio/src/lib/types.ts` (`RunEventBody` 두 변형, `DemoteReason`, `SkipReason` 타입)
- Test: `crates/nexus-core/tests/engine.rs` (최상위에 추가)

**Interfaces:**
- Consumes: `Summary`, `Demoted`, `Skipped`.
- Produces:
  ```rust
  #[serde(rename = "reference.attached", rename_all = "camelCase")]
  ReferenceAttached { folder: String, always: Vec<String>, on_demand: usize, demoted: Vec<Demoted>, skipped: Vec<Skipped>, skipped_more: usize },
  #[serde(rename = "reference.read", rename_all = "camelCase")]
  ReferenceRead { step_id: String, role: String, path: String },
  ```
  `Demoted`, `Skipped` 는 `Serialize, Deserialize` 와 `rename_all = "camelCase"`.
  ```rust
  impl Run {
      /// 문서 폴더를 이 실행에 연결하고 reference.attached 를 남긴다. 한 번만 부른다.
      pub fn attach_reference(&self, summary: &Summary, folder: &Path);
      pub fn reference(&self) -> Option<PathBuf>;
  }
  ```
  `Run` 에 `reference: Mutex<Option<PathBuf>>`. `Run::open` 의 이벤트 순회에서 `ReferenceAttached { folder, .. }` 를 보면 복원한다.
  TS: `| { type: 'reference.attached'; folder: string; always: string[]; onDemand: number; demoted: { path: string; reason: 'chars' | 'media' | 'engine' }[]; skipped: { path: string; reason: 'format' | 'size' | 'protected' | 'broken' | 'limit' }[]; skippedMore: number }` 와 `| { type: 'reference.read'; stepId: string; role: string; path: string }`.

- [ ] **Step 1: 실패하는 테스트 작성** — `reference_link_is_recorded_without_content_and_restored_on_open`: 임시 데이터 폴더에 `Run::new`, 문서 폴더(`항상/핵심.md` 내용 `"비밀 문구 XYZ"`)를 `scan`→`prepare`→`attach_reference`. `audit.jsonl` 에 `"reference.attached"` 와 `"항상/핵심.md"` 가 있고 `"비밀 문구 XYZ"` 는 없다. `Run::open(data, &id).reference() == Some(folder)`.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-core --test engine reference_link` / Expected: 컴파일 실패
- [ ] **Step 3: Rust 변형·`Run` 메서드·복원 구현, `types.ts` 변형 추가**
- [ ] **Step 4: 통과 확인** — `cargo test -p nexus-core --test engine reference_link` PASS, `cd studio && npx tsc --noEmit` 오류 없음(새 변형을 다루지 않는 `switch` 가 있으면 Task 7 전까지 `default` 로 두어도 된다)
- [ ] **Step 5: 커밋** — 메시지: `참조 문서: 연결과 읽기를 이벤트로 남기고 지난 실행에서 복원한다`

### Task 5: 프롬프트 두 절과 `reference` 동작

**Files:**
- Modify: `crates/nexus-core/src/chat.rs`
- Test: `crates/nexus-core/tests/engine.rs` (`mod chat` 안, 기존 `Scripted` 모델 사용)

**Interfaces:**
- Consumes: `Run::reference()`, `scan`, `prepare`, `resolve`, `cached_text`, `Prepared`, `ReferenceRead`.
- Produces:
  - `Action::Reference { path: String, #[serde(default)] from: Option<usize> }` (`"type":"reference"`).
  - `ChatSession` 필드 `reference: Mutex<Option<Prepared>>` 와 `requested_media: Mutex<Vec<String>>`(이번 지시·단계에서 요청된 PDF·이미지 상대 경로).
  - `fn refresh_reference(&self)` (async): `run.reference()` 가 있으면 `scan` + `prepare(.., &self.model.media_kinds())` 로 다시 만든다. `scan` 이 실패하면(폴더가 사라짐) `None` 으로 두고 프롬프트에 "reference folder is no longer available" 한 줄을 싣는다. `run_turn_with` 의 `done_log` 비우는 곳과 `run_sop_step` 의 `session.work` 직전에서 부르고, 같은 곳에서 `requested_media` 를 비운다.
  - `build_prompt` 에 브리프 다음·스킬 목록 앞으로 두 절: `## Reference documents: always`(각 `### {path}` + 글, 잘렸으면 표시, demoted 가 있으면 이유와 함께 "moved to on demand" 줄)와 `## Reference documents: on demand`(첫 줄 안내 + `- {path} ({kind}, {lines} lines|{bytes} bytes) — {title}`, `unreadable_by_engine` 이면 `— cannot be opened with this engine`). 문서 폴더가 없으면 두 절 모두 비운다. 프로토콜 설명에 `reference` 동작 한 줄을 더한다.
  - `media_inputs` 는 always_media → requested_media → 대화 자료(최근 것부터) 순으로 `MEDIA_PER_CALL`·`MEDIA_BYTES_PER_CALL` 안에서 담는다. 참조 자료의 `MediaInput.name` 은 `reference:{path}`.
  - SOP 모드의 엔진 호출을 `self.model.complete(&prompt)` 에서 `self.model.complete_with(&prompt, &media)` 로 바꾼다(`tokio::select!` 는 유지).
  - `Action::Reference` 처리: `resolve` 실패, 목록에 없음, skipped·demoted(Engine) 문서는 `action_failed = true` 와 `reference {path} -> ERROR: ...`. 글·문서는 `cached_text` 후 `read_window(text, from)` 를 `reference {path} ->\n...` 로. PDF·이미지는 엔진이 받으면 `requested_media` 에 넣고 `reference {path} -> sent with your next message`. 성공하면 `ReferenceRead` 이벤트.

- [ ] **Step 1: 실패하는 테스트 작성** (`mod chat`)
  - `reference_documents_reach_the_prompt_and_are_read_on_demand`: 문서 폴더 `항상/핵심.md`("코드명 파란고래-7341"), `기능/결제.md`(900줄), `spec.docx`(Task 1 fixture 복사). 대본: 1) `{"actions":[{"type":"reference","path":"기능/결제.md","from":400},{"type":"reference","path":"spec.docx"},{"type":"reference","path":"../x"},{"type":"read","path":"기능/결제.md"}],"done":false}` 2) `{"actions":[{"type":"say","text":"ok"}],"done":true}`. 실행에 `attach_reference` 후 세션 시작, `run_turn` 한 번. 단언: 첫 프롬프트에 `"## Reference documents: always"`, `"파란고래-7341"`, `"기능/결제.md"` 가 있다. 둘째 프롬프트에 `"reference 기능/결제.md ->"` 와 `"lines 400-"`, docx 결과에 `"파란고래-7341"`, `"../x -> ERROR"`, 작업 폴더 read 는 ERROR(참조 문서는 작업 폴더에 없다). 이벤트에 `reference.read` 가 2개. 작업 폴더(`run.workspace()`)에 파일이 하나도 생기지 않았다.
  - `reference_pdf_is_sent_only_to_engines_that_take_it`: `항상/정책.pdf` + `안내.pdf`. `Scripted::taking(.., vec![Kind::Pdf])` 에서 대본 1) `reference 안내.pdf` 2) done. 첫 호출 media 이름은 `["reference:항상/정책.pdf"]`, 둘째 호출은 `["reference:항상/정책.pdf", "reference:안내.pdf"]`. `Scripted::new`(글만)에서는 첫 프롬프트 on demand 목록의 정책.pdf 줄에 `"cannot be opened with this engine"`, reference 요청은 ERROR.
  - `deleted_reference_file_returns_an_error_and_the_turn_continues`: 대화 시작 후 `기능/결제.md` 를 지우고 `reference 기능/결제.md` → 결과에 `ERROR`, 턴은 `turn.failed` 없이 끝난다. 다음 `run_turn` 의 프롬프트 목록에 결제.md 가 없다.
  - `sop_step_sees_reference_documents`: `ChatSession::run_sop_step` 으로 한 단계 돌리고(기존 SOP 테스트의 sop·step 준비 방식을 따른다) 첫 프롬프트에 항상 참조 글이 있는지.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-core --test engine chat::reference -- --nocapture` / Expected: 실패
- [ ] **Step 3: 구현** (위 Interfaces 대로)
- [ ] **Step 4: 통과 확인** — Run: `cargo test -p nexus-core` / Expected: 모두 통과(기존 첨부 테스트 포함)
- [ ] **Step 5: 커밋** — 메시지: `참조 문서: 항상 참조를 프롬프트에 싣고 reference 동작으로 필요할 때 읽는다`

### Task 6: 서버 API

**Files:**
- Modify: `crates/nexus-server/src/lib.rs`
- Test: `crates/nexus-server/tests/` 의 기존 API 테스트 파일(없으면 `crates/nexus-server/tests/reference_api.rs` 생성, 기존 서버 테스트가 라우터를 만드는 방식을 따른다)

**Interfaces:**
- Consumes: `reference::{scan, prepare, Summary}`, `Run::attach_reference`.
- Produces:
  - `StartChat`·`StartRun` 에 `#[serde(default)] reference_path: Option<String>`.
  - `async fn attach_reference(run: &Run, path: Option<&str>, cfg: &HarnessConfig, media_kinds: &[Kind]) -> Result<(), ApiError>`: 비어 있으면 아무것도 안 한다. `scan` 실패는 400(`참조 문서 폴더를 찾을 수 없습니다: {path}`). `start_chat` 에서는 `create_run` 직후, `start_run` 에서는 엔진이 있을 때만(`req.engine.is_some()`) 부른다. 400 이면 방금 만든 실행을 등록하지 않는다(등록 전에 검사: `scan` 을 `create_run` 전에 한 번 해서 폴더를 확인한다).
  - `POST /api/reference/check` `{ path: String, engine?: String }` → `Summary` 를 camelCase JSON 으로(`always` 는 개수 `always: usize` 로 바꿔 보내고, 화면용으로 `alwaysChars`, `limit: 20000`, `onDemand`, `demoted`, `skipped`, `skippedMore`). `engine` 이 있으면 `load_engines` 에서 그 엔진의 `CliModel` 을 만들어 `media_kinds()` 를 쓴다. 하네스는 프로젝트 `harness.toml` 을 쓴다.

- [ ] **Step 1: 실패하는 테스트 작성**
  - `check_counts_and_names_demoted_and_skipped`: 임시 폴더(`항상/a.md` 15,000자, `항상/b.md` 8,000자, `기능/c.md`, `백업.zip`) → 200, `always == 1`, `onDemand == 2`, `demoted[0] == {path:"항상/b.md", reason:"chars"}`, `skipped[0].reason == "format"`.
  - `check_rejects_missing_folder`: 없는 경로 → 400.
  - `simulated_sop_ignores_reference_path`: 엔진 없이 `POST /api/runs` + `referencePath` → 200, 이벤트에 `reference.attached` 없음.
  - `chat_with_missing_reference_folder_is_rejected`: 엔진 검사보다 먼저 막히지 않으면 이 테스트는 테스트용 엔진이 필요하다. 기존 테스트에 가짜 엔진 등록 방식이 없으면 이 단언은 Task 8 의 verify-reference 로 옮기고 계획에서 지운 것을 보고에 적는다.
- [ ] **Step 2: 실패 확인** — Run: `cargo test -p nexus-server` / Expected: 실패
- [ ] **Step 3: 구현**
- [ ] **Step 4: 통과 확인** — Run: `cargo test --workspace && cargo clippy --workspace` / Expected: 모두 통과, clippy 경고 없음
- [ ] **Step 5: 커밋** — 메시지: `참조 문서: 대화·SOP 시작에 참조 폴더를 받고 미리 확인 API 를 연다`

### Task 7: Studio 화면

**Files:**
- Create: `studio/src/components/ReferenceField.tsx`
- Modify: `studio/src/lib/api.ts` (`checkReference`, `startChat`·`startRun` 인자에 `referencePath`)
- Modify: `studio/src/components/Studio.tsx` (저장소 칸 옆 배치, `SavedSession.referencePath`, 시작 요청에 전달)
- Modify: `studio/src/lib/runState.ts`, `studio/src/components/Timeline.tsx`, `studio/src/components/Chat.tsx` (새 이벤트 표시)
- Modify: `studio/src/app/globals.css` 또는 기존 스타일 파일(칸 아래 요약·경고·접힌 목록)

**Interfaces:**
- Consumes: `POST /api/reference/check` 응답, Task 4 의 TS 이벤트 타입.
- Produces:
  - `api.checkReference(path: string, engine?: string): Promise<ReferenceCheck>`; `ReferenceCheck = { always: number; onDemand: number; alwaysChars: number; limit: number; demoted: {path; reason}[]; skipped: {path; reason}[]; skippedMore: number }` 를 `types.ts` 에.
  - `<ReferenceField value onChange engineId simulated locked />`: 입력 칸 + `찾아보기`(`FolderPicker`, 저장소 칸과 같은 방식) + 500ms 디바운스로 `checkReference`. 값은 localStorage `nexusforge.reference` 에도 저장(브리프와 무관).
  - 화면 문구(그대로 쓴다):
    - placeholder: `참조 문서 폴더 (선택)`
    - 도움말(title): `` `항상` 폴더에 둔 문서는 매번 참고하고, 나머지는 에이전트가 필요할 때 읽습니다. ``
    - 요약: `항상 참조 {n}개({chars}자) · 필요 시 참조 {m}개 · 제외 {k}개`
    - 옮겨짐 경고: `항상 참조 중 {d}개는 필요 시 참조로 옮겨집니다: {path}({이유}), ...` 이유 문구: chars `2만 자 초과`, media `한 번에 넘길 수 있는 자료 한도 초과`, engine `이 엔진은 받지 않음`
    - 제외 접힌 목록 머리: `제외 {k}개` / 이유 문구: format `읽을 수 없는 형식`, size `너무 큼`, protected `보호 경로`, broken `열 수 없는 파일`, limit `500개 초과`. `skippedMore > 0` 이면 끝에 `외 {skippedMore}개`.
    - 시뮬레이션: `시뮬레이션에서는 참조 문서를 쓰지 않습니다`
    - 확인 실패: 서버 오류 메시지를 그대로 빨간 글씨로.
  - 타임라인: `reference.attached` → `참조 문서 연결: 항상 {always.length}개, 필요 시 {onDemand}개` (펼치면 항상 목록·옮겨진 문서·제외 문서). `reference.read` → `참조 문서 읽음: {path}`. `Chat.tsx` 의 작업 내역 목록(`'tool.read'` 가 있는 배열)에 `'reference.read'` 를 더한다.

- [ ] **Step 1: 구현** (위 문구와 동작대로)
- [ ] **Step 2: 타입·빌드 확인** — Run: `cd studio && npx tsc --noEmit && npm run build` / Expected: 오류 없음
- [ ] **Step 3: 커밋** — 메시지: `참조 문서: 저장소 칸 옆에서 폴더를 고르고 미리 확인한다`

### Task 8: 검증 스크립트, 문서, 실제 엔진 확인

**Files:**
- Modify: `scripts/verify-brief.mjs` (참조 칸: 찾아보기로 고르기, 요약 숫자, 새로 고치면 값 유지, 브리프를 지워도 값 유지)
- Create: `scripts/verify-reference.mjs` (`scripts/verify-attach.mjs` 의 서버 띄우기·브라우저·엔진 선택 방식을 따른다)
- Modify: `README.md` (실행 절의 사용법, API 표에 `referencePath` 와 `POST /api/reference/check`, 지원 형식 표, 검증 목록), `AGENTS.md` (검증 절에 "참조 문서(`reference/`, 참조 칸)를 바꿨으면 `node scripts/verify-reference.mjs`")

**Interfaces:**
- `verify-reference.mjs` 가 만드는 문서 폴더(임시, 한글·공백 경로 `참조 문서 {시각}`):
  - `항상/핵심 규칙.md`: "이 프로젝트의 모든 함수 이름은 접두사 nf_ 로 시작한다."
  - `기능/환불.docx`: Task 1 fixture `spec.docx` 복사(코드명 파란고래-7341).
  - `기능/정산.hwp`: fixture `spec.hwp` 복사.
  - `백업.zip`: 제외 확인용.
  - 저장소 함께 쓰기 확인용으로, 임시 git 저장소를 만들고 그 안의 `docs/` 를 참조 폴더로도 고르는 경우를 하나 돈다.
- 확인 항목:
  1. 화면: 참조 칸 요약이 `항상 참조 1개` · `필요 시 참조 2개` · `제외 1개` 이고, 제외 목록에 `백업.zip(읽을 수 없는 형식)`.
  2. 대화(claude): "add 함수를 만들어 줘" → 작업 폴더에 쓴 코드에 `nf_` 접두사.
  3. 대화(claude): "환불 승인 단계의 코드명이 뭐야? 참조 문서에서 찾아 답해 줘" → 타임라인에 `참조 문서 읽음: 기능/환불.docx`, 답에 `파란고래-7341`.
  4. 대화(codex, 설치돼 있으면): 3 과 같은 질문을 `기능/정산.hwp` 로. 설치 안 됐으면 `SKIPPED codex` 출력.
  5. SOP(엔진 claude, 짧은 SOP 하나): `reference.attached` 이벤트, 첫 단계 산출물에 `nf_`.
  6. 저장소 + 같은 저장소의 `docs/` 를 참조로: 변경 탭에 `docs/` 파일이 나오지 않는다.
  7. `audit.jsonl` 에 `nf_ 로 시작한다` 와 `파란고래-7341` 이 참조 문서 내용으로는 실리지 않는다(에이전트의 답 `agent.message` 에 나오는 것은 허용되므로 `reference.*` 이벤트 줄만 검사).

- [ ] **Step 1: `verify-brief.mjs` 확장과 `verify-reference.mjs` 작성**
- [ ] **Step 2: 엔진 없는 검증** — Run: `node scripts/verify-brief.mjs` / Expected: 전부 통과
- [ ] **Step 3: 실제 엔진 검증** — 서버를 `env -u CLAUDECODE` 로 띄우고 Run: `node scripts/verify-reference.mjs` / Expected: 1-7 통과(4 는 SKIPPED 가능)
- [ ] **Step 4: 기존 회귀 검증** — Run: `node scripts/verify-live.mjs`, `node scripts/verify-studio.mjs`, `node scripts/verify-attach.mjs` / Expected: 통과. Docker 가 꺼져 있으면 켜고 돌린다. `--host` 를 쓴 경우 보고에 적는다.
- [ ] **Step 5: 전체 확인** — Run: `cargo test --workspace && cargo clippy --workspace && cd studio && npx tsc --noEmit && npm run build`
- [ ] **Step 6: README·AGENTS 갱신 후 커밋** — 메시지: `참조 문서: 검증 스크립트와 사용법 문서`
