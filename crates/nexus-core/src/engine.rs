//! SOP 오케스트레이터. 단계를 순서대로 진행하며 에이전트의 모든 행동을 하네스에 통과시킨다.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, oneshot, watch};

use crate::attachments::Attachment;
use crate::checkpoint;
use crate::config::HarnessConfig;
use crate::guardrails;
use crate::hooks;
use crate::model::*;
use crate::provider::{AgentAction, AgentProvider, StepContext};
use crate::repo::{self, RepoLink};
use crate::skills::{Skill, SkillRegistry};

struct RunInner {
    events: Vec<RunEvent>,
    status: RunStatus,
}

/// 실행 한 건. 이벤트를 쌓고, 구독자에게 흘려보내고, 감사 로그(JSONL)에 남긴다.
pub struct Run {
    pub id: String,
    pub sop_id: String,
    dir: PathBuf,
    inner: Mutex<RunInner>,
    tx: broadcast::Sender<RunEvent>,
    /// 진행 중인 엔진 호출의 상태(받은 바이트). 기록에 남기지 않고 지금 보고 있는 화면에만 보낸다.
    progress: broadcast::Sender<Progress>,
    approvals: Mutex<HashMap<String, oneshot::Sender<ApprovalAnswer>>>,
    /// 사용자의 중단 요청. 엔진은 안전한 지점(단계 사이, 승인 대기, 엔진 호출 대기)에서 이를 보고 멈춘다.
    stop: watch::Sender<bool>,
    /// 작업 폴더가 기존 저장소의 worktree 이면 그 저장소. 없으면 빈 폴더에서 시작한 실행이다.
    repo: Option<RepoLink>,
    /// 이 실행에 연결한 참조 문서 폴더. 작업 폴더 밖에 있고 읽기만 한다.
    reference: Mutex<Option<PathBuf>>,
    /// 실행을 시작할 때 읽어 둔 저장소 지침. 처음 쓸 때 읽어 실행 기록 폴더에 남긴다(`instructions`).
    instructions: Mutex<Option<Vec<Instruction>>>,
    /// 감사 로그에 쓰지 못하고 있는지. 쓰지 못하기 시작할 때 한 번만 서버 출력으로 알린다.
    audit_failing: std::sync::atomic::AtomicBool,
}

/// 저장소 지침으로 읽는 파일(작업 폴더 최상위)
pub const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// 지침 파일 하나와 전체의 한도(문자)
const INSTRUCTION_CHARS_EACH: usize = 12_000;
const INSTRUCTION_CHARS_TOTAL: usize = 20_000;
/// 실행 기록 폴더 안에 지침을 남기는 파일. 작업 폴더 밖이라 에이전트가 바꿀 수 없다.
const INSTRUCTIONS_FILE: &str = "instructions.json";

/// 저장소 지침 하나: 파일 정보와(한도 안에서 자른) 내용
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Instruction {
    pub file: InstructionFile,
    pub text: String,
}

/// 승인 요청에 대한 사람의 답: (승인했는지, 반려 사유, 원격으로 답한 계정)
type ApprovalAnswer = (bool, Option<String>, Option<Actor>);

/// 실행 id 의 형식: 소문자 16진수 12자리(`Run::new` 가 만드는 꼴). 그 밖의 값은 경로로 쓰지 않는다.
/// 대문자를 받으면 대소문자를 가리지 않는 파일 시스템(Windows)에서 같은 폴더를 다른 실행으로 다시 연다.
pub fn is_run_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 중단 요청 때문에 단계를 끝내지 못했을 때 쓰는 사유. 실패와 구분하는 데는 `Run::stop_requested` 를 쓴다.
pub const STOPPED_BY_USER: &str = "사용자가 중단했습니다";

