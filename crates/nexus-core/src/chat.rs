//! 대화형 개발 에이전트. 사용자의 지시를 받아 AI 엔진과 여러 번 주고받으며 일한다.
//! 엔진은 "하려는 행동"을 JSON 으로 말할 뿐이고, 읽기·쓰기·실행은 모두 하네스를 거쳐
//! 격리된 작업공간 안에서만 수행한다.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, Result};
use serde::Deserialize;

use crate::config::HarnessConfig;
use crate::attachments::{Attachment, Kind, Store};
use crate::engine::{Run, STOPPED_BY_USER};
use crate::engines::{error_kind, ChatModel, MediaInput};
use crate::guardrails;
use crate::hooks;
use crate::memory::{MemoryStore, Scope};
use crate::model::*;
use crate::reference::{self, DocKind, Prepared, MEDIA_BYTES_PER_CALL, MEDIA_PER_CALL};
use crate::skills::SkillRegistry;

/// 한 번의 지시에서 엔진과 주고받는 최대 횟수의 기본값. 대화는 하네스의 `[chat] max_iterations` 로, SOP 는 단계의
/// `max_iterations` 로 바꿀 수 있다.
pub const MAX_ITERATIONS: u32 = crate::config::DEFAULT_MAX_ITERATIONS;
/// 엔진이 답하는 동안 받은 양을 화면에 알리는 간격
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(500);
/// SOP 모드에서 형식이 틀린 답을 연달아 몇 번까지 다시 받을지.
const MAX_MALFORMED_REPLIES: u32 = 2;
/// 프롬프트에 싣는 대화 기록의 최대 길이(문자)
const TRANSCRIPT_BUDGET: usize = 28_000;
/// 행동 결과 한 덩어리(`RESULTS:`)의 최대 길이(문자)
const RESULT_BUDGET: usize = TRANSCRIPT_BUDGET / 2;
const READ_LIMIT: usize = 8_000;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Say { text: String },
    Read {
        path: String,
        /// 읽기 시작할 줄(1부터). 큰 파일을 나눠 읽을 때 쓴다.
        #[serde(default)]
        from: Option<usize>,
    },
    /// 파일에서 `find` 와 정확히 일치하는 한 곳을 `replace` 로 바꾼다. 큰 파일을 통째로 다시 쓰지 않기 위한 것.
    Edit { path: String, find: String, replace: String },
    /// 폴더 안의 항목을 본다. 파일이 많아 프롬프트의 목록이 접혀 있을 때 쓴다.
    List {
        #[serde(default)]
        path: String,
    },
    /// 작업 폴더의 파일 내용에서 글을 찾는다. 하네스가 직접 찾아 `경로:줄: 내용` 으로 돌려준다.
    Search {
        query: String,
        /// 찾을 범위: 폴더나 파일 하나. 비어 있으면 작업 폴더 전체.
        #[serde(default)]
        path: String,
        /// `query` 를 정규식으로 본다. 아니면 글자 그대로 찾는다.
        #[serde(default)]
        regex: bool,
    },
    Write { path: String, content: String },
    Run { command: String },
    /// 스킬 본문을 불러온다(목록에는 이름과 설명만 실려 있다). `file` 을 주면 그 스킬의 참조 파일
    /// (`references/` 의 규칙 전문 등)을 읽는다. 긴 파일은 `from` 으로 나눠 읽는다.
    Skill {
        name: String,
        #[serde(default)]
        file: Option<String>,
        #[serde(default)]
        from: Option<usize>,
    },
    /// 리뷰 게이트에서 지적 하나를 남긴다. 리뷰 게이트가 아닌 단계에서는 받지 않는다.
    Finding(Finding),
    /// 다음 대화에서도 쓸 결정 사항·프로젝트 사실을 장기 메모리에 남긴다.
    Remember {
        text: String,
        /// "repo"(이 저장소에서만) 또는 "global"(모든 프로젝트). 적지 않으면 저장소를 연결한 실행은 저장소, 아니면 전역이다.
        #[serde(default)]
        scope: Option<Scope>,
    },
    /// 사용자가 붙인 긴 글 파일의 뒷부분을 읽는다(첨부는 작업 폴더 밖에 있어 `read` 로는 읽을 수 없다).
    Attachment {
        name: String,
        #[serde(default)]
        from: Option<usize>,
    },
    /// 참조 문서 폴더의 문서를 읽는다(작업 폴더 밖에 있어 `read` 로는 읽을 수 없다).
    Reference {
        path: String,
        #[serde(default)]
        from: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reply {
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub done: bool,
}

/// `start` 의 `{` 에서 시작해 짝이 맞는 `}` 까지를 잘라 낸다.
pub(crate) fn balanced(text: &str, start: usize) -> Option<&str> {
    let (mut depth, mut in_str, mut escaped) = (0usize, false, false);
    for (i, ch) in text[start..].char_indices() {
        if in_str {
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

/// 엔진 출력에서 행동 객체를 찾아낸다. 코드 블록이나 앞뒤 설명이 붙어 있어도 되고,
/// 설명에 `{id}` 나 `{"port": 3000}` 같은 무관한 JSON 이 먼저 나와도 뒤의 행동 객체를 찾는다.
fn find_reply(text: &str) -> std::result::Result<Reply, String> {
    let mut first_error = None;
    let mut from = 0;
    while let Some(offset) = text[from..].find('{') {
        let start = from + offset;
        from = start + 1;
        match balanced(text, start) {
            Some(json) => {
                // `Reply` 의 두 필드 모두 기본값이 있어, 설명 속 `{"port": 3000}` 도 빈 `Reply` 로 읽힐 수 있다.
                // `actions` 나 `done` 키가 실제로 있는 객체만 행동 답으로 본다.
                let is_reply_shape = serde_json::from_str::<serde_json::Value>(json)
                    .ok()
                    .and_then(|v| v.as_object().map(|o| o.contains_key("actions") || o.contains_key("done")))
                    .unwrap_or(false);
                if !is_reply_shape {
                    first_error.get_or_insert_with(|| "행동 객체(actions/done)가 아닙니다".to_string());
                    from = start + json.len();
                    continue;
                }
                match serde_json::from_str::<Reply>(json) {
                    Ok(reply) => return Ok(reply),
                    Err(e) => {
                        first_error.get_or_insert_with(|| e.to_string());
                        // 틀린 객체는 통째로 건너뛴다. 그 안쪽의 작은 객체를 답으로 잘못 읽지 않는다.
                        from = start + json.len();
                    }
                }
            }
            None => {
                first_error.get_or_insert_with(|| "JSON 객체가 닫히지 않았습니다".to_string());
            }
        }
    }
    Err(first_error.unwrap_or_else(|| "JSON 객체가 없습니다".to_string()))
}

/// 엔진 답을 해석한다. 약속한 형식이 아니면 전체를 사용자에게 하는 말로 보고 턴을 끝낸다.
pub fn parse_reply(text: &str) -> Reply {
    find_reply(text)
        .ok()
        .filter(|r| !r.actions.is_empty() || r.done)
        .unwrap_or_else(|| Reply { actions: vec![Action::Say { text: text.trim().to_string() }], done: true })
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}\n…(이하 생략)", text.chars().take(max).collect::<String>())
    }
}

/// `from` 번째 줄(1부터)에서 시작해 `READ_LIMIT` 문자 안에 들어가는 줄까지 잘라, 어디까지 보여 줬는지 함께 알려 준다.
fn read_window(content: &str, from: Option<usize>) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = from.unwrap_or(1).max(1);
    if start > total.max(1) {
        return format!("(the file has only {total} lines)");
    }
    let mut shown = String::new();
    let mut end = start - 1;
    for line in lines.iter().skip(start - 1) {
        if !shown.is_empty() && shown.chars().count() + line.chars().count() > READ_LIMIT {
            break;
        }
        shown.push_str(line);
        shown.push('\n');
        end += 1;
    }
    if start == 1 && end >= total {
        return shown;
    }
    let shown = clip(&shown, READ_LIMIT * 2);
    if end >= total {
        format!("{shown}(lines {start}-{end} of {total}; end of file)")
    } else {
        format!(
            "{shown}(lines {start}-{end} of {total}. NOT the whole file: read again with \"from\": {} to continue. Change it with \"edit\", never with \"write\".)",
            end + 1
        )
    }
}

/// 프롬프트에 싣는 파일 목록의 최대 줄 수
const LISTING_LIMIT: usize = 250;

/// `prefix` 폴더 아래의 파일을 `depth` 단계까지만 펼친 목록. 더 깊은 곳은 `폴더/ (N files)` 로 접는다.
fn collapse(files: &[String], prefix: &str, depth: usize) -> Vec<String> {
    let mut entries: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for file in files {
        let Some(rest) = (if prefix.is_empty() { Some(file.as_str()) } else { file.strip_prefix(prefix) }) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() <= depth {
            entries.insert(file.clone(), 0);
        } else {
            *entries.entry(format!("{prefix}{}/", parts[..depth].join("/"))).or_insert(0) += 1;
        }
    }
    entries.into_iter().map(|(path, count)| if count == 0 { path } else { format!("{path} ({count} files)") }).collect()
}

/// 프롬프트용 파일 목록. 한도를 넘으면 깊은 폴더부터 접고, `list` 행동으로 들여다보게 한다.
fn file_listing(files: &[String]) -> String {
    if files.is_empty() {
        return "(empty)".into();
    }
    if files.len() <= LISTING_LIMIT {
        return files.join("\n");
    }
    let mut lines = collapse(files, "", 1);
    for depth in 2..=6 {
        let deeper = collapse(files, "", depth);
        if deeper.len() > LISTING_LIMIT {
            break;
        }
        lines = deeper;
    }
    let hidden = lines.len().saturating_sub(LISTING_LIMIT);
    lines.truncate(LISTING_LIMIT);
    if hidden > 0 {
        lines.push(format!("… ({hidden} more entries)"));
    }
    format!(
        "{}\n({} files in total. Folders shown with a file count are collapsed: use the \"list\" action to look inside.)",
        lines.join("\n"),
        files.len()
    )
}

fn join_or(items: &[String], empty: &str) -> String {
    if items.is_empty() {
        empty.to_string()
    } else {
        items.join(", ")
    }
}

fn restored_note(step_id: &str) -> String {
    format!(
        "HARNESS: The user rolled the workspace back to the checkpoint saved at '{step_id}'. File changes made after that checkpoint are gone, even if the conversation above mentions them. Read a file again before you rely on or change it."
    )
}

pub struct ChatSession {
    pub run: Arc<Run>,
    model: Arc<dyn ChatModel>,
    config: HarnessConfig,
    skills: SkillRegistry,
    /// 모든 프로젝트에 쓰는 메모
    memory: MemoryStore,
    /// 연결한 저장소에서만 쓰는 메모. 저장소를 연결하지 않았으면 없다.
    repo_memory: Option<MemoryStore>,
    /// 지시(SOP 는 단계) 하나에서 엔진과 주고받는 최대 횟수
    max_iterations: u32,
    /// 이 대화에서 불러온 스킬 이름. 본문은 프롬프트에 계속 실린다.
    loaded_skills: Mutex<Vec<String>>,
    human: String,
    agent: String,
    harness: String,
    transcript: Mutex<Vec<String>>,
    busy: AtomicBool,
    cancel: AtomicBool,
    /// 중단 요청을 기다리는 엔진 호출에 알린다.
    cancel_signal: tokio::sync::Notify,
    turns: AtomicU32,
    sop_mode: bool,
    /// 사용자가 대화를 시작할 때 정한 프로젝트 브리프(PRD, 스택, 아키텍처, 컨벤션). 프롬프트에 항상 실린다.
    brief: Mutex<Option<String>>,
    /// 이번 지시(SOP 에서는 이번 단계)에서 이미 한 행동의 한 줄 요약. 자세한 결과가 대화 기록에서
    /// 밀려나도 이 목록은 남아, 같은 읽기와 명령을 되풀이하지 않게 한다.
    done_log: Mutex<Vec<String>>,
    /// 사용자가 이 대화에 붙인 자료(붙인 순서). 글 파일은 내용을 프롬프트에 싣고, 이미지와 PDF 는 엔진 호출에 함께 넘긴다.
    attached: Mutex<Vec<Attachment>>,
    /// 참조 문서 폴더를 훑어 프롬프트에 쓸 형태로 만든 것. 지시(SOP 는 단계)를 시작할 때마다 다시 만든다.
    reference: Mutex<Option<Prepared>>,
    /// 이번 지시(SOP 는 단계)에서 에이전트가 요청한 참조 PDF·이미지. 끝날 때까지 엔진 호출마다 함께 넘긴다.
    requested_media: Mutex<Vec<String>>,
    /// 이 단계가 읽기 전용인지(SOP 의 `access: read` 역할, 리뷰 게이트). 쓰기·부분 수정·명령 실행을 막는다.
    read_only: bool,
    /// 리뷰 게이트 단계인지. 이때만 `finding` 동작을 받는다.
    review: bool,
    /// 리뷰 게이트에서 받은 지적
    findings: Mutex<Vec<Finding>>,
    /// 실행을 시작할 때 읽어 둔 저장소 지침. 지시(SOP 는 단계)를 시작할 때 채운다.
    instructions: Mutex<Vec<crate::engine::Instruction>>,
}

/// 리뷰 지적을 기록에 싣기 좋게 다듬는다: 앞뒤 공백을 지우고 긴 글을 자른다.
pub fn tidy_finding(mut finding: Finding) -> Finding {
    let cut = |s: &str, max: usize| -> String {
        let s = s.trim();
        if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
    };
    finding.message = cut(&finding.message, 500);
    finding.path = finding.path.as_deref().map(|p| cut(p, 300)).filter(|p| !p.is_empty());
    finding.rule = finding.rule.as_deref().map(|r| cut(r, 120)).filter(|r| !r.is_empty());
    finding
}

/// 지적 하나를 한 줄로: `P1 src/a.ts:12 메시지 [규칙]`
pub fn describe_finding(f: &Finding) -> String {
    let at = match (&f.path, f.line) {
        (Some(p), Some(l)) => format!(" {p}:{l}"),
        (Some(p), None) => format!(" {p}"),
        _ => String::new(),
    };
    let rule = f.rule.as_deref().map(|r| format!(" [{r}]")).unwrap_or_default();
    format!("{:?}{at} {}{rule}", f.priority, f.message)
}

/// SOP 목표에 붙인 자료. 모든 단계의 에이전트가 함께 본다.
fn goal_attachments(events: &[RunEvent]) -> Vec<Attachment> {
    events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::RunStarted { attachments, .. } => Some(attachments.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// 프롬프트에 싣는 글 첨부의 한도(문자): 파일 하나, 전체
const ATTACHED_TEXT_EACH: usize = 12_000;
const ATTACHED_TEXT_TOTAL: usize = 30_000;

/// 프롬프트에 싣는 "이미 한 행동" 목록의 최대 줄 수
const DONE_LOG_LIMIT: usize = 80;

impl ChatSession {
    /// SOP의 역할과 step id를 유지하면서 기존 읽기·쓰기·실행 하네스를 재사용한다.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_sop_step(
        run: Arc<Run>, sop: &Sop, step: &Step, goal: &str,
        model: Arc<dyn ChatModel>, config: HarnessConfig, skills: SkillRegistry,
    ) -> Result<Vec<Finding>, String> {
        let role = sop.role(&step.role).ok_or("SOP 역할이 없습니다")?;
        let harness = sop.roles.iter().find(|r| r.kind == RoleKind::Harness).ok_or("하네스 역할이 없습니다")?;
        // 체크포인트로 되돌린 구간에서 한 말과 실패는 지금 작업 폴더와 맞지 않으므로 전하지 않는다.
        let history = run.effective_events();
        let mut context: Vec<String> = history.iter().filter_map(|event| match &event.body {
            EventBody::AgentMessage { role, text, .. } => Some(format!("{role}: {text}")),
            EventBody::ApprovalResolved { approved, reason, .. } => Some(match (approved, reason) {
                (true, _) => "Human approval: approved".to_string(),
                (false, Some(reason)) => format!("Human approval: REJECTED. Reason given by the reviewer: {reason}"),
                (false, None) => "Human approval: REJECTED (no reason given)".to_string(),
            }),
            EventBody::ExitChecked { met: false, items, .. } => Some(format!(
                "Exit criteria NOT met: {}",
                items.iter().filter(|i| !i.ok).map(|i| format!("{} ({})", i.label, i.detail)).collect::<Vec<_>>().join("; ")
            )),
            EventBody::RunFailed { reason } => Some(format!(
                "An earlier attempt failed: {reason}. The run was resumed from the unfinished step; fix the cause instead of repeating the same attempt."
            )),
            EventBody::CheckpointRestored { step_id, .. } => Some(format!(
                "The user rolled the workspace back to the checkpoint of step '{step_id}'. Anything done after it is gone: read the files before relying on them."
            )),
            EventBody::RunStopped { step_id, .. } => Some(format!(
                "Run stopped (by the user, or because the server shut down) during step '{step_id}' and later resumed. Files from that interrupted attempt may be incomplete: read and check them before relying on them."
            )),
            EventBody::ReviewChecked { step_id, role, findings, blocking, round, .. } => Some(if findings.is_empty() {
                format!("Review '{step_id}' by {role} (round {round}): no findings.")
            } else {
                format!(
                    "Review '{step_id}' by {role} (round {round}): {blocking} blocking (P1) finding(s).\n{}",
                    findings.iter().map(|f| format!("  - {}", describe_finding(f))).collect::<Vec<_>>().join("\n")
                )
            }),
            EventBody::StepSkipped { step_id, detail, .. } => Some(format!("Step '{step_id}' was skipped: {detail}")),
            EventBody::ExitChecked { met: true, items, .. } => Some(format!(
                "Exit criteria met (judged by the harness): {}",
                items.iter().map(|i| format!("{} ({})", i.label, i.detail)).collect::<Vec<_>>().join("; ")
            )),
            EventBody::RequirementsChecked { items, .. } => Some(format!(
                "Requirements judged by the harness from the test output: {}",
                items.iter().map(|i| format!("{} {:?}", i.id, i.status)).collect::<Vec<_>>().join(", ")
            )),
            _ => None,
        }).collect();
        // 이미 끝냈던 단계를 다시 하는 것이면(뒤의 게이트에서 반려·미달) 그 사실을 알린다.
        if history.iter().any(|e| matches!(&e.body, EventBody::StepCompleted { step_id, .. } if step_id == &step.id)) {
            context.push(
                "You already completed this step once, but a later gate rejected the result (see the rejection or the unmet exit criteria above). Redo this step now: read your earlier artifacts and change them so that the stated reason is resolved. Do not just repeat the earlier output.".to_string(),
            );
        }
        let data = run.dir().parent().and_then(Path::parent).ok_or("데이터 경로가 없습니다")?;
        let session = Self {
            memory: MemoryStore::new(data),
            repo_memory: run.repo().map(|link| MemoryStore::for_repo(data, &link.source)),
            max_iterations: step.max_iterations.unwrap_or(MAX_ITERATIONS),
            run: run.clone(), model, config, skills,
            loaded_skills: Mutex::new(step.skills.clone()),
            human: String::new(), agent: role.id.clone(), harness: harness.id.clone(),
            transcript: Mutex::new(Vec::new()), busy: AtomicBool::new(true),
            cancel: AtomicBool::new(false), cancel_signal: tokio::sync::Notify::new(), turns: AtomicU32::new(0),
            sop_mode: true,
            // SOP 에서는 목표(PRD) 자체가 대화 기록의 고정 항목으로 실린다.
            brief: Mutex::new(None),
            done_log: Mutex::new(Vec::new()),
            attached: Mutex::new(goal_attachments(&history)),
            reference: Mutex::new(None),
            requested_media: Mutex::new(Vec::new()),
            read_only: sop.read_only(step),
            review: step.gate == Some(Gate::Review),
            findings: Mutex::new(Vec::new()),
            instructions: Mutex::new(Vec::new()),
        };
        session.refresh_reference().await;
        // 목표에 ID 를 붙여 적은 요구사항이 있으면, 하네스가 완료 게이트에서 ID 로 테스트를 찾아 판정한다는 것을 알린다.
        let ids: Vec<String> = crate::requirements::extract(goal).into_iter().map(|r| r.id).collect();
        let tracking = if ids.is_empty() {
            String::new()
        } else {
            format!(
                "\nREQUIREMENT TRACKING: the requirements above carry IDs ({}). At the final gate the harness judges each one from the tests, not from what you say: a requirement counts only when a test file names its ID and that test passes. When you write a test for a requirement, put the exact ID in the test name (for example: test('AC-1: ...')). Do not rename or invent IDs.",
                ids.join(", ")
            )
        };
        let duty = if session.review {
            format!(
                "This step is a REVIEW GATE and you are READ-ONLY: you cannot write, edit or run commands. Read the changed files and judge them against the project requirements, the repository instructions and the loaded skills. Report every problem with one \"finding\" action and finish with \"done\": true. A P1 finding sends the work back to be fixed (at most {} times), so use P1 only for real blockers. Your review can only stop the run; it never counts as proof that the work is complete.",
                step.review_rounds()
            )
        } else if session.read_only {
            "You are READ-ONLY in this step: you cannot write, edit or run commands. Read what you need and report your result to the next roles with \"say\".".to_string()
        } else {
            "Read earlier artifacts from the workspace before changing them. Write durable artifacts for downstream roles.".to_string()
        };
        session.remember(format!(
            "PROJECT REQUIREMENTS AND DESIGN STACK:\n{goal}{tracking}\nSOP: {}\nYour role: {} — {}\nRole responsibilities: {}\nCurrent step: {}\nStep acceptance criteria: {}\nEarlier role handoffs:\n{}\nComplete ONLY this step. {duty} Never claim completion without checking your work.",
            sop.name, role.name, role.title, role.description.as_deref().unwrap_or(""),
            step.title, step.goal.as_deref().unwrap_or(&step.title), context.join("\n"),
        ));
        session.work(&step.id).await?;
        let findings = std::mem::take(&mut *session.findings.lock().unwrap());
        Ok(findings)
    }

    /// `sop` 는 사람·에이전트·하네스 역할을 하나씩 가진 대화형 SOP 여야 한다.
    pub fn new(
        sop: &Sop,
        model: Arc<dyn ChatModel>,
        config: HarnessConfig,
        skills: SkillRegistry,
        data_root: &Path,
    ) -> Result<Arc<Self>> {
        Self::with_run(Run::new(&sop.id, data_root)?, sop, model, config, skills, data_root)
    }

    /// 이미 만든 실행(예: 기존 저장소를 연결한 실행)으로 대화를 시작한다.
    pub fn with_run(
        run: Arc<Run>,
        sop: &Sop,
        model: Arc<dyn ChatModel>,
        config: HarnessConfig,
        skills: SkillRegistry,
        data_root: &Path,
    ) -> Result<Arc<Self>> {
        let id_of = |kind: RoleKind| {
            sop.roles
                .iter()
                .find(|r| r.kind == kind)
                .map(|r| r.id.clone())
                .ok_or_else(|| anyhow!("대화형 SOP 에 {kind:?} 역할이 없습니다"))
        };
        Ok(Arc::new(Self {
            repo_memory: run.repo().map(|link| MemoryStore::for_repo(data_root, &link.source)),
            max_iterations: config.chat.max_iterations,
            run,
            model,
            config,
            skills,
            memory: MemoryStore::new(data_root),
            loaded_skills: Mutex::new(Vec::new()),
            human: id_of(RoleKind::Human)?,
            agent: id_of(RoleKind::Agent)?,
            harness: id_of(RoleKind::Harness)?,
            transcript: Mutex::new(Vec::new()),
            busy: AtomicBool::new(false),
            cancel: AtomicBool::new(false), cancel_signal: tokio::sync::Notify::new(),
            turns: AtomicU32::new(0),
            sop_mode: false,
            brief: Mutex::new(None),
            done_log: Mutex::new(Vec::new()),
            attached: Mutex::new(Vec::new()),
            reference: Mutex::new(None),
            requested_media: Mutex::new(Vec::new()),
            read_only: false,
            review: false,
            findings: Mutex::new(Vec::new()),
            instructions: Mutex::new(Vec::new()),
        }))
    }

    /// 디스크에서 다시 연 대화(`Run::open`)를 이어서 지시할 수 있는 세션으로 되살린다. 서버를 다시 시작한 뒤에 쓴다.
    /// 엔진·하네스·브리프는 실행 설정 스냅샷의 것을 넘긴다. 나머지는 이벤트 기록에서 되찾는다:
    /// 지시 수, 붙인 자료, 불러온 스킬, 그리고 사용자와 에이전트가 주고받은 말.
    /// 행동의 자세한 결과(읽은 파일 내용, 명령 출력)는 기록에 없으므로 되살리지 않고, 그 사실을 에이전트에게 알린다.
    /// 지시를 처리하던 중에 서버가 꺼졌다면 그 지시를 실패로 마무리해 다음 지시를 받을 수 있게 한다.
    pub fn restore(
        run: Arc<Run>,
        sop: &Sop,
        model: Arc<dyn ChatModel>,
        config: HarnessConfig,
        skills: SkillRegistry,
        data_root: &Path,
        brief: Option<&str>,
    ) -> Result<Arc<Self>> {
        let session = Self::with_run(run, sop, model, config, skills, data_root)?;
        session.set_brief(brief.unwrap_or_default());
        let run = &session.run;

        // 끝나지 못한 지시: 마지막 `chat.user` 의 단계에 `step.completed` 가 없다.
        let events = run.events();
        let last_ask = events.iter().rev().find_map(|e| match &e.body {
            EventBody::ChatUser { step_id, .. } => Some(step_id.clone()),
            _ => None,
        });
        if let Some(sid) = last_ask {
            let finished = events.iter().any(|e| matches!(&e.body, EventBody::StepCompleted { step_id, .. } if step_id == &sid));
            if !finished {
                let ts = run.last_ts();
                run.emit_at(
                    EventBody::TurnFailed {
                        step_id: sid.clone(),
                        role: session.agent.clone(),
                        reason: "서버가 다시 시작되어 이 지시는 끝나지 못했습니다. 작업 폴더의 파일이 불완전할 수 있습니다.".into(),
                    },
                    ts,
                );
                run.emit_at(EventBody::StepCompleted { step_id: sid, role: session.agent.clone() }, ts);
            }
        }

        let mut turns = 0u32;
        let continued = events.iter().any(|e| matches!(e.body, EventBody::ChatContinued { .. }));
        for event in run.events() {
            match event.body {
                EventBody::RunStarted { attachments, .. } => session.attached.lock().unwrap().extend(attachments),
                EventBody::ChatContinued { .. } => session.remember(
                    "HARNESS: The messages above are from a team of agents that built this workspace step by step. That run is finished. From here on the user talks to you directly and asks for follow-up changes. The files are in the workspace: read what you need before you change it, and keep the existing structure and tests.".into(),
                ),
                EventBody::CheckpointRestored { step_id, .. } => session.remember(restored_note(&step_id)),
                EventBody::ChatUser { text, attachments, .. } => {
                    turns += 1;
                    if attachments.is_empty() {
                        session.remember(format!("USER: {text}"));
                    } else {
                        let names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();
                        session.remember(format!("USER: {text}\n(attached with this message: {})", names.join(", ")));
                        session.attached.lock().unwrap().extend(attachments);
                    }
                }
                EventBody::AgentMessage { text, .. } => session.remember(format!("ASSISTANT (said to the user): {}", clip(&text, 2_000))),
                EventBody::TurnFailed { reason, .. } => {
                    session.remember(format!("HARNESS: That turn ended with an error: {}", clip(&reason, 500)))
                }
                EventBody::SkillLoaded { skill, .. } => {
                    let mut loaded = session.loaded_skills.lock().unwrap();
                    if session.skills.get(&skill).is_some() && !loaded.contains(&skill) {
                        loaded.push(skill);
                    }
                }
                _ => {}
            }
        }
        session.turns.store(turns, Ordering::SeqCst);
        if turns == 0 && continued {
            return Ok(session);
        }
        if turns > 0 {
            session.remember(
                "HARNESS: This conversation was restored from its log after the server restarted. Only what the user and you said is kept above; the detailed results of earlier actions (file contents, command output) are gone. The workspace files are as you left them: read a file again before you rely on or change it.".into(),
            );
        }
        Ok(session)
    }

    /// 이 대화의 프로젝트 브리프를 정한다. 대화 기록이 길어져도 프롬프트에서 빠지지 않는다.
    pub fn set_brief(&self, text: &str) {
        let text = text.trim();
        *self.brief.lock().unwrap() = (!text.is_empty()).then(|| text.to_string());
    }

    /// 작업 폴더를 체크포인트로 되돌린 사실을 에이전트에게 알린다. 다음 지시부터 프롬프트에 실린다.
    pub fn note_restored(&self, step_id: &str) {
        self.remember(restored_note(step_id));
    }

    pub fn engine_name(&self) -> &str {
        self.model.name()
    }

    /// 새 지시를 받을 수 있으면 true 를 돌려주고 "작업 중"으로 표시한다.
    pub fn try_begin(&self) -> bool {
        if self.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            // 턴 시작 시점에 취소 깃발을 비운다. `run_turn_with` 안에서 비우면 그사이 들어온 `stop()` 이 지워진다.
            self.cancel.store(false, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// 진행 중인 턴을 멈춘다. 엔진의 답을 기다리는 중이면 그 호출을 끊고, 이미 받은 답의 행동은 실행하지 않는다.
    pub fn stop(&self) {
        if self.is_busy() {
            self.cancel.store(true, Ordering::SeqCst);
            self.cancel_signal.notify_waiters();
        }
    }

    fn remember(&self, entry: String) {
        let mut t = self.transcript.lock().unwrap();
        // 결과 한 덩어리가 기록 전체를 밀어내지 않게 한다. 잘렸다는 것을 알려 다시 나눠 읽게 한다.
        let entry = if entry.starts_with("RESULTS:") && entry.chars().count() > RESULT_BUDGET {
            format!("{}\n… (results truncated: ask for fewer files or commands in one reply)", clip(&entry, RESULT_BUDGET))
        } else {
            entry
        };
        t.push(entry);
        // 오래된 기록부터 버려 프롬프트 길이를 일정하게 유지한다.
        while t.len() > 2 && t.iter().map(|e| e.chars().count()).sum::<usize>() > TRANSCRIPT_BUDGET {
            // SOP의 PRD·역할·인수 조건은 결과가 길어져도 끝까지 유지한다.
            // 대화에서는 지금 처리 중인 지시(마지막 USER 항목)를 끝까지 유지한다.
            let keep = if self.sop_mode { 0 } else { t.iter().rposition(|e| e.starts_with("USER:")).unwrap_or(usize::MAX) };
            let oldest = if keep == 0 { 1 } else { 0 };
            t.remove(oldest);
        }
    }

    /// 참조 문서 폴더를 다시 훑는다. 사용자가 작업 도중 문서를 고치거나 옮긴 것이 다음 지시부터 반영된다.
    async fn refresh_reference(&self) {
        self.requested_media.lock().unwrap().clear();
        let Some(folder) = self.run.reference() else { return };
        let config = self.config.clone();
        let rescan = async {
            match tokio::task::spawn_blocking(move || reference::scan(&folder, &config)).await {
                Ok(Ok(index)) => Some(reference::prepare(index, &self.model.media_kinds()).await),
                // 폴더가 사라졌다. 프롬프트에 그 사실만 싣는다.
                _ => None,
            }
        };
        // SOP 중단 요청은 훑기와 변환이 끝나기를 기다리지 않는다. 단계는 곧바로 중단 확인에서 멈춘다.
        let prepared = if self.sop_mode {
            tokio::select! {
                prepared = rescan => prepared,
                _ = self.run.stopped() => return,
            }
        } else {
            rescan.await
        };
        *self.reference.lock().unwrap() = prepared;
    }

    /// 이 실행의 저장소 지침을 읽어 둔다. 실행에서 처음 읽은 것이면 `instructions.loaded` 를 남긴다(내용은 싣지 않는다).
    fn load_instructions(&self, sid: &str) {
        let (found, fresh) = self.run.instructions(&self.config);
        if fresh && !found.is_empty() {
            self.run.emit(EventBody::InstructionsLoaded {
                step_id: sid.to_string(),
                role: self.harness.clone(),
                files: found.iter().map(|i| i.file.clone()).collect(),
            });
        }
        *self.instructions.lock().unwrap() = found;
    }

    /// 프롬프트의 저장소 지침 절
    fn instructions_section(&self) -> String {
        let found = self.instructions.lock().unwrap();
        if found.is_empty() {
            return String::new();
        }
        let mut lines = vec![
            "\n## Repository instructions".to_string(),
            "The repository you work in has these instruction files. The harness read them when this run started; changes you make to them during the run do not change the rules in force. Follow them.".to_string(),
        ];
        for item in found.iter() {
            lines.push(format!(
                "### {}\n{}{}",
                item.file.path,
                item.text.trim_end(),
                if item.file.truncated { "\n(the rest of this file was cut off because it is very long)" } else { "" }
            ));
        }
        lines.join("\n") + "\n"
    }

    /// 프롬프트의 참조 문서 절: 항상 참조의 내용과 필요 시 참조의 목록.
    fn reference_section(&self, media: &[MediaInput]) -> String {
        if self.run.reference().is_none() {
            return String::new();
        }
        let guard = self.reference.lock().unwrap();
        let Some(prepared) = guard.as_ref() else {
            return "\n## Reference documents\nThe user's reference folder is no longer available. Tell the user if you need a document from it.\n".to_string();
        };
        let sent: Vec<&str> = media.iter().map(|m| m.name.as_str()).collect();
        let mut lines = vec![
            "\n## Reference documents: always".to_string(),
            "The user keeps these in the project's reference folder so that you always follow them. Say so when a request conflicts with them.".to_string(),
        ];
        if prepared.always_text.is_empty() && prepared.always_media.is_empty() {
            lines.push("(none)".into());
        }
        for (path, text) in &prepared.always_text {
            lines.push(format!("### {path}\n{}{}", text.0.trim_end(), if text.1 { "\n(this document was cut off because it is very long)" } else { "" }));
        }
        for entry in &prepared.always_media {
            let what = if entry.kind == DocKind::Pdf { "PDF document" } else { "image" };
            lines.push(if sent.contains(&format!("reference:{}", entry.path).as_str()) {
                format!("- {} ({what}): sent with this message. Look at it directly.", entry.path)
            } else {
                format!("- {} ({what}): could not be sent with this message.", entry.path)
            });
        }
        for demoted in &prepared.demoted {
            let why = match demoted.reason {
                reference::DemoteReason::Chars => "the always folder is over its size limit",
                reference::DemoteReason::Media => "too many PDFs and images to send every time",
                reference::DemoteReason::Engine => "this engine cannot open PDFs or images",
            };
            lines.push(format!("- NOTE: {} belongs to the always folder but is listed on demand below ({why}).", demoted.path));
        }
        lines.push("\n## Reference documents: on demand".to_string());
        lines.push(
            "These are NOT in the workspace: never use \"read\" on them. Read one with {\"type\":\"reference\",\"path\":\"...\"}. Before you work on something a document here covers, read it first. They are read-only."
                .to_string(),
        );
        if prepared.on_demand.is_empty() {
            lines.push("(none)".into());
        }
        for doc in &prepared.on_demand {
            let size = match (doc.entry.kind, doc.lines) {
                (DocKind::Pdf, _) => "PDF document".to_string(),
                (DocKind::Image, _) => "image".to_string(),
                (_, Some(n)) => format!("{n} lines{}", if doc.truncated { ", cut off" } else { "" }),
                _ => "text".to_string(),
            };
            let title = doc.title.as_deref().filter(|t| !t.is_empty()).map(|t| format!(" — {t}")).unwrap_or_default();
            let note = if doc.unreadable_by_engine { " — cannot be opened with this engine" } else { "" };
            lines.push(format!("- {} ({size}){title}{note}", doc.entry.path));
        }
        if !prepared.skipped.is_empty() {
            lines.push(format!(
                "({} more files in the folder are not listed: unsupported format, too large, unreadable, or over the list limit.)",
                prepared.skipped.len()
            ));
        }
        for path in self.requested_media.lock().unwrap().iter() {
            if sent.contains(&format!("reference:{path}").as_str()) {
                lines.push(format!("(you asked for {path}: it is sent with this message. Look at it directly.)"));
            }
        }
        lines.join("\n") + "\n"
    }

    /// `reference` 동작: 참조 문서를 읽는다. 글과 문서는 나눠 돌려주고, PDF·이미지는 다음 엔진 호출에 함께 넘긴다.
    async fn read_reference(&self, rel: &str, from: Option<usize>) -> Result<String, String> {
        // 잠금을 쥔 채 파일을 읽거나 기다리지 않도록 필요한 것만 꺼낸다.
        let (folder, entry, unreadable, always_media, always_bytes) = {
            let guard = self.reference.lock().unwrap();
            let prepared = guard.as_ref().ok_or("no reference folder is connected to this run")?;
            let entry = prepared
                .find(rel)
                .ok_or("no such reference document. Use a path exactly as listed under \"Reference documents\"")?
                .clone();
            let always: Vec<String> = prepared.always_media.iter().map(|e| e.path.clone()).collect();
            let bytes: u64 = prepared.always_media.iter().map(|e| e.bytes).sum();
            (prepared.folder.clone(), entry, prepared.unreadable(rel), always, bytes as usize)
        };
        let path = reference::resolve(&folder, rel).map_err(|e| format!("{e:#}"))?;
        match entry.kind {
            DocKind::Text | DocKind::Document => {
                let kind = entry.kind;
                let task = tokio::task::spawn_blocking(move || reference::convert::cached_text(&path, kind));
                let text = match tokio::time::timeout(std::time::Duration::from_secs(10), task).await {
                    Ok(Ok(Ok(text))) => text,
                    Ok(Ok(Err(e))) => return Err(format!("{e:#}")),
                    _ => return Err("the document took too long to open".into()),
                };
                Ok(format!("\n{}", reference::window(rel, &text.0, from)))
            }
            DocKind::Pdf | DocKind::Image => {
                if unreadable {
                    return Err("this engine cannot open PDFs or images. Tell the user if you need it".into());
                }
                if always_media.iter().any(|p| p == rel) {
                    return Ok(" already sent with every message. Look at it directly.".into());
                }
                if always_bytes + entry.bytes as usize > MEDIA_BYTES_PER_CALL {
                    return Err("this file is too large to send together with the always-sent documents. Tell the user".into());
                }
                // 대화에 붙인 자료의 자리를 하나는 남긴다. 자리가 없으면 가장 먼저 요청한 것을 뺀다.
                let room = MEDIA_PER_CALL.saturating_sub(always_media.len() + 1).max(1);
                let mut requested = self.requested_media.lock().unwrap();
                requested.retain(|p| p != rel);
                let mut dropped = Vec::new();
                while requested.len() >= room {
                    dropped.push(requested.remove(0));
                }
                requested.push(rel.to_string());
                let note = if dropped.is_empty() {
                    String::new()
                } else {
                    format!(" To make room, these are no longer sent: {}. Ask again if you need them.", dropped.join(", "))
                };
                Ok(format!(" sent with your next message. Look at it directly.{note}"))
            }
        }
    }

    fn build_prompt(&self, media: &[MediaInput]) -> String {
        let attached = self.attached_section(media);
        let reference_docs = self.reference_section(media);
        let cfg = &self.config;
        let files = self.run.files().unwrap_or_default();
        let repo = match self.run.repo() {
            Some(link) => format!(
                "\n## Existing repository\nThe workspace is a checkout of an existing git repository (base: {}{}). It is not an empty folder.\n- Read the relevant existing files before you change anything, and follow the conventions already in the code.\n- Keep changes focused on the request. Do not reformat or rewrite unrelated files.\n- A \"write\" replaces the whole file: read a file first and send back its full content with your change.\n- You cannot commit, switch branches or push. When you finish, the user reviews the diff and commits it to branch `{}`.\n",
                link.base_branch.as_deref().map(|b| format!("{b} @ ")).unwrap_or_default(),
                &link.base[..link.base.len().min(12)],
                link.branch,
            ),
            None => String::new(),
        };
        let brief = match self.brief.lock().unwrap().as_deref() {
            Some(text) => format!(
                "\n## Project brief (written by the user: requirements, design stack, architecture and coding conventions. Follow it in everything you do, and say so when a request conflicts with it.)\n{text}\n"
            ),
            None => String::new(),
        };
        let done = {
            let log = self.done_log.lock().unwrap();
            if log.is_empty() {
                String::new()
            } else {
                let skipped = log.len().saturating_sub(DONE_LOG_LIMIT);
                format!(
                    "\n## What you already did for this task (one line per action, oldest first)\nThe detailed results may have scrolled out of the conversation below, but these actions DID happen. Do not read the same file or run the same command again unless a file changed after it. When the work is done and the checks passed, finish with \"done\": true.\n{}{}\n",
                    if skipped > 0 { format!("… ({skipped} earlier actions)\n") } else { String::new() },
                    log[skipped..].join("\n"),
                )
            }
        };
        let post_edit: Vec<String> =
            cfg.hooks.post_edit.iter().map(|(lang, cmds)| format!("{lang}: {}", cmds.join(" && "))).collect();
        let catalog: Vec<String> =
            self.skills.meta().iter().map(|m| format!("- {}: {}", m.name, m.description)).collect();
        let loaded: Vec<String> = self
            .loaded_skills
            .lock()
            .unwrap()
            .iter()
            .filter_map(|name| self.skills.get(name))
            .map(|s| {
                if s.meta.files.is_empty() {
                    format!("### {}\n{}", s.meta.name, s.body)
                } else {
                    format!(
                        "### {}\n{}\nReference files of this skill (the canonical full text; read one with {{\"type\":\"skill\",\"name\":\"{}\",\"file\":\"...\"}} before you work on what it covers): {}",
                        s.meta.name,
                        s.body,
                        s.meta.name,
                        s.meta.files.join(", ")
                    )
                }
            })
            .collect();
        let mut memory: Vec<String> = self.memory.for_prompt().iter().map(|m| format!("- {m}")).collect();
        if let Some(store) = &self.repo_memory {
            // 이 저장소의 메모를 뒤에 둔다. 겹치면 저장소의 것이 우선이라고 알린다.
            let notes = store.for_prompt();
            if !notes.is_empty() {
                memory.push("Only for this repository (these win over the notes above when they conflict):".into());
                memory.extend(notes.iter().map(|m| format!("- {m}")));
            }
        }
        let instructions = self.instructions_section();
        let mode = if self.review {
            "\n## This step: review gate (READ-ONLY)\nYou cannot use write, edit or run here: the harness blocks them. Report each problem with\n{\"type\":\"finding\",\"priority\":\"P1\",\"path\":\"relative/path\",\"line\":12,\"message\":\"what is wrong and why\",\"rule\":\"the rule it breaks\"}\n(path, line and rule are optional). Priorities: P1 = breaks a MUST rule, the architecture, security, data integrity, transactions or will fail at runtime (blocks the run and sends the work back); P2 = maintainability, naming, responsibility, missing tests; P3-P5 = style, small improvements, follow-ups. Cite the rule from the repository instructions or a skill when there is one. Read the files before you judge them. When you have reported everything, finish with \"done\": true.\n"
        } else if self.read_only {
            "\n## This step: READ-ONLY\nYou cannot use write, edit or run here: the harness blocks them. Read, search and report with \"say\".\n"
        } else {
            ""
        };
        let coverage = cfg
            .exit_criteria
            .min_test_coverage
            .map(|v| format!("{v}% 이상"))
            .unwrap_or_else(|| "기준 없음".into());
        format!(
            r#"You are the coding agent inside NexusForge, working with a user through a chat window.
You have NO tools of your own. You act ONLY by replying with the JSON action protocol below.
A deterministic harness checks every action before it runs, inside an isolated workspace folder.

## Protocol
Reply with exactly ONE JSON object and nothing else (no prose, no code fences):
{{"actions":[...],"done":true|false}}

Action types:
- {{"type":"say","text":"..."}}  talk to the user, in the user's language. Keep it short and concrete.
- {{"type":"read","path":"relative/path"}}  read a workspace file. Long files come in parts: add "from": <line number> to continue.
- {{"type":"edit","path":"relative/path","find":"exact existing text","replace":"new text"}}  change one place in an
  existing file. "find" must match exactly once (include enough surrounding lines). Prefer this for existing files.
- {{"type":"list","path":"relative/folder"}}  list what is inside a folder ("" for the workspace root).
- {{"type":"search","query":"text","path":"relative/folder"}}  find lines that contain the text in workspace files.
  "path" is optional (a folder or one file; omit it to search everything). Results come back as path:line: text.
  Case-insensitive unless the query has an uppercase letter. Add "regex": true to use a regular expression.
  Use this to find where something is defined or used instead of reading files one by one.
- {{"type":"write","path":"relative/path","content":"full file content"}}  create or overwrite a file.
- {{"type":"run","command":"..."}}  run one shell command in the workspace.
- {{"type":"skill","name":"..."}}  load the full text of a skill from the catalog below.
- {{"type":"skill","name":"...","file":"rules.md","from":<line number>}}  read one reference file of a loaded skill
  (the files are listed under the skill in "Loaded skills"). Long files come in parts: add "from" to continue.
- {{"type":"remember","text":"...","scope":"{memory_scope}"}}  save one durable fact to long-term memory (kept for future
  conversations). {memory_hint}
- {{"type":"attachment","name":"file name","from":<line number>}}  read more of a long text file the user attached
  (only when "Files the user attached" below shows it was cut off).
- {{"type":"reference","path":"path as listed","from":<line number>}}  read a document from the user's reference
  folder (only when "Reference documents" below lists it). Long documents come in parts: add "from" to continue.

Rules:
- "done": false means you want the results of your actions and will continue. "done": true ends your turn
  (the request is finished, or you need the user's answer).
- Paths are relative to the workspace. You cannot touch anything outside it.
- If an action is BLOCKED, do not try to get around it. Choose a compliant way or tell the user.
- If checks FAIL you get diagnostics. Fix the cause and write the file again.
- Do not claim something works unless a result in this conversation shows it.
- Before working on something a catalog skill covers, load that skill first and follow it. Load only what you need.
- Use "remember" only for things that will matter in later conversations: a standing preference or decision the
  user stated, or a lasting project convention. One short sentence each. Never store secrets or one-off task details.

## Harness rules in force
- Allowed commands (prefixes): {allowed}
- Blocked commands: {blocked}
- Protected paths: {paths}
- Secrets must never be hardcoded; read them from environment variables.
- Checks that run automatically after each write: {post_edit}
- Completion check command: {pre_exit} (coverage: {coverage})
- Commands run in: {runtime}
{mode}{repo}{instructions}{brief}{reference_docs}
## Order of precedence when rules conflict
The harness rules above are enforced and always win. Otherwise follow the earlier source in this list:
1. The user's explicit instruction for this task (the current message, the run goal, or the reason given with a rejection).
2. The project brief and the documents in the "always" reference folder (written by the user for this project).
3. The repository instructions (AGENTS.md, CLAUDE.md).
4. The loaded skills and their reference files.
5. On-demand reference documents (source material: when one is ambiguous, read it the way the sources above do).
6. The style of the existing code.
When two sources of the same rank conflict, follow the stricter one unless one of them states an exception. Say so when you notice a conflict.

## Skill catalog (name: description)
{catalog}

## Loaded skills
{loaded}

## Long-term memory (from earlier conversations; follow these unless the user says otherwise)
{memory}

## Workspace files
{files}
{attached}{done}
## Conversation so far (oldest first)
{transcript}

Now reply with the next JSON object."#,
            memory_scope = if self.repo_memory.is_some() { "repo" } else { "global" },
            memory_hint = if self.repo_memory.is_some() {
                "\"repo\" keeps it for this repository only (default); use \"global\" only for preferences that hold in every project."
            } else {
                "It applies to every project, so save only what holds everywhere."
            },
            allowed = join_or(&cfg.sandbox.allowed_commands, "(no restriction)"),
            blocked = join_or(&cfg.guardrails.blocked_commands, "(none)"),
            paths = join_or(&cfg.guardrails.blocked_paths, "(none)"),
            post_edit = join_or(&post_edit, "(none)"),
            pre_exit = join_or(&cfg.hooks.pre_exit, "(none)"),
            runtime = match cfg.sandbox.runtime {
                crate::config::Runtime::Docker => format!(
                    "a Docker container ({}), network: {}. The workspace is mounted at /workspace. No package installs or downloads are possible when the network is none.{}",
                    cfg.sandbox.image,
                    cfg.sandbox.network,
                    if cfg.sandbox.packages.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "\n- Packages already in the image (work offline; use these exact versions, anything else cannot be downloaded):\n  {}",
                            cfg.sandbox.packages.join("\n  ")
                        )
                    }
                ),
                crate::config::Runtime::Host => "the host machine, inside the workspace folder".to_string(),
            },
            catalog = if catalog.is_empty() { "(none)".to_string() } else { catalog.join("\n") },
            loaded = if loaded.is_empty() { "(none loaded yet)".to_string() } else { loaded.join("\n\n") },
            memory = if memory.is_empty() { "(empty)".to_string() } else { memory.join("\n") },
            files = file_listing(&files),
            transcript = self.transcript.lock().unwrap().join("\n\n"),
        )
    }

    /// 이 대화의 엔진이 글과 함께 받을 수 있는 자료 종류(이미지, PDF). 글 파일은 엔진과 무관하게 받는다.
    pub fn media_kinds(&self) -> Vec<Kind> {
        self.model.media_kinds()
    }

    /// `try_begin` 으로 잡은 "작업 중" 표시를 턴을 시작하지 못했을 때 되돌린다.
    pub fn cancel_begin(&self) {
        self.busy.store(false, Ordering::SeqCst);
    }

    /// 이 대화의 첨부 보관 폴더
    pub fn attachment_store(&self) -> Store {
        Store::new(self.run.dir())
    }

    /// 엔진 호출에 함께 넘길 이미지·PDF 를 읽는다. 한도를 넘으면 최근에 붙인 것부터 넘긴다.
    fn media_inputs(&self) -> Vec<MediaInput> {
        let mut picked: Vec<MediaInput> = Vec::new();
        let mut total = 0usize;
        // 참조 문서가 먼저다: 항상 참조, 그다음 이번 지시에서 요청한 것.
        if let Some(prepared) = self.reference.lock().unwrap().as_ref() {
            let requested = self.requested_media.lock().unwrap().clone();
            for path in prepared.always_media.iter().map(|e| e.path.clone()).chain(requested) {
                if picked.len() >= MEDIA_PER_CALL {
                    break;
                }
                let Ok(data) = reference::resolve(&prepared.folder, &path).and_then(|p| Ok(std::fs::read(p)?)) else { continue };
                let Some((kind, media_type)) = crate::attachments::classify(&data).filter(|(kind, _)| *kind != Kind::Text) else { continue };
                if total + data.len() > MEDIA_BYTES_PER_CALL {
                    continue;
                }
                total += data.len();
                picked.push(MediaInput { name: format!("reference:{path}"), kind, media_type: media_type.into(), data });
            }
        }
        let store = self.attachment_store();
        let mut recent: Vec<MediaInput> = Vec::new();
        for item in self.attached.lock().unwrap().iter().rev().filter(|a| a.kind != Kind::Text) {
            if picked.len() + recent.len() >= MEDIA_PER_CALL || total + item.bytes > MEDIA_BYTES_PER_CALL {
                break;
            }
            if let Ok(data) = store.read(&item.name) {
                total += data.len();
                recent.push(MediaInput { name: item.name.clone(), kind: item.kind, media_type: item.media_type.clone(), data });
            }
        }
        // 붙인 순서로 되돌린다.
        recent.reverse();
        picked.extend(recent);
        picked
    }

    /// 프롬프트의 첨부 절: 함께 넘긴 이미지·PDF 목록과 글 파일의 내용.
    fn attached_section(&self, media: &[MediaInput]) -> String {
        let attached = self.attached.lock().unwrap();
        if attached.is_empty() {
            return String::new();
        }
        let store = self.attachment_store();
        let mut lines = vec![
            "\n## Files the user attached in this conversation".to_string(),
            "The user gave you these as reference material. They are NOT in the workspace: do not use \"read\" on them.".to_string(),
        ];
        let sent: Vec<&str> = media.iter().map(|m| m.name.as_str()).collect();
        for item in attached.iter().filter(|a| a.kind != Kind::Text) {
            let what = if item.kind == Kind::Pdf { "PDF document" } else { "image" };
            lines.push(if sent.contains(&item.name.as_str()) {
                format!("- {} ({what}): sent with this message. Look at it directly.", item.name)
            } else {
                format!("- {} ({what}): attached earlier and no longer sent. Ask the user to attach it again if you need it.", item.name)
            });
        }
        // 글 파일은 최근 것부터 한도 안에서 싣는다.
        let mut budget = ATTACHED_TEXT_TOTAL;
        let mut texts: Vec<String> = Vec::new();
        for item in attached.iter().rev().filter(|a| a.kind == Kind::Text) {
            let Ok(text) = store.read_text(&item.name) else { continue };
            let total_lines = text.lines().count();
            let limit = ATTACHED_TEXT_EACH.min(budget);
            let mut shown = String::new();
            let mut shown_lines = 0usize;
            for line in text.lines() {
                if shown.chars().count() + line.chars().count() + 1 > limit {
                    break;
                }
                shown.push_str(line);
                shown.push('\n');
                shown_lines += 1;
            }
            budget = budget.saturating_sub(shown.chars().count());
            let note = if shown_lines >= total_lines {
                String::new()
            } else {
                format!(
                    "(lines 1-{shown_lines} of {total_lines}. To read more: {{\"type\":\"attachment\",\"name\":\"{}\",\"from\":{}}})\n",
                    item.name,
                    shown_lines + 1
                )
            };
            texts.push(format!("### {} (text file)\n{shown}{note}", item.name));
        }
        texts.reverse();
        lines.extend(texts);
        lines.join("\n") + "\n"
    }

    /// 사용자의 지시 하나를 끝까지 처리한다. 호출 전에 `try_begin` 이 true 였어야 한다.
    pub async fn run_turn(self: Arc<Self>, text: String) {
        self.run_turn_with(text, Vec::new()).await
    }

    /// 자료를 붙인 지시를 처리한다. `attachments` 는 `attachment_store` 에 이미 보관한 것이어야 한다.
    pub async fn run_turn_with(self: Arc<Self>, text: String, attachments: Vec<Attachment>) {
        self.run_turn_by(text, attachments, None).await
    }

    /// 지시한 사람을 적어 처리한다. `by` 는 원격으로 지시한 계정이고, 로컬에서 지시하면 None.
    pub async fn run_turn_by(self: Arc<Self>, text: String, attachments: Vec<Attachment>, by: Option<Actor>) {
        let run = &self.run;
        let sid = format!("t{}", self.turns.fetch_add(1, Ordering::SeqCst) + 1);
        let (human, agent, harness) = (self.human.clone(), self.agent.clone(), self.harness.clone());
        // 새 지시는 새 작업이다. 앞선 지시에서 한 행동 목록은 비운다.
        self.done_log.lock().unwrap().clear();
        self.refresh_reference().await;

        run.emit(EventBody::StepStarted { step_id: sid.clone(), role: agent.clone(), title: clip(&text, 60) });
        run.emit(EventBody::ChatUser {
            step_id: sid.clone(),
            role: human.clone(),
            text: text.clone(),
            attachments: attachments.clone(),
            by,
        });
        run.emit(EventBody::Handoff {
            step_id: sid.clone(),
            from: human.clone(),
            to: agent.clone(),
            artifact: "지시".into(),
            kind: HandoffKind::Artifact,
        });
        if attachments.is_empty() {
            self.remember(format!("USER: {text}"));
        } else {
            // 대화 기록에는 무엇을 붙였는지만 남긴다. 내용은 프롬프트의 첨부 절에 따로 실린다.
            let names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();
            self.remember(format!("USER: {text}\n(attached with this message: {})", names.join(", ")));
            self.attached.lock().unwrap().extend(attachments);
        }

        if let Err(reason) = self.work(&sid).await {
            run.emit(EventBody::TurnFailed { step_id: sid.clone(), role: agent.clone(), reason });
        }

        let _ = run.save_checkpoint(&sid, &harness, false);
        run.emit(EventBody::Handoff {
            step_id: sid.clone(),
            from: agent.clone(),
            to: human,
            artifact: "응답".into(),
            kind: HandoffKind::Artifact,
        });
        run.emit(EventBody::StepCompleted { step_id: sid, role: agent });
        self.busy.store(false, Ordering::SeqCst);
    }

    async fn work(&self, sid: &str) -> Result<(), String> {
        let run = &self.run;
        let workspace = run.workspace();
        let cfg = &self.config;
        let agent = self.agent.clone();
        let harness = self.harness.clone();
        let max_retries = cfg.exit_criteria.max_self_heal_retries.max(1);
        let mut failures = 0u32;
        // 앞선 반복에서 post_edit 검사가 실패한 파일 목록. 다른 파일을 쓰더라도 이 파일들이 통과할 때까지 함께 다시 검사한다.
        let mut failing_files: Vec<String> = Vec::new();
        // SOP 모드에서 형식이 틀린 답을 몇 번 연달아 받았는지. 한도 안에서는 사유를 알려 다시 답하게 한다.
        let mut malformed = 0u32;
        self.load_instructions(sid);
        // 읽기 전용 단계에서 쓰기·부분 수정·명령을 막는다. 가드레일 차단과 같게 기록하고 결과로 돌려준다.
        let deny = |what: &str, target: String, results: &mut Vec<String>| {
            let v = guardrails::read_only_violation();
            results.push(format!("{what} -> BLOCKED ({}): {}", v.rule, v.detail));
            run.emit(EventBody::GuardrailBlocked { step_id: sid.to_string(), role: agent.clone(), rule: v.rule, target, detail: v.detail });
        };

        for iteration in 1..=self.max_iterations {
            // 중단 알림은 깃발을 확인하기 전에 걸어 둔다. 확인과 대기 사이에 온 요청을 놓치지 않는다.
            let cancelled = self.cancel_signal.notified();
            tokio::pin!(cancelled);
            cancelled.as_mut().enable();
            let stopped = || self.cancel.load(Ordering::SeqCst) || (self.sop_mode && run.stop_requested());
            if stopped() {
                return Err(STOPPED_BY_USER.into());
            }
            // 붙인 이미지·PDF 는 엔진 호출마다 다시 넘긴다(CLI 호출은 앞선 호출을 기억하지 않는다).
            let media = self.media_inputs();
            let prompt = self.build_prompt(&media);
            let started = Instant::now();
            let prompt_chars = prompt.chars().count();
            run.emit(EventBody::EngineStarted {
                step_id: sid.to_string(),
                role: agent.clone(),
                engine: self.model.name().to_string(),
                iteration,
                max_iterations: self.max_iterations,
                prompt_chars,
            });
            let bytes = AtomicU64::new(0);
            let last_sent = Mutex::new(Instant::now());
            // 받는 중인 답에서 지금 적고 있는 행동을 읽는다. 화면의 진행 표시에만 쓰고, 실행은 답이 다 온 뒤에 한다.
            let draft = Mutex::new(crate::drafting::Draft::default());
            let on_bytes = |n: u64, stdout: &[u8]| {
                let total = bytes.fetch_add(n, Ordering::Relaxed) + n;
                let mut draft = draft.lock().unwrap_or_else(|e| e.into_inner());
                draft.push(stdout);
                let mut last = last_sent.lock().unwrap();
                if last.elapsed() >= PROGRESS_EVERY {
                    *last = Instant::now();
                    run.send_progress(Progress { step_id: sid.to_string(), iteration, bytes: total, drafting: draft.current() });
                }
            };
            // SOP 중단 요청은 엔진 응답을 기다리지 않는다. future 를 버리면 CLI 프로세스도 종료된다(kill_on_drop).
            let answer = if self.sop_mode {
                tokio::select! {
                    answer = self.model.complete_reported(&prompt, &media, &on_bytes) => answer,
                    _ = run.stopped() => return Err(STOPPED_BY_USER.into()),
                }
            } else {
                // 대화의 중단 요청도 엔진 응답을 기다리지 않는다.
                tokio::select! {
                    answer = self.model.complete_reported(&prompt, &media, &on_bytes) => answer,
                    _ = &mut cancelled => return Err(STOPPED_BY_USER.into()),
                }
            };
            run.emit(EventBody::EngineCall {
                step_id: sid.to_string(),
                role: agent.clone(),
                engine: self.model.name().to_string(),
                duration_ms: started.elapsed().as_millis() as u64,
                ok: answer.is_ok(),
                iteration,
                prompt_chars,
                bytes: bytes.load(Ordering::Relaxed),
                error: answer.as_ref().err().map(error_kind),
                model: answer.as_ref().ok().and_then(|(_, model)| model.clone()),
            });
            let answer = answer.map(|(answer, _)| answer).map_err(|e| format!("{e:#}"))?;
            // 답이 온 사이에 중단을 요청했으면 그 답의 행동(파일 쓰기, 명령)은 실행하지 않는다.
            if stopped() {
                return Err(STOPPED_BY_USER.into());
            }
            let reply = if self.sop_mode {
                // 행동도 없고 끝났다고도 하지 않는 답은 진행이 없다. 형식 오류로 쳐서 한도 안에서만 다시 받는다.
                let parsed = find_reply(&answer).and_then(|reply| {
                    if reply.actions.is_empty() && !reply.done {
                        Err("행동이 없고 \"done\" 도 true 가 아닙니다".to_string())
                    } else {
                        Ok(reply)
                    }
                });
                match parsed {
                    Ok(reply) => {
                        malformed = 0;
                        reply
                    }
                    // 형식 오류는 완료로 치지 않는다. 한도까지는 사유를 알려 다시 답하게 하고, 넘으면 단계를 실패시킨다.
                    Err(why) => {
                        malformed += 1;
                        if malformed > MAX_MALFORMED_REPLIES {
                            return Err(format!(
                                "SOP 엔진이 유효한 행동 JSON을 반환하지 않았습니다({why}). 답 앞부분: {}",
                                clip(answer.trim(), 300)
                            ));
                        }
                        self.remember(format!("ASSISTANT: {}", clip(&answer, 2_000)));
                        self.remember(format!(
                            "HARNESS: Your last reply was rejected because it is not a valid action object ({why}). \
Nothing was executed. Reply again with exactly one JSON object using only the documented action types. \
If the reply would be long, write fewer files now and set \"done\": false."
                        ));
                        continue;
                    }
                }
            } else { parse_reply(&answer) };
            self.remember(format!("ASSISTANT: {}", clip(&answer, 6_000)));

            let mut results: Vec<String> = Vec::new();
            let mut written: Vec<String> = Vec::new();
            let mut action_failed = false;
            for action in reply.actions {
                match action {
                    Action::Say { text } => {
                        run.emit(EventBody::AgentMessage { step_id: sid.to_string(), role: agent.clone(), text });
                    }
                    Action::Read { path, from } => {
                        let target = match guardrails::resolve(cfg, &workspace, &path) {
                            Ok(p) => p,
                            Err(v) => {
                                results.push(format!("read {path} -> BLOCKED ({}): {}", v.rule, v.detail));
                                action_failed = true;
                                run.emit(EventBody::GuardrailBlocked {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    rule: v.rule,
                                    target: path,
                                    detail: v.detail,
                                });
                                continue;
                            }
                        };
                        match std::fs::read_to_string(&target) {
                            Ok(content) => {
                                run.emit(EventBody::ToolRead {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    path: path.clone(),
                                    bytes: content.len(),
                                });
                                results.push(format!("read {path} ->\n{}", read_window(&content, from)));
                            }
                            Err(e) => { action_failed = true; results.push(format!("read {path} -> ERROR: {e}")); },
                        }
                    }
                    Action::List { path } => {
                        let dir = path.trim().trim_end_matches('/').trim_start_matches("./");
                        let dir = if dir == "." { "" } else { dir };
                        if let Some(v) = (!dir.is_empty()).then(|| guardrails::check_path(cfg, dir)).flatten() {
                            results.push(format!("list {path} -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: path,
                                detail: v.detail,
                            });
                            continue;
                        }
                        let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
                        let mut entries = collapse(&run.files().unwrap_or_default(), &prefix, 1);
                        if entries.is_empty() {
                            action_failed = true;
                            results.push(format!("list {path} -> ERROR: no such folder, or it has no files"));
                            continue;
                        }
                        let hidden = entries.len().saturating_sub(LISTING_LIMIT);
                        entries.truncate(LISTING_LIMIT);
                        if hidden > 0 {
                            entries.push(format!("… ({hidden} more entries)"));
                        }
                        let listing = entries.join("\n");
                        run.emit(EventBody::ToolRead {
                            step_id: sid.to_string(),
                            role: agent.clone(),
                            path: if prefix.is_empty() { "./".to_string() } else { prefix },
                            bytes: listing.len(),
                        });
                        results.push(format!("list {} ->\n{listing}", if dir.is_empty() { "(root)" } else { dir }));
                    }
                    Action::Search { query, path, regex } => {
                        let scope = path.trim().trim_end_matches('/').trim_start_matches("./");
                        let scope = if scope == "." { "" } else { scope };
                        let label = if scope.is_empty() { format!("search {query:?}") } else { format!("search {query:?} in {scope}") };
                        if let Some(v) = (!scope.is_empty()).then(|| guardrails::check_path(cfg, scope)).flatten() {
                            results.push(format!("{label} -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: path,
                                detail: v.detail,
                            });
                            continue;
                        }
                        let pattern = match crate::search::pattern(&query, regex) {
                            Ok(pattern) => pattern,
                            Err(e) => {
                                action_failed = true;
                                results.push(format!("{label} -> ERROR: {e}"));
                                continue;
                            }
                        };
                        let files = run.files().unwrap_or_default();
                        let folder = format!("{scope}/");
                        if !scope.is_empty() && !files.iter().any(|f| f == scope || f.starts_with(&folder)) {
                            action_failed = true;
                            results.push(format!("{label} -> ERROR: no such file or folder in the workspace"));
                            continue;
                        }
                        // 파일을 많이 읽을 수 있어 블로킹 스레드에서 찾는다.
                        let outcome = {
                            let (workspace, config, scope) = (workspace.clone(), cfg.clone(), scope.to_string());
                            tokio::task::spawn_blocking(move || crate::search::search(&workspace, &files, &config, &pattern, &scope)).await
                        };
                        match outcome {
                            Ok(outcome) => {
                                run.emit(EventBody::ToolSearch {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    query: query.clone(),
                                    path: scope.to_string(),
                                    regex,
                                    matches: outcome.total,
                                    files: outcome.files,
                                });
                                results.push(format!("{label} ->\n{}", outcome.render()));
                            }
                            Err(e) => {
                                action_failed = true;
                                results.push(format!("{label} -> ERROR: {e}"));
                            }
                        }
                    }
                    Action::Edit { path, .. } if self.read_only => {
                        action_failed = true;
                        deny(&format!("edit {path}"), path, &mut results);
                    }
                    Action::Write { path, .. } if self.read_only => {
                        action_failed = true;
                        deny(&format!("write {path}"), path, &mut results);
                    }
                    Action::Run { command } if self.read_only => {
                        action_failed = true;
                        deny(&format!("run `{command}`"), command, &mut results);
                    }
                    Action::Finding(finding) => {
                        if !self.review {
                            action_failed = true;
                            results.push("finding -> ERROR: findings are only accepted in a review gate step".into());
                            continue;
                        }
                        let mut found = self.findings.lock().unwrap();
                        if found.len() >= crate::engine::MAX_FINDINGS {
                            results.push(format!("finding -> REJECTED: at most {} findings per review", crate::engine::MAX_FINDINGS));
                            continue;
                        }
                        let finding = tidy_finding(finding);
                        if finding.message.is_empty() {
                            action_failed = true;
                            results.push("finding -> ERROR: \"message\" is empty".into());
                            continue;
                        }
                        results.push(format!("finding {:?} -> recorded", finding.priority));
                        found.push(finding);
                    }
                    Action::Edit { path, find, replace } => {
                        if let Some(v) = guardrails::resolve(cfg, &workspace, &path).err() {
                            results.push(format!("edit {path} -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: path,
                                detail: v.detail,
                            });
                            continue;
                        }
                        let target = workspace.join(&path);
                        let current = match std::fs::read_to_string(&target) {
                            Ok(text) => text,
                            Err(e) => {
                                action_failed = true;
                                results.push(format!("edit {path} -> ERROR: {e}"));
                                continue;
                            }
                        };
                        // 읽기 결과는 줄 끝을 LF 로 보여 주므로, CRLF 파일이면 찾을 문자열도 CRLF 로 맞춘다.
                        let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
                        let (find, replace) = if !current.contains(find.as_str()) && current.contains("\r\n") {
                            (crlf(&find), crlf(&replace))
                        } else {
                            (find, replace)
                        };
                        let matches = if find.is_empty() { 0 } else { current.matches(find.as_str()).count() };
                        if matches != 1 {
                            action_failed = true;
                            results.push(format!(
                                "edit {path} -> ERROR: \"find\" matched {matches} places; it must match exactly once. Read the file and copy the exact text, with enough surrounding lines to be unique."
                            ));
                            continue;
                        }
                        let content = current.replacen(find.as_str(), &replace, 1);
                        // 바뀐 뒤의 전체 내용으로 쓰기 검사(시크릿 스캔 포함)를 한다.
                        if let Some(v) = guardrails::check_write(cfg, &path, &content) {
                            results.push(format!("edit {path} -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: path,
                                detail: v.detail,
                            });
                            continue;
                        }
                        match std::fs::write(&target, &content) {
                            Ok(()) => {
                                run.emit(EventBody::ToolWrite {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    path: path.clone(),
                                    bytes: content.len(),
                                });
                                results.push(format!("edit {path} -> ok"));
                                if !written.contains(&path) {
                                    written.push(path);
                                }
                            }
                            Err(e) => { action_failed = true; results.push(format!("edit {path} -> ERROR: {e}")); },
                        }
                    }
                    Action::Write { path, content } => {
                        // 가드레일이 먼저다. 경로와 내용을 확인하기 전에는 그 경로의 파일을 열지 않는다.
                        let blocked = guardrails::check_write(cfg, &path, &content)
                            .or_else(|| guardrails::resolve(cfg, &workspace, &path).err());
                        if let Some(v) = blocked {
                            results.push(format!("write {path} -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: path,
                                detail: v.detail,
                            });
                            continue;
                        }
                        let target = workspace.join(&path);
                        // 기존 저장소의 큰 파일은 일부만 읽은 채 통째로 덮어쓰면 잘린다. 부분 수정만 허용한다.
                        // 크기부터 본다: 글자 수는 바이트 수를 넘지 않으므로 작은 파일은 읽지 않아도 된다.
                        let oversized = run.repo().is_some()
                            && std::fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() > READ_LIMIT as u64)
                            && std::fs::read_to_string(&target).is_ok_and(|old| old.chars().count() > READ_LIMIT);
                        if oversized {
                            action_failed = true;
                            results.push(format!(
                                "write {path} -> ERROR: this existing file is too long to rewrite whole. Use \"edit\" to change the parts you need."
                            ));
                            continue;
                        }
                        let saved = target
                            .parent()
                            .map(std::fs::create_dir_all)
                            .unwrap_or(Ok(()))
                            .and_then(|_| std::fs::write(&target, &content));
                        match saved {
                            Ok(()) => {
                                run.emit(EventBody::ToolWrite {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    path: path.clone(),
                                    bytes: content.len(),
                                });
                                results.push(format!("write {path} -> ok"));
                                if !written.contains(&path) {
                                    written.push(path);
                                }
                            }
                            Err(e) => { action_failed = true; results.push(format!("write {path} -> ERROR: {e}")); },
                        }
                    }
                    Action::Skill { name, file: Some(file), from } => {
                        match self.skills.get(&name).map(|s| (s, s.reference(&file))) {
                            Some((_, Some(doc))) => {
                                results.push(format!("skill {name} file {} ->\n{}", doc.name, read_window(&doc.text, from)));
                                run.emit(EventBody::SkillRead {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    skill: name.clone(),
                                    file: doc.name.clone(),
                                });
                            }
                            Some((skill, None)) => {
                                action_failed = true;
                                results.push(format!(
                                    "skill {name} file {file} -> ERROR: no such reference file. This skill has: {}",
                                    join_or(&skill.meta.files, "(none)")
                                ));
                            }
                            None => {
                                action_failed = true;
                                results.push(format!("skill {name} -> ERROR: no such skill in the catalog"));
                            }
                        }
                    }
                    Action::Skill { name, .. } => match self.skills.get(&name) {
                        Some(skill) => {
                            let mut loaded = self.loaded_skills.lock().unwrap();
                            if loaded.contains(&name) {
                                results.push(format!("skill {name} -> already loaded"));
                            } else {
                                loaded.push(name.clone());
                                results.push(format!("skill {name} -> loaded (see \"Loaded skills\")"));
                                run.emit(EventBody::SkillLoaded {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    skill: name,
                                    tokens: skill.meta.tokens,
                                });
                            }
                        }
                        None => results.push(format!("skill {name} -> ERROR: no such skill in the catalog")),
                    },
                    Action::Attachment { name, from } => {
                        let found = self.attached.lock().unwrap().iter().find(|a| a.name == name).cloned();
                        match found {
                            Some(item) if item.kind == Kind::Text => match self.attachment_store().read_text(&item.name) {
                                Ok(text) => results.push(format!("attachment {name} ->\n{}", read_window(&text, from))),
                                Err(e) => {
                                    action_failed = true;
                                    results.push(format!("attachment {name} -> ERROR: {e}"));
                                }
                            },
                            Some(_) => results.push(format!(
                                "attachment {name} -> this is an image or PDF. It is sent with the message: look at it directly."
                            )),
                            None => {
                                action_failed = true;
                                results.push(format!("attachment {name} -> ERROR: the user attached no file with this name"));
                            }
                        }
                    }
                    Action::Reference { path, from } => {
                        let rel = path.trim().replace('\\', "/");
                        match self.read_reference(&rel, from).await {
                            Ok(out) => {
                                results.push(format!("reference {rel} ->{out}"));
                                run.emit(EventBody::ReferenceRead { step_id: sid.to_string(), role: agent.clone(), path: rel });
                            }
                            Err(e) => {
                                action_failed = true;
                                results.push(format!("reference {rel} -> ERROR: {e}"));
                            }
                        }
                    }
                    Action::Remember { text, scope } => {
                        // 저장소를 연결하지 않았으면 전역뿐이다.
                        let (store, scope) = match (&self.repo_memory, scope) {
                            (Some(store), None | Some(Scope::Repo)) => (store, Scope::Repo),
                            _ => (&self.memory, Scope::Global),
                        };
                        match store.add(&text, &run.id) {
                            Ok(entry) => {
                                results.push("remember -> saved".to_string());
                                run.emit(EventBody::MemorySaved { step_id: sid.to_string(), role: agent.clone(), text: entry.text, scope });
                            }
                            Err(e) => results.push(format!("remember -> REJECTED: {e}")),
                        }
                    }
                    Action::Run { command } => {
                        if let Some(v) = guardrails::check_command(cfg, &command) {
                            results.push(format!("run `{command}` -> BLOCKED ({}): {}", v.rule, v.detail));
                            action_failed = true;
                            run.emit(EventBody::GuardrailBlocked {
                                step_id: sid.to_string(),
                                role: agent.clone(),
                                rule: v.rule,
                                target: command,
                                detail: v.detail,
                            });
                            continue;
                        }
                        let out = crate::sandbox::exec(cfg, &command, &workspace).await;
                        action_failed |= out.exit_code != Some(0);
                        let output = clip(out.output.trim_end(), 2_000);
                        results.push(format!("run `{command}` -> exit {:?}\n{output}", out.exit_code));
                        run.emit(EventBody::ToolCommand {
                            step_id: sid.to_string(),
                            role: agent.clone(),
                            command,
                            exit_code: out.exit_code,
                            output,
                        });
                    }
                }
            }

            let mut must_continue = action_failed;
            if !written.is_empty() {
                // 이전에 검사가 실패했던 파일도 함께 다시 검사한다. 다른 정상 파일이나 비검사 파일(`README.md`)을
                // 하나 쓰는 것만으로 실패 상태가 초기화되지 않게 한다.
                let mut to_check: Vec<String> = failing_files
                    .iter()
                    .filter(|f| guardrails::resolve(cfg, &workspace, f).is_ok_and(|p| p.is_file()))
                    .cloned()
                    .collect();
                for f in &written {
                    if !to_check.contains(f) {
                        to_check.push(f.clone());
                    }
                }
                let has_checks = to_check.iter().any(|f| !hooks::post_edit_for(cfg, f).is_empty());
                if failures > 0 && !has_checks {
                    results.push("checks -> (no check configured for these file types)".into());
                } else {
                    run.emit(EventBody::Handoff {
                        step_id: sid.to_string(),
                        from: agent.clone(),
                        to: harness.clone(),
                        artifact: format!("변경 파일 {}개", to_check.len()),
                        kind: HandoffKind::Verify,
                    });
                    let mut hook = hooks::run_post_edit(cfg, sid, &workspace, &to_check).await;
                    hook.result.checkpoint_hash = run.checkpoint_hash().map(|h| h.0).unwrap_or_default();
                    let passed = hook.result.passed;
                    let diagnostics = hook.result.diagnostics.clone();
                    let checked = !hook.result.commands.is_empty();
                    run.emit(EventBody::HookResult {
                        step_id: sid.to_string(),
                        role: harness.clone(),
                        phase: HookPhase::PostEdit,
                        result: hook.result,
                    });
                    if passed {
                        if checked || failing_files.is_empty() {
                            failures = 0;
                            failing_files.clear();
                        }
                        results.push(if checked { "checks -> PASSED".into() } else { "checks -> (no check configured for these file types)".into() });
                    } else {
                        failures += 1;
                        for f in &to_check {
                            if !hooks::post_edit_for(cfg, f).is_empty() && !failing_files.contains(f) {
                                failing_files.push(f.clone());
                            }
                        }
                        let lines: Vec<String> =
                            diagnostics.iter().map(|d| format!("  {}:{} {}", d.file_path, d.line, d.message)).collect();
                        results.push(format!("checks -> FAILED\n{}", lines.join("\n")));
                        if failures >= max_retries {
                            run.emit(EventBody::CircuitOpen { step_id: sid.to_string(), role: harness.clone(), attempts: failures });
                            self.remember(format!("RESULTS:\n{}", results.join("\n")));
                            return Err(format!("검증에 {failures}회 연속 실패해 서킷 브레이커가 열렸습니다. 직접 확인이 필요합니다."));
                        }
                        run.emit(EventBody::Handoff {
                            step_id: sid.to_string(),
                            from: harness.clone(),
                            to: agent.clone(),
                            artifact: format!("진단 {}건", diagnostics.len()),
                            kind: HandoffKind::Feedback,
                        });
                        run.emit(EventBody::SelfHealRetry {
                            step_id: sid.to_string(),
                            role: agent.clone(),
                            attempt: failures + 1,
                            max: max_retries,
                        });
                        must_continue = true;
                    }
                }
            }

            // 검사가 실패한 채로는 끝낼 수 없다. 고치지 않고 끝났다고만 하거나 비검사 파일만 쓴 답은 완료로 치지 않는다.
            if failures > 0 && !must_continue {
                results.push(
                    "checks -> STILL FAILING: the last check of your changes failed and you have not fixed it. Fix the reported files before finishing.".into(),
                );
                must_continue = true;
            }
            let had_results = !results.is_empty();
            {
                // 결과의 첫 줄만 남긴다: "read docs/plan.md ->", "run `node --test` -> exit Some(0)", "checks -> PASSED".
                let mut log = self.done_log.lock().unwrap();
                log.extend(results.iter().filter_map(|r| r.lines().next()).map(|l| l.trim_end_matches("->").trim_end().chars().take(160).collect::<String>()));
            }
            if had_results {
                self.remember(format!("RESULTS:\n{}", results.join("\n")));
            }
            // 끝났다고 했고 고칠 것이 없으면 종료. 결과를 받을 행동이 없었는데 계속하겠다는 경우도 종료한다.
            if !must_continue && (reply.done || (!self.sop_mode && !had_results)) {
                return Ok(());
            }
        }
        let limit = self.max_iterations;
        Err(if self.sop_mode {
            format!("엔진과 {limit}번 주고받았지만 이 단계가 끝나지 않아 멈췄습니다. 재개하면 이어서 다시 합니다. 자주 멈추는 단계면 SOP 파일에서 그 단계의 max_iterations 를 늘리세요.")
        } else {
            format!("엔진과 {limit}번 주고받았지만 끝나지 않아 멈췄습니다. 지시를 더 작게 나눠 보세요.")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_with_braces_inside_strings() {
        let text = "```json\n{\"actions\":[{\"type\":\"write\",\"path\":\"a.mjs\",\"content\":\"export const f = () => { return \\\"}\\\"; };\"}],\"done\":false}\n```";
        let reply = parse_reply(text);
        assert!(!reply.done);
        assert_eq!(
            reply.actions,
            [Action::Write { path: "a.mjs".into(), content: "export const f = () => { return \"}\"; };".into() }]
        );
    }

    #[test]
    fn plain_text_becomes_a_final_message() {
        let reply = parse_reply("그냥 설명만 한 답");
        assert!(reply.done);
        assert_eq!(reply.actions, [Action::Say { text: "그냥 설명만 한 답".into() }]);
        // 형식이 틀린 JSON 도 말로 취급한다.
        assert!(parse_reply("{\"actions\": \"oops\"}").done);
    }

    #[test]
    fn finds_the_action_object_after_braces_in_the_preamble() {
        let text = "경로의 {id} 자리를 바꾸겠습니다. { 이건 JSON 이 아님 }\n{\"actions\":[{\"type\":\"say\",\"text\":\"완료\"}],\"done\":true}";
        let reply = parse_reply(text);
        assert_eq!(reply.actions, [Action::Say { text: "완료".into() }]);
        // 설명에 일반 JSON 객체(`{"port": 3000}`)가 먼저 나와도 건너뛰고 뒤의 행동 객체를 찾는다.
        let with_json = "설정을 {\"port\": 3000} 으로 바꿉니다.\n{\"actions\":[{\"type\":\"say\",\"text\":\"적용\"}],\"done\":true}";
        assert_eq!(find_reply(with_json).unwrap().actions, [Action::Say { text: "적용".into() }]);
        assert!(find_reply("설명만 {id} 있고 객체는 없음").is_err());
        assert!(find_reply("{\"actions\":[").unwrap_err().contains("닫히지"));
    }
}
