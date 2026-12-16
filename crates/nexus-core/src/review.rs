//! 승인 검토 자료: 승인 카드에서 바로 열어 볼 산출물과, 반려한 뒤 다시 승인을 요청했을 때 달라진 내용.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde::Serialize;

use crate::engine::Run;
use crate::guardrails::resolve_within;
use crate::model::{EventBody, RunEvent, Sop};

/// 화면에 싣는 diff 의 최대 크기(바이트)
const DIFF_LIMIT: usize = 200_000;
/// diff 를 만드는 파일 하나의 최대 크기
const FILE_LIMIT: u64 = 1_000_000;
/// 승인 카드에 보여 줄 파일 수
const FILES_SHOWN: usize = 40;

#[derive(Debug, Clone, Serialize)]
pub struct ReviewFile {
    pub path: String,
    /// 승인 단계의 설명에 이름이 나온 파일(먼저 봐야 할 것). 아니면 앞선 승인 뒤에 에이전트가 쓴 파일이다.
    pub named: bool,
}

/// 반려했던 시점과 지금의 차이
#[derive(Debug, Clone, Serialize)]
pub struct Rework {
    /// 반려 사유
    pub reason: Option<String>,
    pub diff: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub step_id: String,
    pub files: Vec<ReviewFile>,
    /// 이 승인을 앞서 반려했을 때만 있다.
    pub rework: Option<Rework>,
}

static PATH_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_.][A-Za-z0-9_./-]*\.[A-Za-z0-9]{1,8}").unwrap());

/// 대기 중인 승인 요청의 검토 자료를 만든다. 대기 중인 승인이 없으면 None.
pub fn review(run: &Run, sop: &Sop) -> Result<Option<Review>> {
    let events = run.events();
    let Some(asked) = events.iter().rposition(|e| matches!(e.body, EventBody::ApprovalRequested { .. })) else {
        return Ok(None);
    };
    let EventBody::ApprovalRequested { step_id, summary, .. } = &events[asked].body else { return Ok(None) };
    if events[asked..].iter().any(|e| matches!(e.body, EventBody::ApprovalResolved { .. } | EventBody::RunStopped { .. })) {
        return Ok(None);
    }
    let existing: BTreeSet<String> = run.files()?.into_iter().collect();
    let goal = sop.steps.iter().find(|s| &s.id == step_id).and_then(|s| s.goal.as_deref()).unwrap_or(summary);
    let mut files: Vec<ReviewFile> = Vec::new();
    let mut add = |path: &str, named: bool| {
        if existing.contains(path) && !files.iter().any(|f| f.path == path) && files.len() < FILES_SHOWN {
            files.push(ReviewFile { path: path.to_string(), named });
        }
    };
    for found in PATH_IN_TEXT.find_iter(goal) {
        add(found.as_str(), true);
    }
    // 앞선 승인 뒤로 에이전트가 쓴 파일. 첫 승인이면 처음부터다.
    let history = run.effective_events();
    let since = history
        .iter()
        .rposition(|e| matches!(e.body, EventBody::ApprovalResolved { approved: true, .. }))
        .unwrap_or(0);
    for event in &history[since..] {
        if let EventBody::ToolWrite { path, .. } = &event.body {
            add(path.trim_start_matches("./"), false);
        }
    }
    let rework = match rejected_state(&events[..asked], step_id) {
        Some((reason, saved)) => diff_since(run, saved)?.map(|diff| {
            let (diff, truncated) = cut(diff);
            Rework { reason, diff, truncated }
        }),
        None => None,
    };
    Ok(Some(Review { step_id: step_id.clone(), files, rework }))
}