impl Run {
    pub fn new(sop_id: &str, data_root: &Path) -> std::io::Result<Arc<Self>> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let dir = data_root.join("runs").join(&id);
        std::fs::create_dir_all(dir.join("workspace"))?;
        Ok(Self::build(id, sop_id, dir, None))
    }

    /// 기존 git 저장소의 현재 커밋을 작업 폴더로 꺼내 실행을 만든다. 원본 작업 트리는 건드리지 않는다.
    pub fn with_repo(sop_id: &str, data_root: &Path, source: &Path) -> anyhow::Result<Arc<Self>> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let dir = data_root.join("runs").join(&id);
        std::fs::create_dir_all(&dir)?;
        let link = match repo::attach(source, &dir, &id) {
            Ok(link) => link,
            Err(e) => {
                // 방금 만든 빈 기록 폴더만 지운다.
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let run = Self::build(id, sop_id, dir, Some(link.clone()));
        run.emit(EventBody::RepoAttached {
            source: link.source,
            base: link.base,
            base_branch: link.base_branch,
            branch: link.branch,
            dirty: link.dirty,
        });
        Ok(run)
    }

    /// 디스크에 남은 지난 실행을 다시 연다: 감사 로그의 이벤트, 작업 폴더, 저장소 연결.
    /// 기록을 보고 파일을 읽고 저장소 변경을 커밋할 수 있다. 이어서 실행하거나 지시하려면 실행 설정 스냅샷
    /// (`snapshot`)으로 엔진이나 대화 세션을 다시 만들어야 한다.
    /// 여는 것만으로는 아무것도 기록에 덧붙이지 않는다. 끝나지 않은 채 남은 실행은 이 프로세스 안에서만 "멈춤"으로 본다.
    pub fn open(data_root: &Path, id: &str) -> anyhow::Result<Arc<Self>> {
        // 실행 id 는 소문자 16진수 12자리다. 그 밖의 값은 경로로 쓰지 않는다.
        if !is_run_id(id) {
            anyhow::bail!("실행 id 형식이 아닙니다");
        }
        let dir = data_root.join("runs").join(id);
        let text = std::fs::read_to_string(dir.join("audit.jsonl")).map_err(|_| anyhow::anyhow!("실행 기록을 찾을 수 없습니다"))?;
        // 예전 형식이거나 쓰다 끊긴 줄은 건너뛴다. 건너뛴 줄이 있으면 그 수를 서버 출력으로 알린다(내용은 싣지 않는다).
        let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
        let events: Vec<RunEvent> = lines.iter().filter_map(|line| serde_json::from_str(line).ok()).collect();
        if events.len() < lines.len() {
            eprintln!("실행 {id} 의 감사 로그에서 읽지 못한 줄 {}개를 건너뛰었습니다(전체 {}줄)", lines.len() - events.len(), lines.len());
        }
        let mut status = RunStatus::Stopped;
        let mut sop_id = String::from("interactive");
        let mut repo = None;
        let mut reference = None;
        for event in &events {
            match &event.body {
                EventBody::RunStarted { sop_id: id, .. } => {
                    sop_id = id.clone();
                    status = RunStatus::Running;
                }
                EventBody::RunResumed { .. } => status = RunStatus::Running,
                EventBody::RunCompleted {} => status = RunStatus::Completed,
                EventBody::RunFailed { .. } => status = RunStatus::Failed,
                EventBody::RunStopped { .. } => status = RunStatus::Stopped,
                EventBody::CheckpointRestored { .. } => status = RunStatus::Stopped,
                // 완료한 SOP 를 대화로 이어 간 실행이다. 이제부터는 대화형 SOP 의 실행으로 본다.
                EventBody::ChatContinued { sop_id: id, .. } => {
                    sop_id = id.clone();
                    status = RunStatus::Stopped;
                }
                EventBody::RepoAttached { source, base, base_branch, branch, dirty } => {
                    repo = Some(RepoLink::restore(source.clone(), base.clone(), base_branch.clone(), branch.clone(), *dirty, &dir));
                }
                EventBody::ReferenceAttached { folder, .. } => reference = Some(PathBuf::from(folder)),
                _ => {}
            }
        }
        // 이 실행을 돌리던 프로세스는 없다. 끝나지 않은 채 남았으면 멈춘 것으로 본다.
        if status == RunStatus::Running {
            status = RunStatus::Stopped;
        }
        let run = Self::build(id.to_string(), &sop_id, dir, repo);
        *run.reference.lock().unwrap() = reference;
        {
            let mut inner = run.inner.lock().unwrap();
            inner.events = events;
            inner.status = status;
        }
        Ok(run)
    }

    fn build(id: String, sop_id: &str, dir: PathBuf, repo: Option<RepoLink>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        let (progress, _) = broadcast::channel(64);
        Arc::new(Self {
            id,
            sop_id: sop_id.to_string(),
            dir,
            inner: Mutex::new(RunInner { events: Vec::new(), status: RunStatus::Running }),
            tx,
            progress,
            approvals: Mutex::new(HashMap::new()),
            stop: watch::Sender::new(false),
            repo,
            reference: Mutex::new(None),
            instructions: Mutex::new(None),
            audit_failing: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// 이 실행의 저장소 지침(작업 폴더 최상위의 AGENTS.md, CLAUDE.md)과, 이번 호출에서 처음 읽었는지.
    /// 처음 부를 때 작업 폴더에서 읽어 실행 기록 폴더에 남기고, 그 뒤로는(서버를 다시 시작한 뒤에도) 남긴 것을 쓴다.
    /// 에이전트가 실행 도중에 지침 파일을 고쳐도 이 실행에 적용되는 규칙은 바뀌지 않는다.
    /// 하네스의 보호 경로와 작업 폴더 밖을 가리키는 링크는 읽지 않는다.
    pub fn instructions(&self, config: &HarnessConfig) -> (Vec<Instruction>, bool) {
        let mut cached = self.instructions.lock().unwrap();
        if let Some(found) = cached.as_ref() {
            return (found.clone(), false);
        }
        let path = self.dir.join(INSTRUCTIONS_FILE);
        if let Some(saved) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Vec<Instruction>>(&t).ok()) {
            *cached = Some(saved.clone());
            return (saved, false);
        }
        let workspace = self.workspace();
        let mut found = Vec::new();
        let mut budget = INSTRUCTION_CHARS_TOTAL;
        for name in INSTRUCTION_FILES {
            let Ok(file) = guardrails::resolve(config, &workspace, name) else { continue };
            if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= 1_000_000) {
                continue;
            }
            let Ok(text) = std::fs::read(&file).map(String::from_utf8) else { continue };
            let Ok(text) = text else { continue };
            let text = text.trim_start_matches('\u{feff}').trim();
            let limit = INSTRUCTION_CHARS_EACH.min(budget);
            if text.is_empty() || limit == 0 {
                continue;
            }
            let chars = text.chars().count();
            let kept: String = text.chars().take(limit).collect();
            budget -= kept.chars().count();
            found.push(Instruction { file: InstructionFile { path: name.to_string(), chars, truncated: chars > limit }, text: kept });
        }
        if let Ok(bytes) = serde_json::to_vec(&found) {
            let _ = crate::fsutil::write_atomic(&path, &bytes);
        }
        *cached = Some(found.clone());
        (found, true)
    }

    /// 이 실행에서 바뀐 파일: 저장소를 연결했으면 가져온 커밋과 다른 파일, 빈 폴더에서 시작했으면 모든 파일.
    pub fn changed_files(&self) -> Vec<String> {
        match &self.repo {
            Some(repo) => repo.changed_paths(&self.workspace()).unwrap_or_default(),
            None => self.files().unwrap_or_default(),
        }
    }

    /// 참조 문서 폴더를 이 실행에 연결하고 `reference.attached` 를 남긴다. 실행을 시작할 때 한 번 부른다.
    /// 폴더는 절대 경로로 적어 둔다. 서버를 다른 폴더에서 다시 띄워도 같은 폴더를 가리켜야 한다.
    pub fn attach_reference(&self, folder: &Path, summary: &crate::reference::Summary) {
        let folder = &std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
        *self.reference.lock().unwrap() = Some(folder.to_path_buf());
        self.emit(EventBody::ReferenceAttached {
            folder: folder.to_string_lossy().into_owned(),
            always: summary.always.clone(),
            on_demand: summary.on_demand,
            demoted: summary.demoted.clone(),
            skipped: summary.skipped.clone(),
            skipped_more: summary.skipped_more,
        });
    }

    /// 이 실행에 연결한 참조 문서 폴더
    pub fn reference(&self) -> Option<PathBuf> {
        self.reference.lock().unwrap().clone()
    }

    pub fn repo(&self) -> Option<&RepoLink> {
        self.repo.as_ref()
    }

    /// 작업 폴더의 파일 목록. 저장소를 연결했으면 `.gitignore` 로 무시되는 파일은 빠진다.
    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        match &self.repo {
            Some(repo) => repo.files(&self.workspace()),
            None => checkpoint::list_files(&self.workspace()),
        }
    }

    /// (작업 폴더 내용의 해시, 파일 수). 저장소를 연결했으면 파일 수는 가져온 뒤 바뀐 파일 수다.
    pub fn checkpoint_hash(&self) -> anyhow::Result<(String, usize)> {
        match &self.repo {
            Some(repo) => repo.checkpoint(&self.workspace()),
            None => checkpoint::hash_workspace(&self.workspace()),
        }
    }

    /// 작업 폴더를 `checkpoints/<name>` 에 남긴다. 저장소를 연결했으면 바뀐 파일만 남긴다.
    pub fn snapshot(&self, name: &str) -> anyhow::Result<()> {
        let dest = self.dir.join("checkpoints").join(name);
        match &self.repo {
            Some(repo) => {
                let workspace = self.workspace();
                checkpoint::snapshot_files(&workspace, &repo.changed_paths(&workspace)?, &dest)
            }
            None => checkpoint::snapshot(&self.workspace(), &dest),
        }
    }

    /// 지금 작업 폴더를 체크포인트로 남기고 `checkpoint.saved` 를 기록한다. 같은 단계를 다시 해도 앞선 사본을 덮지 않는다.
    /// 사본을 남기지 못해도 해시는 기록한다(그 체크포인트로는 되돌릴 수 없다).
    pub fn save_checkpoint(&self, step_id: &str, role: &str, safety: bool) -> anyhow::Result<()> {
        let (hash, files) = self.checkpoint_hash()?;
        let base: String = step_id.chars().take(60).map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let folder = self.dir.join("checkpoints");
        let name = (1..).map(|n| format!("{base}-{n}")).find(|name| !folder.join(name).exists()).unwrap_or_default();
        // 저장소를 연결한 실행은 바뀐 파일이 없으면 빈 폴더가 남는다. 되돌리기는 git 트리로 하므로 상관없다.
        let saved = std::fs::create_dir_all(folder.join(&name)).map_err(anyhow::Error::from).and_then(|_| self.snapshot(&name));
        let snapshot = match saved {
            Ok(()) => Some(name),
            Err(_) => {
                // 반쯤 남은 사본은 쓸 수 없다. 방금 만든 폴더만 지운다.
                let _ = std::fs::remove_dir_all(folder.join(&name));
                None
            }
        };
        self.emit(EventBody::CheckpointSaved { step_id: step_id.into(), role: role.into(), hash, files, snapshot, safety });
        Ok(())
    }

    /// 작업 폴더를 `seq` 번 이벤트(`checkpoint.saved`)의 상태로 되돌린다. 사람이 요청했을 때만 부른다.
    /// 부르기 전에 실행이 멈춰 있고 다른 작업이 시작되지 않게 잡아 둬야 한다(`reserve`, 대화는 `try_begin`).
    /// 되돌리기 전의 상태도 체크포인트로 남겨, 되돌린 것을 다시 무를 수 있게 한다.
    pub fn restore_checkpoint(&self, seq: u64) -> anyhow::Result<()> {
        let target = self.events().into_iter().find(|e| e.seq == seq).map(|e| e.body);
        let Some(EventBody::CheckpointSaved { step_id, role, hash, files, snapshot: Some(snapshot), .. }) = target else {
            anyhow::bail!("되돌릴 수 있는 체크포인트가 아닙니다");
        };
        if !checkpoint::is_snapshot_name(&snapshot) {
            anyhow::bail!("체크포인트 이름이 올바르지 않습니다");
        }
        let source = self.dir.join("checkpoints").join(&snapshot);
        let workspace = self.workspace();
        if self.repo.is_none() {
            // 사본이 기록할 때의 내용 그대로인지 먼저 본다. 일부가 지워졌거나 바뀐 사본으로 덮어쓰지 않는다.
            let same = source.is_dir() && checkpoint::hash_workspace(&source)?.0 == hash;
            if !same {
                anyhow::bail!("체크포인트 사본이 없거나 기록한 내용과 다릅니다");
            }
        }
        let before = self.events().len();
        self.save_checkpoint(&step_id, &role, true)?;
        let safe = self.events()[before..].iter().any(|e| matches!(&e.body, EventBody::CheckpointSaved { snapshot: Some(_), .. }));
        if !safe {
            anyhow::bail!("지금 상태를 먼저 남기지 못해 되돌리지 않았습니다");
        }
        match &self.repo {
            Some(repo) => repo.restore_tree(&workspace, &hash)?,
            None => checkpoint::restore(&workspace, &source)?,
        }
        if self.checkpoint_hash()?.0 != hash {
            anyhow::bail!("되돌린 내용이 체크포인트와 다릅니다. '되돌리기 전' 체크포인트로 다시 되돌릴 수 있습니다");
        }
        self.emit(EventBody::CheckpointRestored { step_id, role, hash, files, to_seq: seq });
        Ok(())
    }

    /// 멈춰 있는 SOP 실행을 잡아 둔다: 되돌리거나 대화로 바꾸는 동안 재개·삭제가 끼어들지 않게 상태를 진행 중으로 바꾼다.
    /// 이미 진행 중이면 None. 일을 마치면 `release` 로 돌려준다(`checkpoint.restored` 를 남겼으면 이미 멈춤이다).
    pub fn reserve(&self) -> Option<RunStatus> {
        let mut inner = self.inner.lock().unwrap();
        (inner.status != RunStatus::Running).then(|| std::mem::replace(&mut inner.status, RunStatus::Running))
    }

    pub fn release(&self, status: RunStatus) {
        self.inner.lock().unwrap().status = status;
    }

    /// 되돌린 구간을 뺀 이벤트. 무엇이 끝났고 무엇을 다시 해야 하는지는 이것으로 판단한다.
    pub fn effective_events(&self) -> Vec<RunEvent> {
        effective_events(&self.inner.lock().unwrap().events)
    }

    pub fn send_progress(&self, progress: Progress) {
        let _ = self.progress.send(progress);
    }

    pub fn subscribe_progress(&self) -> broadcast::Receiver<Progress> {
        self.progress.subscribe()
    }

    /// 감사 로그에 쓰지 못하고 있는지(마지막 이벤트 기준). 쓰지 못한 기록은 서버를 다시 시작하면 사라진다.
    pub fn audit_failing(&self) -> bool {
        self.audit_failing.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 이 실행의 기록을 통째로 지운다: 감사 로그, 작업 폴더, 체크포인트, 붙인 자료, 실행 설정 스냅샷.
    /// 저장소를 연결한 실행이면 작업 폴더를 원본 저장소의 worktree 에서 먼저 떼어 낸다. 결과 브랜치는 남긴다.
    /// 되돌릴 수 없다. 사람이 요청했을 때만, 진행 중이 아닌 실행에 부른다.
    pub fn remove(&self) -> anyhow::Result<()> {
        if let Some(repo) = &self.repo {
            repo.detach(&self.workspace())?;
        }
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)
                .map_err(|e| anyhow::anyhow!("실행 기록 폴더를 지우지 못했습니다({}): {e}", self.dir.display()))?;
        }
        Ok(())
    }

    /// 이 실행의 기록 폴더 (작업공간, 체크포인트, 감사 로그의 부모)
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn workspace(&self) -> PathBuf {
        self.dir.join("workspace")
    }

    pub fn audit_path(&self) -> PathBuf {
        self.dir.join("audit.jsonl")
    }

    pub fn status(&self) -> RunStatus {
        self.inner.lock().unwrap().status
    }

    pub fn events(&self) -> Vec<RunEvent> {
        self.inner.lock().unwrap().events.clone()
    }

    /// 지금까지의 이벤트와 이후 이벤트 수신기를 빈틈 없이 함께 돌려준다.
    pub fn subscribe(&self) -> (Vec<RunEvent>, broadcast::Receiver<RunEvent>) {
        let inner = self.inner.lock().unwrap();
        (inner.events.clone(), self.tx.subscribe())
    }

    pub fn emit(&self, body: EventBody) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        self.emit_at(body, now);
    }

    /// 기록에 남은 마지막 이벤트의 시각. 기록이 비어 있으면 0.
    pub(crate) fn last_ts(&self) -> u64 {
        self.inner.lock().unwrap().events.last().map(|e| e.ts).unwrap_or(0)
    }

    /// 서버가 꺼지면서 끝나지 못한 채 남은 SOP 실행에 `run.stopped` 를 덧붙여 "멈춤"으로 확정한다.
    /// 다시 연 실행을 재개할 수 있게 만들 때 한 번 부른다. 덧붙였으면 true.
    /// 시각은 마지막 기록의 시각이다. 서버가 꺼져 있던 시간을 실행 시간으로 세지 않게 하기 위해서다.
    pub fn mark_interrupted(&self, sop: &Sop) -> bool {
        let (ts, step) = {
            let inner = self.inner.lock().unwrap();
            let last = inner.events.iter().rev().find(|e| {
                matches!(
                    e.body,
                    EventBody::RunStarted { .. }
                        | EventBody::RunResumed { .. }
                        | EventBody::RunCompleted {}
                        | EventBody::RunFailed { .. }
                        | EventBody::RunStopped { .. }
                )
            });
            if !matches!(last.map(|e| &e.body), Some(EventBody::RunStarted { .. } | EventBody::RunResumed { .. })) {
                return false;
            }
            let step = resume_point(sop, &inner.events, false).and_then(|i| sop.steps.get(i));
            (inner.events.last().map(|e| e.ts).unwrap_or(0), step.map(|s| (s.id.clone(), s.role.clone())))
        };
        let (step_id, role) = step.unwrap_or_default();
        self.emit_at(EventBody::RunStopped { step_id, role }, ts);
        true
    }

    /// `ts` 시각으로 이벤트를 남긴다. 지난 일을 뒤늦게 기록할 때만 쓴다(끝나지 못한 실행의 마무리).
    pub(crate) fn emit_at(&self, body: EventBody, ts: u64) {
        let mut inner = self.inner.lock().unwrap();
        match &body {
            EventBody::RunCompleted {} => inner.status = RunStatus::Completed,
            EventBody::RunFailed { .. } => inner.status = RunStatus::Failed,
            EventBody::RunStopped { .. } => inner.status = RunStatus::Stopped,
            EventBody::RunStarted { .. } | EventBody::RunResumed { .. } => inner.status = RunStatus::Running,
            // SOP 실행은 되돌리면 멈춤이 된다. 재개하면 그 체크포인트 다음 단계부터 다시 한다.
            EventBody::CheckpointRestored { .. } | EventBody::ChatContinued { .. } => inner.status = RunStatus::Stopped,
            _ => {}
        }
        let event = RunEvent {
            // 다시 연 기록은 건너뛴 줄이 있을 수 있어, 개수가 아니라 마지막 번호에서 이어 간다.
            seq: inner.events.last().map(|e| e.seq).unwrap_or(0) + 1,
            ts,
            run_id: self.id.clone(),
            body,
        };
        let written = serde_json::to_string(&event).map_err(std::io::Error::other).and_then(|line| {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.audit_path())?;
            writeln!(f, "{line}")
        });
        // 쓰지 못해도 실행은 이어 간다(화면에는 이벤트가 간다). 다만 조용히 넘기지 않는다: 이 뒤의 기록은 디스크에 없어
        // 서버를 다시 시작하면 사라진다. 쓰지 못하기 시작할 때 한 번 알리고, 다시 쓰게 되면 그것도 알린다.
        // 이벤트의 내용은 싣지 않는다.
        use std::sync::atomic::Ordering;
        match written {
            Err(e) => {
                if !self.audit_failing.swap(true, Ordering::SeqCst) {
                    eprintln!("실행 {} 의 감사 로그(audit.jsonl)에 쓰지 못했습니다. 이 뒤의 기록은 디스크에 남지 않습니다: {e}", self.id);
                }
            }
            Ok(()) => {
                if self.audit_failing.swap(false, Ordering::SeqCst) {
                    eprintln!("실행 {} 의 감사 로그에 다시 쓰기 시작했습니다. 그사이의 기록은 디스크에 없습니다", self.id);
                }
            }
        }
        inner.events.push(event.clone());
        let _ = self.tx.send(event);
    }

    fn wait_approval(&self, step_id: &str) -> oneshot::Receiver<ApprovalAnswer> {
        let (tx, rx) = oneshot::channel();
        self.approvals.lock().unwrap().insert(step_id.to_string(), tx);
        rx
    }

    /// 진행 중인 실행에 중단을 요청한다. 진행 중이 아니거나 이미 요청했으면 false.
    pub fn request_stop(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.status == RunStatus::Running && self.stop.send_if_modified(|v| !std::mem::replace(v, true))
    }

    pub fn stop_requested(&self) -> bool {
        *self.stop.borrow()
    }

    /// 중단이 요청될 때까지 기다린다. `select!` 로 오래 걸리는 대기와 함께 쓴다.
    pub async fn stopped(&self) {
        let mut rx = self.stop.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    /// 멈췄거나 실패한 실행을 재개할 준비를 한다. 다시 시작할 단계의 위치를 돌려준다.
    /// 상태를 바로 진행 중으로 바꿔 같은 실행이 두 번 재개되지 않게 한다.
    /// 실패한 단계는 처음부터 다시 한다. 게이트(승인, 완료 조건)에서 실패했다면 재작업 단계로 돌아가 다시 한 뒤
    /// 같은 게이트를 다시 거친다. 게이트를 건너뛸 수는 없다.
    pub fn prepare_resume(&self, sop: &Sop) -> Result<usize, String> {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.status, RunStatus::Stopped | RunStatus::Failed) {
            return Err("멈췄거나 실패한 실행만 재개할 수 있습니다".into());
        }
        let index = resume_point(sop, &inner.events, inner.status == RunStatus::Failed).ok_or("남은 단계가 없습니다")?;
        inner.status = RunStatus::Running;
        self.stop.send_replace(false);
        Ok(index)
    }

    fn cancel_approval(&self, step_id: &str) {
        self.approvals.lock().unwrap().remove(step_id);
    }

    /// 대기 중인 승인 요청에 답한다. 대기 중인 요청이 없으면 false.
    pub fn resolve_approval(&self, step_id: &str, approved: bool) -> bool {
        self.resolve_approval_with(step_id, approved, None)
    }

    /// 사유를 붙여 승인 요청에 답한다. 반려 사유는 재개할 때 재작업 단계의 에이전트에게 전달된다.
    pub fn resolve_approval_with(&self, step_id: &str, approved: bool, reason: Option<String>) -> bool {
        self.resolve_approval_by(step_id, approved, reason, None)
    }

    /// 답한 사람을 적어 승인 요청에 답한다. `by` 는 원격으로 답한 계정이고, 로컬에서 답하면 None.
    pub fn resolve_approval_by(&self, step_id: &str, approved: bool, reason: Option<String>, by: Option<Actor>) -> bool {
        let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        match self.approvals.lock().unwrap().remove(step_id) {
            Some(tx) => tx.send((approved, reason, by)).is_ok(),
            None => false,
        }
    }
}

