//! 지난 실행 목록. 실행마다 남는 감사 로그(`<데이터 폴더>/runs/<id>/audit.jsonl`)를 읽어 한 줄 요약을 만든다.
//! 서버를 다시 시작해도 기록은 디스크에 있으므로 목록은 그대로 나온다.

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: String,
    /// "sop"(SOP 실행) 또는 "chat"(대화형 개발)
    pub kind: &'static str,
    /// SOP 실행이면 그 SOP 의 id
    pub sop_id: Option<String>,
    /// 목록에 보여 줄 한 줄: SOP 는 목표의 첫 줄, 대화는 첫 지시의 첫 줄
    pub title: String,
    /// SOP 실행의 목표 전체. 다시 열 때 목표 칸에 넣는다.
    pub goal: Option<String>,
    /// SOP 실행의 에이전트: "simulated" 또는 엔진 이름
    pub provider: Option<String>,
    pub started_ts: u64,
    pub last_ts: u64,
    /// 기록에 남은 마지막 상태: running(끝나지 않은 채 남음), completed, failed, stopped, idle(대화: 지시를 기다림)
    pub status: &'static str,
    pub events: usize,
    /// 대화의 지시 수
    pub turns: usize,
    /// 기존 저장소를 연결한 실행이면 그 저장소와 결과 브랜치
    pub repo: Option<RepoSummary>,
    /// 결과 브랜치에 올린 커밋 수
    pub commits: usize,
    pub workspace: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoSummary {
    pub source: String,
    pub branch: String,
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(max - 1).collect::<String>().trim_end())
    }
}

/// 실행 하나의 감사 로그에서 요약을 만든다. 시작도 지시도 없는 기록(만들기만 한 실행)은 None.
pub fn summarize(id: &str, run_dir: &Path) -> Option<RunSummary> {
    let text = std::fs::read_to_string(run_dir.join("audit.jsonl")).ok()?;
    let events: Vec<Value> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let str_of = |e: &Value, key: &str| e.get(key).and_then(Value::as_str).map(String::from);
    let ts_of = |e: &Value| e.get("ts").and_then(Value::as_u64).unwrap_or(0);

    let (mut sop_id, mut goal, mut provider, mut first_ask) = (None, None, None, None);
    let (mut turns, mut commits, mut repo) = (0usize, 0usize, None);
    let mut status = "idle";
    for e in &events {
        match e.get("type").and_then(Value::as_str).unwrap_or("") {
            "run.started" => {
                sop_id = str_of(e, "sopId");
                goal = str_of(e, "goal");
                provider = str_of(e, "provider");
                status = "running";
            }
            "run.resumed" => status = "running",
            "run.completed" => status = "completed",
            "run.failed" => status = "failed",
            "run.stopped" => status = "stopped",
            "chat.user" => {
                turns += 1;
                first_ask = first_ask.or_else(|| str_of(e, "text"));
                if sop_id.is_none() {
                    status = "running";
                }
            }
            "step.completed" if sop_id.is_none() => status = "idle",
            "repo.attached" => {
                repo = Some(RepoSummary { source: str_of(e, "source")?, branch: str_of(e, "branch")? });
            }
            "repo.committed" => commits += 1,
            _ => {}
        }
    }
    let kind = if sop_id.is_some() {
        "sop"
    } else if turns > 0 {
        "chat"
    } else {
        return None;
    };
    let title = first_line(goal.as_deref().or(first_ask.as_deref()).unwrap_or(""), 90);
    Some(RunSummary {
        id: id.to_string(),
        kind,
        sop_id,
        title,
        goal,
        provider,
        started_ts: events.first().map(ts_of).unwrap_or(0),
        last_ts: events.last().map(ts_of).unwrap_or(0),
        status,
        events: events.len(),
        turns,
        repo,
        commits,
        workspace: run_dir.join("workspace").to_string_lossy().into_owned(),
    })
}

/// 지난 실행을 최근 것부터 `limit` 개까지 돌려준다.
pub fn list(data_root: &Path, limit: usize) -> Vec<RunSummary> {
    let Ok(entries) = std::fs::read_dir(data_root.join("runs")) else { return Vec::new() };
    let mut runs: Vec<RunSummary> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let id = path.file_name()?.to_str()?.to_string();
            summarize(&id, &path)
        })
        .collect();
    runs.sort_by(|a, b| b.started_ts.cmp(&a.started_ts).then_with(|| b.id.cmp(&a.id)));
    runs.truncate(limit);
    runs
}