/// 이 승인이 마지막으로 반려됐을 때의 사유와, 그때 검토한 상태를 남긴 체크포인트. 마지막 답이 승인이었으면 None.
fn rejected_state<'a>(events: &'a [RunEvent], step: &str) -> Option<(Option<String>, &'a EventBody)> {
    let (resolved, reason) = events.iter().enumerate().rev().find_map(|(i, e)| match &e.body {
        EventBody::ApprovalResolved { step_id, approved, reason, .. } if step_id == step => {
            Some((i, (!approved).then(|| reason.clone())))
        }
        _ => None,
    })?;
    let reason = reason?;
    let saved = events[..resolved]
        .iter()
        .rev()
        .find(|e| matches!(e.body, EventBody::CheckpointSaved { snapshot: Some(_), .. }))?;
    Some((reason, &saved.body))
}

/// 체크포인트와 지금 작업 폴더의 차이. 사본을 읽을 수 없으면 None.
fn diff_since(run: &Run, saved: &EventBody) -> Result<Option<String>> {
    let EventBody::CheckpointSaved { hash, snapshot: Some(snapshot), .. } = saved else { return Ok(None) };
    let workspace = run.workspace();
    if let Some(repo) = run.repo() {
        return Ok(repo.diff_from_tree(&workspace, hash).ok());
    }
    let before = run.dir().join("checkpoints").join(snapshot);
    if !crate::checkpoint::is_snapshot_name(snapshot) || !before.is_dir() {
        return Ok(None);
    }
    Ok(Some(diff_folders(&before, &workspace)?))
}

/// 글로 읽을 수 있는 내용. 없는 파일은 빈 글, 이진 파일이나 너무 큰 파일은 None.
fn read_text(root: &Path, rel: &str) -> Option<String> {
    let path = resolve_within(root, rel).ok()?;
    match std::fs::metadata(&path) {
        Err(_) => Some(String::new()),
        Ok(meta) if meta.len() > FILE_LIMIT => None,
        Ok(_) => std::fs::read_to_string(path).ok(),
    }
}