pub struct Engine {
    /// 적용한 하네스의 이름. 템플릿 id 또는 "project"(harness.toml).
    pub harness_name: String,
    pub config: HarnessConfig,
    pub skills: SkillRegistry,
    pub provider: Arc<dyn AgentProvider>,
    /// 이벤트 사이 간격. 시뮬레이션을 눈으로 따라갈 수 있게 한다. 테스트에서는 0.
    pub pace_ms: u64,
}

/// 되돌린 구간을 뺀 이벤트. `checkpoint.restored` 를 만나면 그 체크포인트까지의 기록만 남기고 그 뒤를 잇는다.
/// 단계의 체크포인트는 단계를 끝내기 직전에 남으므로, 이어지는 `step.completed` 까지를 체크포인트의 상태로 본다.
pub fn effective_events(events: &[RunEvent]) -> Vec<RunEvent> {
    let Some((at, to_seq)) = events.iter().enumerate().rev().find_map(|(i, e)| match e.body {
        EventBody::CheckpointRestored { to_seq, .. } => Some((i, to_seq)),
        _ => None,
    }) else {
        return events.to_vec();
    };
    let Some(saved) = events[..at].iter().position(|e| e.seq == to_seq) else { return events.to_vec() };
    let mut end = saved + 1;
    if let EventBody::CheckpointSaved { step_id, safety: false, .. } = &events[saved].body {
        for (i, e) in events[..at].iter().enumerate().skip(saved + 1) {
            match &e.body {
                EventBody::StepCompleted { step_id: done, .. } if done == step_id => {
                    end = i + 1;
                    break;
                }
                EventBody::Handoff { .. } => {}
                _ => break,
            }
        }
    }
    let mut kept = effective_events(&events[..end]);
    kept.extend_from_slice(&events[at..]);
    kept
}

