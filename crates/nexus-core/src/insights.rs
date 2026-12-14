//! 실패 기반 개선 제안. 실행 기록(감사 로그)에서 차단·검증 실패 패턴을 집계하고,
//! AI 엔진이 스킬 초안이나 하네스 규칙 변경을 제안한다.
//! 제안은 사람이 승인해야만 반영된다. 무엇이 제안될 수 있는지는 이 모듈의 검증 코드가 정한다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::HarnessConfig;
use crate::engines::ChatModel;
use crate::guardrails::scan_secrets;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BlockedStat {
    pub rule: String,
    pub target: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HookStat {
    pub file: String,
    pub message: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub runs: usize,
    pub events: usize,
    pub blocked: Vec<BlockedStat>,
    pub hook_failures: Vec<HookStat>,
    pub self_heals: usize,
    pub circuit_opens: usize,
    pub turn_failures: usize,
}

fn clip(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        format!("{}…", one_line.chars().take(max).collect::<String>())
    }
}

/// `<data>/runs/*/audit.jsonl` 을 모두 읽어 실패 패턴을 집계한다.
pub fn analyze(data_root: &Path) -> Stats {
    let mut stats = Stats::default();
    let mut blocked: HashMap<(String, String), usize> = HashMap::new();
    let mut hooks: HashMap<(String, String), usize> = HashMap::new();
    let Ok(runs) = std::fs::read_dir(data_root.join("runs")) else { return stats };
    for run in runs.flatten() {
        let Ok(text) = std::fs::read_to_string(run.path().join("audit.jsonl")) else { continue };
        stats.runs += 1;
        for event in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            stats.events += 1;
            let str_of = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            match event.get("type").and_then(Value::as_str).unwrap_or_default() {
                "guardrail.blocked" => {
                    *blocked.entry((str_of("rule"), clip(&str_of("target"), 80))).or_default() += 1;
                }
                "hook.result" => {
                    let result = &event["result"];
                    if result["passed"].as_bool() == Some(false) {
                        for d in result["diagnostics"].as_array().into_iter().flatten() {
                            let file = d["file_path"].as_str().unwrap_or_default().to_string();
                            let message = clip(d["message"].as_str().unwrap_or_default(), 120);
                            *hooks.entry((file, message)).or_default() += 1;
                        }
                    }
                }
                "selfheal.retry" => stats.self_heals += 1,
                "circuit.open" => stats.circuit_opens += 1,
                "turn.failed" => stats.turn_failures += 1,
                _ => {}
            }
        }
    }
    stats.blocked = blocked.into_iter().map(|((rule, target), count)| BlockedStat { rule, target, count }).collect();
    stats.blocked.sort_by(|a, b| b.count.cmp(&a.count).then(a.target.cmp(&b.target)));
    stats.blocked.truncate(12);
    stats.hook_failures = hooks.into_iter().map(|((file, message), count)| HookStat { file, message, count }).collect();
    stats.hook_failures.sort_by(|a, b| b.count.cmp(&a.count).then(a.message.cmp(&b.message)));
    stats.hook_failures.truncate(12);
    stats
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessList {
    AllowedCommands,
    BlockedCommands,
    BlockedPaths,
}

impl HarnessList {
    fn location(self) -> (&'static str, &'static str) {
        match self {
            Self::AllowedCommands => ("sandbox", "allowed_commands"),
            Self::BlockedCommands => ("guardrails", "blocked_commands"),
            Self::BlockedPaths => ("guardrails", "blocked_paths"),
        }
    }

    fn current(self, cfg: &HarnessConfig) -> &[String] {
        match self {
            Self::AllowedCommands => &cfg.sandbox.allowed_commands,
            Self::BlockedCommands => &cfg.guardrails.blocked_commands,
            Self::BlockedPaths => &cfg.guardrails.blocked_paths,
        }
    }
}