fn same_file(before: &Path, after: &Path, rel: &str) -> bool {
    let read = |root: &Path| resolve_within(root, rel).ok().and_then(|path| std::fs::read(path).ok());
    match (read(before), read(after)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 두 폴더의 차이를 unified diff 로 만든다.
pub fn diff_folders(before: &Path, after: &Path) -> Result<String> {
    let mut paths: BTreeSet<String> = crate::checkpoint::list_files(before)?.into_iter().collect();
    paths.extend(crate::checkpoint::list_files(after)?);
    let mut out = String::new();
    for rel in paths {
        if same_file(before, after, &rel) {
            continue;
        }
        out.push_str(&format!("diff --git a/{rel} b/{rel}\n"));
        match (read_text(before, &rel), read_text(after, &rel)) {
            (Some(old), Some(new)) => {
                let diff = similar::TextDiff::from_lines(old.as_str(), new.as_str());
                let (from, to) = (format!("a/{rel}"), format!("b/{rel}"));
                out.push_str(&diff.unified_diff().context_radius(3).header(&from, &to).to_string());
            }
            _ => out.push_str("(글로 보여 줄 수 없는 파일이 바뀌었습니다)\n"),
        }
        if out.len() > DIFF_LIMIT {
            break;
        }
    }
    Ok(out)
}

fn cut(mut diff: String) -> (String, bool) {
    if diff.len() <= DIFF_LIMIT {
        return (diff, false);
    }
    let mut end = DIFF_LIMIT;
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    diff.truncate(end);
    (diff, true)
}

/// 리뷰 게이트 하나의 마지막 결과 가운데 P1 지적이 남은 것. 지적은 리뷰어 에이전트의 말이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenP1 {
    pub step_id: String,
    pub role: String,
    /// P1 지적 수(`review.checked` 의 `blocking`)
    pub blocking: usize,
    pub findings: Vec<crate::model::Finding>,
}

/// 해결되지 않은 P1 지적이 남은 리뷰 게이트. Studio 의 변경 탭(`runState.ts` 의 `reviews` 에서 `blocking > 0`)과 같은 규칙이다:
/// 대화로 이어 갔으면 그 뒤의 기록만(`chat.continued`), 되돌린 구간을 뺀 기록(`effective_events`)에서
/// 게이트(`step_id`)마다 마지막 `review.checked` 를 보고, 그 `blocking` 이 0 보다 크면 남은 것이다.
/// 사람의 확인 표시 없이 커밋하지 않게 하는 데만 쓴다. 통과나 완료의 근거로 쓰지 않는다.
pub fn open_p1(events: &[RunEvent]) -> Vec<OpenP1> {
    let scoped = match events.iter().rposition(|e| matches!(e.body, EventBody::ChatContinued { .. })) {
        Some(cut) => events[cut + 1..].to_vec(),
        None => events.to_vec(),
    };
    let mut last: Vec<OpenP1> = Vec::new();
    for event in crate::engine::effective_events(&scoped) {
        if let EventBody::ReviewChecked { step_id, role, findings, blocking, .. } = event.body {
            let review = OpenP1 { step_id, role, blocking, findings };
            match last.iter_mut().find(|r| r.step_id == review.step_id) {
                Some(slot) => *slot = review,
                None => last.push(review),
            }
        }
    }
    last.retain(|r| r.blocking > 0);
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Finding, Priority};

    fn event(seq: u64, body: EventBody) -> RunEvent {
        RunEvent { seq, ts: 0, run_id: "r".into(), body }
    }

    fn checked(seq: u64, step: &str, blocking: usize) -> RunEvent {
        let findings = (0..blocking)
            .map(|i| Finding { priority: Priority::P1, path: None, line: None, message: format!("p1-{seq}-{i}"), rule: None })
            .collect();
        event(seq, EventBody::ReviewChecked { step_id: step.into(), role: "reviewer".into(), findings, blocking, round: 1, max_rounds: 2 })
    }

    #[test]
    fn open_p1_takes_the_last_result_of_each_gate() {
        assert!(open_p1(&[]).is_empty());
        // 다시 리뷰해 통과한 게이트는 남지 않고, 마지막에 P1 이 나온 게이트만 남는다.
        let events = [checked(1, "review", 1), checked(2, "security", 0), checked(3, "review", 0), checked(4, "security", 2)];
        let open = open_p1(&events);
        assert_eq!(open.len(), 1);
        assert_eq!((open[0].step_id.as_str(), open[0].blocking), ("security", 2));
        assert_eq!(open[0].findings[0].message, "p1-4-0");

        // 되돌린 구간의 결과는 보지 않는다.
        let saved = event(2, EventBody::CheckpointSaved { step_id: "plan".into(), role: "o".into(), hash: "h".into(), files: 0, snapshot: None, safety: true });
        let restored = event(4, EventBody::CheckpointRestored { step_id: "plan".into(), role: "o".into(), hash: "h".into(), files: 0, to_seq: 2 });
        assert!(open_p1(&[checked(1, "review", 0), saved, checked(3, "review", 1), restored]).is_empty());

        // 대화로 이어 간 실행은 그 뒤의 기록만 본다(Studio 의 대화 화면은 리뷰를 보이지 않는다).
        let continued = event(2, EventBody::ChatContinued { sop_id: "chat".into(), engine: "e".into() });
        assert!(open_p1(&[checked(1, "review", 1), continued]).is_empty());
    }

    #[test]
    fn folder_diff_shows_added_changed_and_removed_text_only_where_it_differs() {
        let base = std::env::temp_dir().join(format!("nexus-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir.join("docs")).unwrap();
            std::fs::write(dir.join("docs/same.md"), "same\n").unwrap();
        }
        std::fs::write(a.join("docs/ux.md"), "one\ntwo\n").unwrap();
        std::fs::write(b.join("docs/ux.md"), "one\nthree\n").unwrap();
        std::fs::write(a.join("gone.md"), "bye\n").unwrap();
        std::fs::write(b.join("logo.png"), [0u8, 255, 254]).unwrap();
        let diff = diff_folders(&a, &b).unwrap();
        assert!(diff.contains("-two") && diff.contains("+three") && diff.contains("-bye"), "{diff}");
        assert!(diff.contains("logo.png") && !diff.contains("same.md"), "{diff}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