/// 아직 끝내지 못한 첫 단계의 위치. 모든 단계를 끝냈으면 None.
fn resume_index(sop: &Sop, events: &[RunEvent]) -> Option<usize> {
    sop.steps.iter().position(|step| {
        !events.iter().any(|e| matches!(&e.body, EventBody::StepCompleted { step_id, .. } if step_id == &step.id))
    })
}

/// 게이트 단계에서 실패했을 때 되돌아갈 단계의 위치: `rework` 로 적은 단계, 없으면 바로 앞의 작업 단계.
fn rework_index(sop: &Sop, gate: usize) -> Option<usize> {
    let named = sop.steps[gate].rework.as_ref().and_then(|id| sop.steps[..gate].iter().position(|s| &s.id == id));
    named.or_else(|| sop.steps[..gate].iter().rposition(|s| s.gate.is_none()))
}

/// 재개할 때 다시 시작할 단계의 위치.
/// - 재작업(`run.resumed` 로 이미 한 번 끝낸 앞 단계로 돌아감) 도중에 멈췄으면, 그 재개 시점 이후
///   아직 다시 끝내지 못한 첫 단계부터 이어 간다(다단계 재작업 중 중간 단계를 건너뛰지 않는다).
/// - 게이트에서 실패했으면(`failed`) 재작업 단계로 돌아간다. 같은 결과물로 게이트만 다시 거치면 또 실패한다.
/// - 그 밖에는 아직 끝내지 못한 첫 단계다.
fn resume_point(sop: &Sop, events: &[RunEvent], failed: bool) -> Option<usize> {
    let events = &effective_events(events);
    let index = resume_index(sop, events)?;
    // 최근 재개(또는 리뷰 게이트의 재작업)가 이미 끝냈던 앞 단계로 돌아간 것이었다면,
    // 그 시점 이후 아직 끝내지 못한 첫 단계를 찾는다.
    let restarted = events.iter().rposition(|e| matches!(e.body, EventBody::RunResumed { .. } | EventBody::ReworkStarted { .. }));
    if let Some(resumed_at) = restarted {
        if let EventBody::RunResumed { step_id, .. } | EventBody::ReworkStarted { step_id, .. } = &events[resumed_at].body {
            if let Some(rework_start) = sop.steps.iter().position(|s| &s.id == step_id) {
                if rework_start < index {
                    for (pos, step) in sop.steps.iter().enumerate().take(index).skip(rework_start) {
                        let done_after = events[resumed_at..].iter().any(|e| {
                            matches!(&e.body, EventBody::StepCompleted { step_id: done, .. } if done == &step.id)
                        });
                        if !done_after {
                            return Some(pos);
                        }
                    }
                }
            }
        }
    }
    let last_started = events.iter().rposition(|e| matches!(e.body, EventBody::StepStarted { .. }));
    let Some(at) = last_started else { return Some(index) };
    let EventBody::StepStarted { step_id, .. } = &events[at].body else { return Some(index) };
    let Some(position) = sop.steps.iter().position(|s| &s.id == step_id) else { return Some(index) };
    let finished = events[at..].iter().any(|e| matches!(&e.body, EventBody::StepCompleted { step_id: done, .. } if done == step_id));
    if position < index && !finished {
        return Some(position);
    }
    // 병렬 묶음에서는 실패한 게이트 뒤에 같은 묶음의 다른 단계가 시작됐을 수 있다.
    let same_group = sop.steps[position].parallel.is_some() && sop.steps[position].parallel == sop.steps[index].parallel;
    if failed && (position == index || same_group) && sop.steps[index].gate.is_some() {
        return rework_index(sop, index).or(Some(index));
    }
    Some(index)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.trim_end().to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>().trim_end())
    }
}