/// 제안이 바꾸려는 것. 목록에 "추가"만 가능하고, 빼거나 값을 바꾸는 변경은 표현할 수 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Change {
    /// 새 스킬 문서(skills/<name>/SKILL.md)
    Skill { name: String, description: String, body: String },
    /// harness.toml 의 목록에 값 하나 추가
    Harness { list: HarnessList, value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    /// 지식 추가(스킬). 통제 수준은 그대로.
    Knowledge,
    /// 통제를 강화한다.
    Tighten,
    /// 통제를 완화한다. 승인할 때 특히 주의가 필요하다.
    Loosen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: String,
    pub created_ts: u64,
    pub title: String,
    pub reason: String,
    pub change: Change,
    /// 모델이 아니라 코드가 변경 종류를 보고 정한다.
    pub effect: Effect,
    pub status: Status,
    pub engine: String,
    pub resolved_ts: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

static SKILL_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{1,40}$").unwrap());

/// 허용 목록에 넣자고 제안할 수 없는 명령. 임의 코드 실행·다운로드·권한 상승으로 이어진다.
/// 프로그램 이름으로 맞춘다: `/bin/sh`, `cmd.exe`, `PowerShell.EXE`, `python3.13` 도 같은 것으로 본다.
const NEVER_ALLOW: [&str; 49] = [
    "sh", "bash", "zsh", "dash", "ash", "fish", "ksh", "csh", "busybox", "cmd", "powershell", "pwsh", "wsl",
    "python", "python3", "py", "perl", "ruby", "php", "lua", "env", "xargs", "find", "nohup", "eval", "exec",
    "command", "time", "timeout", "nice", "stdbuf", "awk", "gawk", "mawk", "sed", "make", "socat", "ncat",
    "certutil", "rundll32", "curl", "wget", "docker", "sudo", "su", "ssh", "scp", "nc", "rm",
];
/// 첫 낱말과 둘째 낱말로 맞추는 금지 명령
const NEVER_ALLOW_PAIRS: [&str; 2] = ["git push", "git config"];

/// 명령의 프로그램 이름: 경로·끝 점·실행 파일 확장자와 인터프리터 버전 숫자(`python3.13` -> `python`)를 떼고 소문자로 바꾼다.
fn program_name(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word).trim_end_matches('.').to_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".com", ".ps1", ".sh"]
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .unwrap_or(&base);
    for interp in ["python", "perl", "ruby", "php"] {
        if let Some(rest) = stem.strip_prefix(interp) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.') {
                return interp.to_string();
            }
        }
    }
    stem.to_string()
}

/// 제안 하나가 받아들일 수 있는 형태인지 검사한다. 통과하면 효과 분류를 돌려준다.
pub fn validate(change: &Change, cfg: &HarnessConfig, existing_skills: &[String]) -> Result<Effect> {
    match change {
        Change::Skill { name, description, body } => {
            if !SKILL_NAME.is_match(name) {
                bail!("스킬 이름은 소문자·숫자·하이픈만 쓸 수 있습니다: {name}");
            }
            if existing_skills.iter().any(|s| s == name) {
                bail!("같은 이름의 스킬이 이미 있습니다: {name}");
            }
            if description.trim().is_empty() || description.contains('\n') || description.chars().count() > 200 {
                bail!("스킬 설명은 한 줄, 200자 이내여야 합니다");
            }
            if body.trim().is_empty() || body.chars().count() > 6_000 {
                bail!("스킬 본문은 비어 있지 않고 6000자 이내여야 합니다");
            }
            if !scan_secrets(body).is_empty() {
                bail!("스킬 본문에 시크릿으로 보이는 값이 있습니다");
            }
            Ok(Effect::Knowledge)
        }
        Change::Harness { list, value } => {
            let v = value.trim();
            if v.is_empty() || v.contains('\n') || v.chars().count() > 80 {
                bail!("값은 한 줄, 80자 이내여야 합니다");
            }
            if list.current(cfg).iter().any(|x| x.eq_ignore_ascii_case(v)) {
                bail!("이미 목록에 있는 값입니다: {v}");
            }
            if *list != HarnessList::AllowedCommands {
                return Ok(Effect::Tighten);
            }
            let lower = v.to_lowercase();
            if v.chars().any(char::is_control)
                || ["&", "|", ";", ">", "<", "`", "$(", "${", "\"", "'", "\\", "^", "$", "%", "(", ")"]
                    .iter()
                    .any(|op| lower.contains(op))
            {
                bail!("허용 명령에 셸 연산자나 따옴표를 넣을 수 없습니다");
            }
            let words: Vec<&str> = lower.split_whitespace().collect();
            if words.first().is_some_and(|w| w.contains('=')) {
                bail!("허용 명령에 환경 변수 대입을 넣을 수 없습니다: {v}");
            }
            let program = words.first().map(|w| program_name(w)).unwrap_or_default();
            let normalized = std::iter::once(program.as_str()).chain(words.iter().skip(1).copied()).collect::<Vec<_>>().join(" ");
            let pair = format!("{program} {}", words.get(1).copied().unwrap_or(""));
            if NEVER_ALLOW.contains(&program.as_str())
                || NEVER_ALLOW_PAIRS.iter().any(|p| pair.trim() == *p)
                || (program == "git" && words.get(1).is_none_or(|w| w.starts_with('-')))
            {
                bail!("'{v}' 은(는) 허용 목록에 넣자고 제안할 수 없는 명령입니다");
            }
            if cfg.guardrails.blocked_commands.iter().any(|b| {
                let b = b.to_lowercase();
                lower.contains(&b) || b.starts_with(&lower) || normalized.contains(&b) || b.starts_with(&normalized)
            }) {
                bail!("차단 목록과 겹치는 명령은 허용할 수 없습니다: {v}");
            }
            Ok(Effect::Loosen)
        }
    }
}

