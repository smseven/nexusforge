//! 지난 실행 목록. 실행마다 남는 감사 로그(`<데이터 폴더>/runs/<id>/audit.jsonl`)를 읽어 한 줄 요약을 만든다.
//! 서버를 다시 시작해도 기록은 디스크에 있으므로 목록은 그대로 나온다.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Actor;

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
    /// 사람이 고정한 실행. 목록의 맨 위에 두고, 고정을 풀기 전에는 지우지 않는다.
    pub pinned: bool,
    /// 원격으로 시작한 실행이면 그 계정(실행 설정 스냅샷의 기록). 로컬에서 시작했으면 싣지 않는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<Actor>,
}

/// 실행 설정 스냅샷(`run.json`)에서 요청자만 읽는다. 설정 전부를 읽고 해시를 맞춰 보지는 않는다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Requester {
    #[serde(default)]
    requested_by: Option<Actor>,
}

/// 실행을 원격으로 요청한 계정. 로컬에서 시작했거나 스냅샷을 읽을 수 없으면 없다.
pub fn requester(run_dir: &Path) -> Option<Actor> {
    let text = std::fs::read_to_string(run_dir.join(crate::snapshot::FILE)).ok()?;
    serde_json::from_str::<Requester>(&text).ok()?.requested_by
}

/// 데이터 폴더에 남아 있는(지우지 않은) 실행 가운데 계정 `account_id` 가 원격으로 시작한 것의 수.
/// 실행 기록 폴더마다 스냅샷(`run.json`)의 요청자만 읽는다.
pub fn count_requested_by(data_root: &Path, account_id: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(data_root.join("runs")) else { return 0 };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| requester(&entry.path()).is_some_and(|actor| actor.account_id == account_id))
        .count()
}

/// 실행을 고정했다는 표시 파일(실행 기록 폴더 안)
const PIN: &str = "pinned";

pub fn is_pinned(run_dir: &Path) -> bool {
    run_dir.join(PIN).is_file()
}

pub fn set_pinned(run_dir: &Path, pinned: bool) -> std::io::Result<()> {
    let path = run_dir.join(PIN);
    if pinned {
        std::fs::write(path, b"")
    } else if path.exists() {
        std::fs::remove_file(path)
    } else {
        Ok(())
    }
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
    let mut continued = false;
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
            // 되돌린 SOP 실행은 멈춤이다. 그 체크포인트 다음 단계부터 재개할 수 있다.
            "checkpoint.restored" if sop_id.is_some() => status = "stopped",
            // 완료한 SOP 를 대화로 이어 갔다. 이제부터는 대화다(제목은 SOP 의 목표를 그대로 쓴다).
            "chat.continued" => {
                continued = true;
                sop_id = None;
                status = "idle";
            }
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
    } else if turns > 0 || continued {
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
        pinned: is_pinned(run_dir),
        requested_by: requester(run_dir),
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
    // 고정한 실행은 오래됐어도 목록에서 빠지지 않는다.
    let mut seen = 0;
    runs.retain(|run| {
        seen += 1;
        run.pinned || seen <= limit
    });
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_requester_comes_from_the_snapshot_and_is_omitted_for_local_runs() {
        let dir = std::env::temp_dir().join(format!("nexus-history-requester-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("audit.jsonl"), r#"{"seq":0,"ts":1,"runId":"r","type":"run.started","sopId":"s","goal":"g","provider":"p","harness":"h"}"#).unwrap();
        let local = summarize("r", &dir).unwrap();
        assert!(local.requested_by.is_none());
        assert!(serde_json::to_value(&local).unwrap().get("requestedBy").is_none());

        std::fs::write(dir.join(crate::snapshot::FILE), r#"{"version":1,"hash":"x","requestedBy":{"accountId":"acc-1","name":"홍길동"}}"#).unwrap();
        let remote = summarize("r", &dir).unwrap();
        assert_eq!(remote.requested_by, Some(Actor { account_id: "acc-1".into(), name: "홍길동".into() }));
        assert_eq!(serde_json::to_value(&remote).unwrap()["requestedBy"]["accountId"], "acc-1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