impl Engine {
    /// 시뮬레이션을 눈으로 따라갈 수 있게 이벤트 사이를 띄운다. 실제 엔진은 이미 느리므로 띄우지 않는다.
    async fn pace(&self) {
        if self.pace_ms > 0 && self.provider.model().is_none() {
            tokio::time::sleep(Duration::from_millis(self.pace_ms)).await;
        }
    }

    pub async fn execute(&self, run: Arc<Run>, sop: Sop, goal: String) {
        self.execute_with(run, sop, goal, Vec::new()).await
    }

    /// 자료를 붙인 목표로 시작한다. `attachments` 는 실행 기록 폴더의 첨부 보관 폴더에 이미 보관한 것이어야 한다.
    pub async fn execute_with(&self, run: Arc<Run>, sop: Sop, goal: String, attachments: Vec<Attachment>) {
        self.execute_by(run, sop, goal, attachments, None).await
    }

    /// 요청한 계정을 적어 시작한다. `requested_by` 는 원격으로 시작한 계정이고, 로컬에서 시작하면 None.
    pub async fn execute_by(&self, run: Arc<Run>, sop: Sop, goal: String, attachments: Vec<Attachment>, requested_by: Option<Actor>) {
        run.emit(EventBody::RunStarted {
            sop_id: sop.id.clone(),
            goal: goal.clone(),
            provider: self.provider.name().to_string(),
            harness: self.harness_name.clone(),
            attachments,
            requested_by,
        });
        self.finish(&run, &sop, &goal, 0).await;
    }

    /// `Run::prepare_resume` 가 돌려준 단계부터 실행을 이어 간다. 작업 폴더와 이벤트 기록은 그대로 이어 쓴다.
    pub async fn resume(&self, run: Arc<Run>, sop: Sop, goal: String, from: usize) {
        self.resume_by(run, sop, goal, from, None).await
    }

    /// 재개한 사람을 적어 이어 간다. `by` 는 원격으로 재개한 계정이고, 로컬에서 재개하면 None.
    pub async fn resume_by(&self, run: Arc<Run>, sop: Sop, goal: String, from: usize, by: Option<Actor>) {
        let Some(step) = sop.steps.get(from) else { return };
        run.emit(EventBody::RunResumed { step_id: step.id.clone(), role: step.role.clone(), by });
        self.finish(&run, &sop, &goal, from).await;
    }

    async fn finish(&self, run: &Arc<Run>, sop: &Sop, goal: &str, from: usize) {
        let result = self.run_steps(run, sop, goal, from).await;
        // 실행이 살아 있는 동안 쓰던 컨테이너를 정리한다. 재개하면 새로 띄운다.
        crate::sandbox::release(&run.workspace()).await;
        match result {
            Ok(()) => run.emit(EventBody::RunCompleted {}),
            Err(_) if run.stop_requested() => {
                // 재개하면 다시 시작할 단계를 적는다(재작업 중이었다면 그 단계).
                let step = resume_point(sop, &run.events(), false).and_then(|i| sop.steps.get(i));
                let (step_id, role) = step.map(|s| (s.id.clone(), s.role.clone())).unwrap_or_default();
                run.emit(EventBody::RunStopped { step_id, role });
            }
            Err(reason) => run.emit(EventBody::RunFailed { reason }),
        }
    }