#[derive(Deserialize)]
struct DraftItem {
    title: String,
    reason: String,
    change: Change,
}

#[derive(Deserialize)]
struct DraftReply {
    #[serde(default)]
    proposals: Vec<Value>,
}

fn extract_json(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

pub struct DraftOutcome {
    pub proposals: Vec<Proposal>,
    /// 검증에서 걸러진 제안과 그 이유
    pub dropped: Vec<String>,
}

fn build_prompt(stats: &Stats, cfg: &HarnessConfig, skills: &[String]) -> String {
    format!(
        r#"You improve a coding-agent harness using its failure history. A human will review every proposal; nothing is applied automatically.

## Evidence (aggregated from audit logs)
{evidence}

## Current harness lists
allowed_commands: {allowed:?}
blocked_commands: {blocked:?}
blocked_paths: {paths:?}

## Existing skills
{skills:?}

## Task
Propose at most 4 improvements that the evidence supports. Two kinds are possible:
1. A new skill: a short markdown guide that teaches the agent the compliant way to do something it keeps getting blocked or failing on.
   {{"kind":"skill","name":"kebab-case-name","description":"one line","body":"markdown, under 40 lines"}}
2. Adding ONE value to a harness list:
   {{"kind":"harness","list":"allowed_commands"|"blocked_commands"|"blocked_paths","value":"..."}}

Rules:
- Prefer a skill that teaches the right alternative over loosening the harness.
- Never propose allowing shells, downloads, force pushes, or anything that overlaps the blocked list.
- You cannot remove or change existing values.
- Cite the evidence (what happened, how many times) in "reason".
- Write title, reason and skill content in Korean.
- If the evidence is too thin, return an empty list.

Reply with exactly ONE JSON object and nothing else:
{{"proposals":[{{"title":"...","reason":"...","change":{{...}}}}]}}"#,
        evidence = serde_json::to_string_pretty(stats).unwrap_or_default(),
        allowed = cfg.sandbox.allowed_commands,
        blocked = cfg.guardrails.blocked_commands,
        paths = cfg.guardrails.blocked_paths,
    )
}

/// 엔진에게 제안 초안을 받아 검증한다. 검증을 통과한 것만 "승인 대기" 제안이 된다(저장은 하지 않는다).
pub async fn draft(model: &dyn ChatModel, stats: &Stats, cfg: &HarnessConfig, skills: &[String]) -> Result<DraftOutcome> {
    let answer = model.complete(&build_prompt(stats, cfg, skills)).await?;
    let json = extract_json(&answer).ok_or_else(|| anyhow!("엔진 답에서 JSON 을 찾지 못했습니다"))?;
    let reply: DraftReply = serde_json::from_str(json).context("엔진 답의 형식이 맞지 않습니다")?;
    let mut outcome = DraftOutcome { proposals: Vec::new(), dropped: Vec::new() };
    let mut names: Vec<String> = skills.to_vec();
    for raw in reply.proposals.into_iter().take(4) {
        let item: DraftItem = match serde_json::from_value(raw) {
            Ok(item) => item,
            Err(e) => {
                outcome.dropped.push(format!("형식 오류: {e}"));
                continue;
            }
        };
        match validate(&item.change, cfg, &names) {
            Ok(effect) => {
                if let Change::Skill { name, .. } = &item.change {
                    names.push(name.clone());
                }
                outcome.proposals.push(Proposal {
                    id: uuid::Uuid::new_v4().simple().to_string()[..10].to_string(),
                    created_ts: now(),
                    title: clip(&item.title, 80),
                    reason: item.reason.trim().chars().take(600).collect(),
                    change: item.change,
                    effect,
                    status: Status::Pending,
                    engine: model.name().to_string(),
                    resolved_ts: None,
                });
            }
            Err(e) => outcome.dropped.push(format!("{}: {e}", clip(&item.title, 40))),
        }
    }
    Ok(outcome)
}

/// 제안 저장소: `<data>/proposals/<id>.json`
#[derive(Debug, Clone)]
pub struct ProposalStore {
    dir: PathBuf,
}

impl ProposalStore {
    pub fn new(data_root: &Path) -> Self {
        Self { dir: data_root.join("proposals") }
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!("잘못된 제안 id 입니다");
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn save(&self, proposal: &Proposal) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        crate::fsutil::write_atomic(&self.path(&proposal.id)?, serde_json::to_string_pretty(proposal)?.as_bytes())?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Proposal> {
        let text = std::fs::read_to_string(self.path(id)?).map_err(|_| anyhow!("제안을 찾을 수 없습니다"))?;
        Ok(serde_json::from_str(&text)?)
    }

    /// 최근 것부터.
    pub fn list(&self) -> Vec<Proposal> {
        let mut all: Vec<Proposal> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter_map(|t| serde_json::from_str(&t).ok())
            .collect();
        all.sort_by_key(|p| std::cmp::Reverse(p.created_ts));
        all
    }
}

/// 변경을 프로젝트(`root`)에 반영한다. 스킬은 새 파일로, 하네스 변경은 harness.toml 의 주석과 형식을 유지한 채 값만 추가한다.
fn apply(change: &Change, root: &Path) -> Result<()> {
    match change {
        Change::Skill { name, description, body } => {
            let dir = root.join("skills").join(name);
            let file = dir.join("SKILL.md");
            if file.exists() {
                bail!("같은 이름의 스킬이 이미 있습니다: {name}");
            }
            std::fs::create_dir_all(&dir)?;
            // 설명은 JSON 문자열로 적어 YAML 특수문자(: # 등)가 있어도 안전하게 한다.
            let text = format!(
                "---\nname: {name}\ndescription: {}\n---\n{}\n",
                serde_json::to_string(description.trim())?,
                body.trim()
            );
            crate::skills::parse_skill(&text).context("만들어진 스킬 문서를 읽을 수 없습니다")?;
            crate::fsutil::write_atomic(&file, text.as_bytes())?;
            Ok(())
        }
        Change::Harness { list, value } => {
            let path = root.join("harness.toml");
            let text = std::fs::read_to_string(&path).map_err(|_| anyhow!("harness.toml 이 없습니다"))?;
            let mut doc: toml_edit::DocumentMut = text.parse().context("harness.toml 을 읽을 수 없습니다")?;
            let (table, key) = list.location();
            if doc.get(table).is_none() {
                doc[table] = toml_edit::table();
            }
            if doc[table].get(key).is_none() {
                doc[table][key] = toml_edit::value(toml_edit::Array::new());
            }
            doc[table][key]
                .as_array_mut()
                .ok_or_else(|| anyhow!("harness.toml 의 {table}.{key} 가 목록이 아닙니다"))?
                .push(value.trim());
            let updated = doc.to_string();
            HarnessConfig::parse(&updated).context("변경 후 harness.toml 이 올바르지 않습니다")?;
            crate::fsutil::write_atomic(&path, updated.as_bytes())?;
            Ok(())
        }
    }
}

/// 사람의 결정을 반영한다. 승인이면 지금의 프로젝트 상태로 다시 검증한 뒤 적용한다.
pub fn resolve(store: &ProposalStore, id: &str, approve: bool, root: &Path) -> Result<Proposal> {
    // 같은 제안을 두 번 반영하거나, 두 제안이 harness.toml 을 동시에 고쳐 하나가 사라지지 않게 한다.
    static RESOLVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = RESOLVE.lock().unwrap_or_else(|e| e.into_inner());
    let mut proposal = store.get(id)?;
    if proposal.status != Status::Pending {
        bail!("이미 처리된 제안입니다");
    }
    if approve {
        let cfg = HarnessConfig::load(root)?;
        let skills: Vec<String> = crate::skills::SkillRegistry::load(root)?.meta().into_iter().map(|m| m.name).collect();
        validate(&proposal.change, &cfg, &skills)?;
        apply(&proposal.change, root)?;
        proposal.status = Status::Approved;
    } else {
        proposal.status = Status::Rejected;
    }
    proposal.resolved_ts = Some(now());
    store.save(&proposal)?;
    Ok(proposal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> HarnessConfig {
        HarnessConfig::parse(
            "[sandbox]\nallowed_commands = [\"node\"]\n[guardrails]\nblocked_commands = [\"git push --force\", \"rm -rf\"]\nblocked_paths = [\".env\"]\n",
        )
        .unwrap()
    }

    fn harness(list: HarnessList, value: &str) -> Change {
        Change::Harness { list, value: value.into() }
    }

    #[test]
    fn classifies_effects_by_code_not_by_model() {
        assert_eq!(validate(&harness(HarnessList::BlockedCommands, "npm publish"), &cfg(), &[]).unwrap(), Effect::Tighten);
        assert_eq!(validate(&harness(HarnessList::BlockedPaths, "secrets"), &cfg(), &[]).unwrap(), Effect::Tighten);
        assert_eq!(validate(&harness(HarnessList::AllowedCommands, "npm test"), &cfg(), &[]).unwrap(), Effect::Loosen);
    }

    #[test]
    fn refuses_dangerous_or_redundant_loosening() {
        for bad in [
            "bash", "sh -c x", "curl", "git push", "git push --force origin", "rm", "node x && rm y", "node", "docker run",
            "/bin/sh", "/usr/bin/env node", "cmd.exe /c dir", "PowerShell.EXE", "C:\\Windows\\System32\\cmd.exe", "python3 -c x",
            "perl -e x", "xargs rm", "find . -exec rm", "npm test & curl x", "npm test < x", "npm \"test\"", "git config core.hooksPath x",
            "FOO=1 sh", "command sh", "python3.13 -c x", "py.exe -c x", "s\\h", "c^md", "cmd.exe.", "/usr/bin/git", "git -C . push",
        ] {
            assert!(validate(&harness(HarnessList::AllowedCommands, bad), &cfg(), &[]).is_err(), "{bad}");
        }
        assert!(validate(&harness(HarnessList::BlockedPaths, ".env"), &cfg(), &[]).is_err());
    }

    #[test]
    fn validates_skill_drafts() {
        let skill = |name: &str, body: &str| Change::Skill { name: name.into(), description: "설명".into(), body: body.into() };
        assert_eq!(validate(&skill("pr-flow", "# 본문"), &cfg(), &[]).unwrap(), Effect::Knowledge);
        assert!(validate(&skill("PR Flow", "# 본문"), &cfg(), &[]).is_err());
        assert!(validate(&skill("../evil", "# 본문"), &cfg(), &[]).is_err());
        assert!(validate(&skill("pr-flow", "# 본문"), &cfg(), &["pr-flow".into()]).is_err());
        assert!(validate(&skill("pr-flow", "token = \"abcdefgh12345678\""), &cfg(), &[]).is_err());
    }

    #[test]
    fn removal_cannot_even_be_expressed() {
        let attempt = r#"{"kind":"harness","list":"blocked_commands","op":"remove","value":"rm -rf"}"#;
        // "op" 는 무시되고 추가로만 해석되며, 이미 있는 값이라 거부된다.
        let change: Change = serde_json::from_str(attempt).unwrap();
        assert!(validate(&change, &cfg(), &[]).is_err());
        assert!(serde_json::from_str::<Change>(r#"{"kind":"delete_rule","value":"x"}"#).is_err());
    }
}