    async fn run_steps(&self, run: &Arc<Run>, sop: &Sop, goal: &str, from: usize) -> Result<(), String> {
        let max_retries = self.config.exit_criteria.max_self_heal_retries.max(1);
        let mut hooks_ok = true;
        // 재개했다면 이미 끝낸 단계의 자가 수정 횟수도 완료 조건에 반영한다.
        let mut worst_attempts = run.effective_events().iter().filter_map(|e| match &e.body {
            EventBody::SelfHealRetry { attempt, .. } => Some(*attempt),
            _ => None,
        }).max().unwrap_or(1);

        let mut index = from;
        while index < sop.steps.len() {
            if run.stop_requested() {
                return Err(STOPPED_BY_USER.into());
            }
            // 같은 병렬 묶음의 이웃 단계는 함께 돈다(검증 규칙상 모두 읽기 전용 단계다).
            let end = group_end(sop, index);
            let state = StepProgress { hooks_ok, worst_attempts, max_retries };
            let outcomes = if end - index == 1 {
                vec![self.run_step(run, sop, index, goal, state).await]
            } else {
                join_all((index..end).map(|i| self.run_step(run, sop, i, goal, state)).collect()).await
            };
            let mut reworks: Vec<(usize, String, u32)> = Vec::new();
            let mut failure: Option<String> = None;
            for outcome in outcomes {
                match outcome {
                    Ok(StepOutcome::Done { attempts, hooks_ok: ok }) => {
                        worst_attempts = worst_attempts.max(attempts);
                        hooks_ok &= ok;
                    }
                    Ok(StepOutcome::Rework { target, gate, round }) => reworks.push((target, gate, round)),
                    Err(reason) => {
                        failure.get_or_insert(reason);
                    }
                }
            }
            if let Some(reason) = failure {
                return Err(reason);
            }
            // 묶음에서 여러 리뷰가 재작업을 요청하면 가장 앞 단계로 돌아간다.
            if let Some(target) = reworks.iter().map(|r| r.0).min() {
                let step = &sop.steps[target];
                // 요청한 게이트마다 기록한다. 게이트는 자기 이름의 기록으로 횟수를 세므로, 하나만 남기면
                // 함께 요청한 다른 게이트의 횟수가 오르지 않아 재작업이 한도(`max_rounds`)보다 많이 돈다.
                for (_, gate, round) in reworks {
                    run.emit(EventBody::ReworkStarted { step_id: step.id.clone(), role: step.role.clone(), from: gate, round });
                }
                // 재개와 같게 다시 하는 단계부터 훅 통과 여부를 센다.
                hooks_ok = true;
                index = target;
                continue;
            }
            index = end;
        }
        Ok(())
    }

    /// 단계 하나를 처음부터 끝까지 진행한다: 건너뛰기 판정, 스킬 로드, 게이트 또는 에이전트 작업, 인수인계, 완료 표시.
    async fn run_step(&self, run: &Arc<Run>, sop: &Sop, index: usize, goal: &str, state: StepProgress) -> Result<StepOutcome, String> {
        let step = &sop.steps[index];
        let workspace = run.workspace();
        let role = sop.role(&step.role).ok_or_else(|| format!("역할 '{}' 없음", step.role))?;
        let sid = step.id.clone();
        let rid = role.id.clone();
        let skipped = |reason: &str, detail: String| {
            run.emit(EventBody::StepSkipped { step_id: sid.clone(), role: rid.clone(), reason: reason.into(), detail });
            run.emit(EventBody::StepCompleted { step_id: sid.clone(), role: rid.clone() });
            Ok(StepOutcome::Done { attempts: 1, hooks_ok: true })
        };
        if sop.skip.contains(&step.id) {
            return skipped(SKIP_EXCLUDED, "사람이 실행을 시작할 때 이 단계를 뺐습니다".into());
        }
        if let Some(when) = &step.when {
            let changed = run.changed_files();
            let hit = changed.iter().find(|f| when.changed.iter().any(|p| crate::sop::path_matches(p, f)));
            if hit.is_none() {
                return skipped(
                    SKIP_CONDITION,
                    format!("바뀐 파일 {}개 가운데 조건({})에 맞는 것이 없습니다", changed.len(), when.changed.join(", ")),
                );
            }
        }

        run.emit(EventBody::StepStarted { step_id: sid.clone(), role: rid.clone(), title: step.title.clone() });
        self.pace().await;

        let mut loaded: Vec<Skill> = Vec::new();
        for name in &step.skills {
            let skill = self.skills.get(name).ok_or_else(|| format!("스킬 '{name}' 을(를) 찾을 수 없습니다"))?;
            run.emit(EventBody::SkillLoaded {
                step_id: sid.clone(),
                role: rid.clone(),
                skill: name.clone(),
                tokens: skill.meta.tokens,
            });
            loaded.push(skill.clone());
            self.pace().await;
        }

        let mut outcome = StepOutcome::Done { attempts: 1, hooks_ok: true };
        match step.gate {
            Some(Gate::Approval) => {
                let rx = run.wait_approval(&sid);
                run.emit(EventBody::ApprovalRequested {
                    step_id: sid.clone(),
                    role: rid.clone(),
                    summary: step.goal.clone().unwrap_or_else(|| step.title.clone()),
                    design_previews: step.design_previews.clone(),
                });
                let (approved, reason, by) = tokio::select! {
                    answer = rx => answer.unwrap_or((false, None, None)),
                    _ = run.stopped() => {
                        run.cancel_approval(&sid);
                        return Err(STOPPED_BY_USER.into());
                    }
                };
                run.emit(EventBody::ApprovalResolved { step_id: sid.clone(), role: rid.clone(), approved, reason: reason.clone(), by });
                if !approved {
                    return Err(match reason {
                        Some(reason) => format!("'{}' 단계에서 반려되었습니다: {reason}", step.title),
                        None => format!("'{}' 단계에서 반려되었습니다", step.title),
                    });
                }
            }
            Some(Gate::Exit) => self.exit_gate(run, step, &rid, goal, &workspace, state).await?,
            Some(Gate::Review) => {
                let (_, _, mut findings) = self.agent_step(run, sop, step, role, goal, &loaded, &workspace, state.max_retries).await?;
                findings.sort_by_key(|f| f.priority);
                let blocking = findings.iter().filter(|f| f.priority == Priority::P1).count();
                // 이번이 몇 번째 리뷰인지: 마지막 재개 이후 이 게이트가 재작업을 요청한 횟수 + 1.
                // 사람이 실패한 실행을 재개하면 재작업 기회를 다시 받는다.
                let events = run.events();
                let since = events.iter().rposition(|e| matches!(e.body, EventBody::RunResumed { .. })).unwrap_or(0);
                let round = 1 + events[since..]
                    .iter()
                    .filter(|e| matches!(&e.body, EventBody::ReworkStarted { from, .. } if from == &sid))
                    .count() as u32;
                let max_rounds = step.review_rounds();
                run.emit(EventBody::ReviewChecked {
                    step_id: sid.clone(),
                    role: rid.clone(),
                    findings,
                    blocking,
                    round,
                    max_rounds,
                });
                self.pace().await;
                if blocking > 0 {
                    let Some(target) = rework_index(sop, index) else {
                        return Err(format!("'{}' 리뷰에서 P1 지적 {blocking}건이 나왔지만 되돌아갈 작업 단계가 없습니다", step.title));
                    };
                    if round > max_rounds {
                        return Err(format!(
                            "'{}' 리뷰에서 P1 지적 {blocking}건이 재작업 {max_rounds}번 뒤에도 남았습니다. 사람의 확인이 필요합니다.",
                            step.title
                        ));
                    }
                    run.emit(EventBody::Handoff {
                        step_id: sid.clone(),
                        from: rid.clone(),
                        to: sop.steps[target].role.clone(),
                        artifact: format!("P1 지적 {blocking}건"),
                        kind: HandoffKind::Feedback,
                    });
                    return Ok(StepOutcome::Rework { target, gate: sid, round });
                }
            }
            None => {
                let (attempts, hooks_ok, _) =
                    self.agent_step(run, sop, step, role, goal, &loaded, &workspace, state.max_retries).await?;
                outcome = StepOutcome::Done { attempts, hooks_ok };
                run.save_checkpoint(&sid, &rid, false).map_err(|e| e.to_string())?;
            }
        }

        self.pace().await;
        for h in &step.handoff {
            run.emit(EventBody::Handoff {
                step_id: sid.clone(),
                from: rid.clone(),
                to: h.to.clone(),
                artifact: h.artifact.clone(),
                kind: HandoffKind::Artifact,
            });
            self.pace().await;
        }
        run.emit(EventBody::StepCompleted { step_id: sid, role: rid });
        Ok(outcome)
    }

    /// 완료 조건 검사. 충족하지 못하면 Err.
    async fn exit_gate(&self, run: &Arc<Run>, step: &Step, rid: &str, goal: &str, workspace: &Path, state: StepProgress) -> Result<(), String> {
        let sid = step.id.clone();
        let rid = rid.to_string();
        let max_retries = state.max_retries;
        let mut hook = hooks::run_pre_exit(&self.config, &sid, workspace).await;
        let (hash, _) = run.checkpoint_hash().map_err(|e| e.to_string())?;
        let criteria = &self.config.exit_criteria;
        let mut items = Vec::new();
        if criteria.require_hooks_pass {
            let ok = state.hooks_ok && hook.result.passed;
            items.push(ExitItem {
                label: "검증 훅 전체 통과".into(),
                ok,
                detail: if ok { "수정 후 검증과 최종 검증 모두 통과".into() } else { "실패한 검증이 있습니다".into() },
            });
        }
        if let Some(min) = criteria.min_test_coverage {
            let measured = hooks::extract_coverage(&self.config, &hook.output);
            items.push(ExitItem {
                label: format!("테스트 커버리지 {min}% 이상"),
                ok: measured.is_some_and(|v| v >= min),
                detail: match measured {
                    Some(v) => format!("측정값 {v}%"),
                    None => "출력에서 커버리지를 읽지 못했습니다".into(),
                },
            });
        }
        // 목표에 ID 를 붙여 적은 요구사항이 있으면, 그 ID 를 단 테스트와 방금 돌린 검증의 출력으로 판정한다.
        let requirements = crate::requirements::extract(goal);
        let mut requirement_items = Vec::new();
        if !requirements.is_empty() {
            let suite_passed = hook.result.passed && !hook.result.commands.is_empty();
            let tests = crate::requirements::read_tests(workspace, &run.files().unwrap_or_default(), &self.config);
            requirement_items = crate::requirements::evaluate(&requirements, &tests, &hook.output, suite_passed);
            if criteria.require_requirements {
                use crate::requirements::Verdict;
                let count = |v: Verdict| requirement_items.iter().filter(|i| i.status == v).count();
                let ok = crate::requirements::all_met(&requirement_items, suite_passed);
                let lacking: Vec<&str> = requirement_items
                    .iter()
                    .filter(|i| matches!(i.status, Verdict::Failed | Verdict::Untested))
                    .map(|i| i.id.as_str())
                    .take(8)
                    .collect();
                items.push(ExitItem {
                    label: format!("요구사항 {}개 모두 테스트로 검증", requirement_items.len()),
                    ok,
                    detail: if ok {
                        format!("통과 확인 {}개, 테스트 있음 {}개", count(Verdict::Verified), count(Verdict::Covered))
                    } else if lacking.is_empty() {
                        "최종 검증이 통과하지 않아 확정할 수 없습니다".into()
                    } else {
                        format!(
                            "실패 {}개, 테스트 없음 {}개: {}",
                            count(Verdict::Failed),
                            count(Verdict::Untested),
                            lacking.join(", ")
                        )
                    },
                });
            }
        }
        items.push(ExitItem {
            label: format!("자가 수정 {max_retries}회 이내"),
            ok: state.worst_attempts <= max_retries,
            detail: format!("가장 많이 시도한 단계: {}회", state.worst_attempts),
        });
        let met = items.iter().all(|i| i.ok);
        hook.result.exit_criteria_met = met;
        hook.result.checkpoint_hash = hash;
        run.emit(EventBody::HookResult {
            step_id: sid.clone(),
            role: rid.clone(),
            phase: HookPhase::PreExit,
            result: hook.result,
        });
        self.pace().await;
        if !requirement_items.is_empty() {
            run.emit(EventBody::RequirementsChecked {
                step_id: sid.clone(),
                role: rid.clone(),
                required: criteria.require_requirements,
                items: requirement_items,
            });
        }
        run.emit(EventBody::ExitChecked { step_id: sid, role: rid, met, items });
        if !met {
            return Err("완료 조건을 충족하지 못했습니다".into());
        }
        Ok(())
    }

    /// 에이전트 단계 하나: 행동 → 가드레일 → 실행 → 훅 검증 → (실패 시) 자가 수정.
    /// (사용한 시도 횟수, 훅 통과 여부, 리뷰 지적)을 돌려준다. 한도를 넘기면 서킷 브레이커를 열고 Err.
    /// 읽기 전용 단계(`Sop::read_only`)의 쓰기와 명령은 가드레일이 막는다.
    #[allow(clippy::too_many_arguments)]
    async fn agent_step(
        &self,
        run: &Arc<Run>,
        sop: &Sop,
        step: &Step,
        role: &Role,
        goal: &str,
        skills: &[Skill],
        workspace: &Path,
        max_retries: u32,
    ) -> Result<(u32, bool, Vec<Finding>), String> {
        if let Some(model) = self.provider.model() {
            let findings = crate::chat::ChatSession::run_sop_step(
                run.clone(), sop, step, goal, model, self.config.clone(), self.skills.clone(),
            ).await?;
            let events = run.events();
            // 이번 시도(마지막 step.started 뒤)의 기록만 본다. 재작업이면 앞선 시도의 기록이 남아 있다.
            let from = events.iter().rposition(|e| matches!(&e.body, EventBody::StepStarted { step_id, .. } if step_id == &step.id)).unwrap_or(0);
            let attempt = &events[from..];
            let attempts = attempt.iter().filter_map(|e| match &e.body {
                EventBody::SelfHealRetry { step_id, attempt, .. } if step_id == &step.id => Some(*attempt),
                _ => None,
            }).max().unwrap_or(1);
            // 마지막 수정 후 검사가 통과했는지. 검사를 하지 않은 단계(파일을 바꾸지 않음)는 통과로 본다.
            let hooks_ok = attempt.iter().rev().find_map(|e| match &e.body {
                EventBody::HookResult { phase: HookPhase::PostEdit, step_id, result, .. } if step_id == &step.id => Some(result.passed),
                _ => None,
            }).unwrap_or(true);
            return Ok((attempts, hooks_ok, findings));
        }
        let read_only = sop.read_only(step);
        let review = step.gate == Some(Gate::Review);
        let sid = step.id.clone();
        let rid = role.id.clone();
        let mut attempt = 1u32;
        let mut feedback: Vec<DiagnosticItem> = Vec::new();
        let mut findings: Vec<Finding> = Vec::new();
        let visit = run
            .events()
            .iter()
            .filter(|e| matches!(&e.body, EventBody::StepStarted { step_id, .. } if step_id == &step.id))
            .count()
            .max(1) as u32;
        loop {
            if run.stop_requested() {
                return Err(STOPPED_BY_USER.into());
            }
            let ctx = StepContext { sop, step, role, goal, skills, attempt, feedback: &feedback, visit };
            let actions = self.provider.act(&ctx).await.map_err(|e| format!("에이전트 오류: {e}"))?;
            let mut written: Vec<String> = Vec::new();
            for action in actions {
                let blocked = |target: String, v: guardrails::Violation| {
                    run.emit(EventBody::GuardrailBlocked {
                        step_id: sid.clone(),
                        role: rid.clone(),
                        rule: v.rule,
                        target,
                        detail: v.detail,
                    });
                };
                match action {
                    AgentAction::Say(text) => {
                        run.emit(EventBody::AgentMessage { step_id: sid.clone(), role: rid.clone(), text });
                    }
                    AgentAction::Finding(finding) => {
                        if review && findings.len() < MAX_FINDINGS {
                            findings.push(crate::chat::tidy_finding(finding));
                        }
                    }
                    AgentAction::Run(command) => {
                        if read_only {
                            blocked(command, guardrails::read_only_violation());
                        } else if let Some(v) = guardrails::check_command(&self.config, &command) {
                            blocked(command, v);
                        } else {
                            let out = crate::sandbox::exec(&self.config, &command, workspace).await;
                            run.emit(EventBody::ToolCommand {
                                step_id: sid.clone(),
                                role: rid.clone(),
                                command,
                                exit_code: out.exit_code,
                                output: truncate(&out.output, 1500),
                            });
                        }
                    }
                    AgentAction::Write { path, content } => {
                        let violation = if read_only {
                            Some(guardrails::read_only_violation())
                        } else {
                            guardrails::check_write(&self.config, &path, &content)
                                .or_else(|| guardrails::resolve(&self.config, workspace, &path).err())
                        };
                        if let Some(v) = violation {
                            blocked(path, v);
                        } else {
                            let target = workspace.join(&path);
                            if let Some(parent) = target.parent() {
                                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                            }
                            std::fs::write(&target, &content).map_err(|e| e.to_string())?;
                            run.emit(EventBody::ToolWrite {
                                step_id: sid.clone(),
                                role: rid.clone(),
                                path: path.clone(),
                                bytes: content.len(),
                            });
                            if !written.contains(&path) {
                                written.push(path);
                            }
                        }
                    }
                }
                self.pace().await;
            }

            let Some(verifier) = step.verify.as_ref().filter(|_| !written.is_empty()) else {
                return Ok((attempt, true, findings));
            };
            run.emit(EventBody::Handoff {
                step_id: sid.clone(),
                from: rid.clone(),
                to: verifier.clone(),
                artifact: format!("변경 파일 {}개", written.len()),
                kind: HandoffKind::Verify,
            });
            self.pace().await;
            let mut hook = hooks::run_post_edit(&self.config, &sid, workspace, &written).await;
            hook.result.checkpoint_hash = run.checkpoint_hash().map(|h| h.0).unwrap_or_default();
            let passed = hook.result.passed;
            feedback = hook.result.diagnostics.clone();
            run.emit(EventBody::HookResult {
                step_id: sid.clone(),
                role: verifier.clone(),
                phase: HookPhase::PostEdit,
                result: hook.result,
            });
            self.pace().await;
            if passed {
                return Ok((attempt, true, findings));
            }
            if attempt >= max_retries {
                run.emit(EventBody::CircuitOpen { step_id: sid.clone(), role: verifier.clone(), attempts: attempt });
                return Err(format!(
                    "'{}' 단계가 {attempt}회 연속 검증에 실패해 서킷 브레이커가 열렸습니다. 사람의 확인이 필요합니다.",
                    step.title
                ));
            }
            run.emit(EventBody::Handoff {
                step_id: sid.clone(),
                from: verifier.clone(),
                to: rid.clone(),
                artifact: format!("진단 {}건", feedback.len()),
                kind: HandoffKind::Feedback,
            });
            attempt += 1;
            run.emit(EventBody::SelfHealRetry { step_id: sid.clone(), role: rid.clone(), attempt, max: max_retries });
            self.pace().await;
        }
    }
}

/// 리뷰 하나에서 받는 지적의 최대 수
pub const MAX_FINDINGS: usize = 30;

/// 단계 사이에 이어 가는 실행 상태
#[derive(Clone, Copy)]
struct StepProgress {
    /// 지금까지 끝낸 단계의 수정 후 검증이 모두 통과했는지
    hooks_ok: bool,
    /// 지금까지 가장 많이 자가 수정한 횟수
    worst_attempts: u32,
    max_retries: u32,
}

/// 단계 하나의 결과
enum StepOutcome {
    Done { attempts: u32, hooks_ok: bool },
    /// 리뷰 게이트가 P1 때문에 `target` 단계부터 다시 하라고 했다. `round` 는 이번 리뷰가 몇 번째였는지다.
    Rework { target: usize, gate: String, round: u32 },
}

/// `index` 에서 시작하는 병렬 묶음이 끝나는 위치(그다음 단계의 위치). 묶음이 아니면 `index + 1`.
fn group_end(sop: &Sop, index: usize) -> usize {
    let Some(group) = sop.steps[index].parallel.as_deref() else { return index + 1 };
    index + sop.steps[index..].iter().take_while(|s| s.parallel.as_deref() == Some(group)).count()
}

/// 같은 타입의 future 여럿을 함께 기다린다. 결과는 넘긴 순서대로 돌려준다.
/// 엔진을 빌려 쓰는 future 라 `tokio::spawn` 으로 띄울 수 없어 한 태스크 안에서 번갈아 진행한다.
async fn join_all<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    use std::task::Poll;
    let mut futures: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut results: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, slot) in futures.iter_mut().zip(results.iter_mut()) {
            if slot.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *slot = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    results.into_iter().map(|r| r.expect("모든 future 가 끝났다")).collect()
}
