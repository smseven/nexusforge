//! 대화형 개발 에이전트. 사용자의 지시를 받아 AI 엔진과 여러 번 주고받으며 일한다.
//! 엔진은 "하려는 행동"을 JSON 으로 말할 뿐이고, 읽기·쓰기·실행은 모두 하네스를 거쳐
//! 격리된 작업공간 안에서만 수행한다.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, Result};
use serde::Deserialize;

use crate::checkpoint;
use crate::config::HarnessConfig;
use crate::engine::{Run, STOPPED_BY_USER};
use crate::engines::ChatModel;
use crate::guardrails;
use crate::hooks;
use crate::memory::MemoryStore;
use crate::model::*;
use crate::skills::SkillRegistry;

/// 한 번의 지시에서 엔진과 주고받는 최대 횟수
const MAX_ITERATIONS: u32 = 12;
/// 프롬프트에 싣는 대화 기록의 최대 길이(문자)
const TRANSCRIPT_BUDGET: usize = 28_000;
const READ_LIMIT: usize = 8_000;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Say { text: String },
    Read { path: String },
    Write { path: String, content: String },
    Run { command: String },
    /// 스킬 본문을 불러온다(목록에는 이름과 설명만 실려 있다).
    Skill { name: String },
    /// 다음 대화에서도 쓸 결정 사항·프로젝트 사실을 장기 메모리에 남긴다.
    Remember { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reply {
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub done: bool,
}

/// 엔진 출력에서 첫 번째 JSON 객체를 찾아낸다(코드 블록이나 앞뒤 설명이 붙어 있어도 된다).
fn extract_json(text: &str) -> Option<&str> {
    let start = text.find('{')?;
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

/// 엔진 답을 해석한다. 약속한 형식이 아니면 전체를 사용자에게 하는 말로 보고 턴을 끝낸다.
pub fn parse_reply(text: &str) -> Reply {
    extract_json(text)
        .and_then(|json| serde_json::from_str::<Reply>(json).ok())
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

fn join_or(items: &[String], empty: &str) -> String {
    if items.is_empty() {
        empty.to_string()
    } else {
        items.join(", ")
    }
}

pub struct ChatSession {
    pub run: Arc<Run>,
    model: Arc<dyn ChatModel>,
    config: HarnessConfig,
    skills: SkillRegistry,
    memory: MemoryStore,
    /// 이 대화에서 불러온 스킬 이름. 본문은 프롬프트에 계속 실린다.
    loaded_skills: Mutex<Vec<String>>,
    human: String,
    agent: String,
    harness: String,
    transcript: Mutex<Vec<String>>,
    busy: AtomicBool,
    cancel: AtomicBool,
    turns: AtomicU32,
    sop_mode: bool,
}

impl ChatSession {
    /// SOP의 역할과 step id를 유지하면서 기존 읽기·쓰기·실행 하네스를 재사용한다.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_sop_step(
        run: Arc<Run>, sop: &Sop, step: &Step, goal: &str,
        model: Arc<dyn ChatModel>, config: HarnessConfig, skills: SkillRegistry,
    ) -> Result<(), String> {
        let role = sop.role(&step.role).ok_or("SOP 역할이 없습니다")?;
        let harness = sop.roles.iter().find(|r| r.kind == RoleKind::Harness).ok_or("하네스 역할이 없습니다")?;
        let context: Vec<String> = run.events().iter().filter_map(|event| match &event.body {
            EventBody::AgentMessage { role, text, .. } => Some(format!("{role}: {text}")),
            EventBody::ApprovalResolved { approved, .. } => Some(format!("Human approval: {approved}")),
            EventBody::RunStopped { step_id, .. } => Some(format!(
                "Run stopped by the user during step '{step_id}' and later resumed. Files from that interrupted attempt may be incomplete: read and check them before relying on them."
            )),
            _ => None,
        }).collect();
        let data = run.dir().parent().and_then(Path::parent).ok_or("데이터 경로가 없습니다")?;
        let session = Self {
            memory: MemoryStore::new(data), run: run.clone(), model, config, skills,
            loaded_skills: Mutex::new(step.skills.clone()),
            human: String::new(), agent: role.id.clone(), harness: harness.id.clone(),
            transcript: Mutex::new(Vec::new()), busy: AtomicBool::new(true),
            cancel: AtomicBool::new(false), turns: AtomicU32::new(0),
            sop_mode: true,
        };
        session.remember(format!(
            "PROJECT REQUIREMENTS AND DESIGN STACK:\n{goal}\nSOP: {}\nYour role: {} — {}\nRole responsibilities: {}\nCurrent step: {}\nStep acceptance criteria: {}\nEarlier role handoffs:\n{}\nComplete ONLY this step. Read earlier artifacts from the workspace before changing them. Write durable artifacts for downstream roles. Never claim completion without checking your work.",
            sop.name, role.name, role.title, role.description.as_deref().unwrap_or(""),
            step.title, step.goal.as_deref().unwrap_or(&step.title), context.join("\n"),
        ));
        session.work(&step.id).await
    }

    /// `sop` 는 사람·에이전트·하네스 역할을 하나씩 가진 대화형 SOP 여야 한다.
    pub fn new(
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
            run: Run::new(&sop.id, data_root)?,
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
            cancel: AtomicBool::new(false),
            turns: AtomicU32::new(0),
            sop_mode: false,
        }))
    }

    pub fn engine_name(&self) -> &str {
        self.model.name()
    }

    /// 새 지시를 받을 수 있으면 true 를 돌려주고 "작업 중"으로 표시한다.
    pub fn try_begin(&self) -> bool {
        self.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// 진행 중인 턴을 다음 엔진 호출 전에 멈춘다.
    pub fn stop(&self) {
        if self.is_busy() {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }

    fn remember(&self, entry: String) {
        let mut t = self.transcript.lock().unwrap();
        t.push(entry);
        // 오래된 기록부터 버려 프롬프트 길이를 일정하게 유지한다.
        while t.len() > 2 && t.iter().map(|e| e.chars().count()).sum::<usize>() > TRANSCRIPT_BUDGET {
            // SOP의 PRD·역할·인수 조건은 결과가 길어져도 끝까지 유지한다.
            t.remove(if self.sop_mode { 1 } else { 0 });
        }
    }

    fn build_prompt(&self, workspace: &Path) -> String {
        let cfg = &self.config;
        let files = checkpoint::list_files(workspace).unwrap_or_default();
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
            .map(|s| format!("### {}\n{}", s.meta.name, s.body))
            .collect();
        let memory: Vec<String> = self.memory.for_prompt().iter().map(|m| format!("- {m}")).collect();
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
- {{"type":"read","path":"relative/path"}}  read a workspace file.
- {{"type":"write","path":"relative/path","content":"full file content"}}  create or overwrite a file.
- {{"type":"run","command":"..."}}  run one shell command in the workspace.
- {{"type":"skill","name":"..."}}  load the full text of a skill from the catalog below.
- {{"type":"remember","text":"..."}}  save one durable fact to long-term memory (kept for future conversations).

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

## Skill catalog (name: description)
{catalog}

## Loaded skills
{loaded}

## Long-term memory (from earlier conversations; follow these unless the user says otherwise)
{memory}

## Workspace files
{files}

## Conversation so far (oldest first)
{transcript}

Now reply with the next JSON object."#,
            allowed = join_or(&cfg.sandbox.allowed_commands, "(no restriction)"),
            blocked = join_or(&cfg.guardrails.blocked_commands, "(none)"),
            paths = join_or(&cfg.guardrails.blocked_paths, "(none)"),
            post_edit = join_or(&post_edit, "(none)"),
            pre_exit = join_or(&cfg.hooks.pre_exit, "(none)"),
            runtime = match cfg.sandbox.runtime {
                crate::config::Runtime::Docker => format!(
                    "a Docker container ({}), network: {}. The workspace is mounted at /workspace. No package installs or downloads are possible when the network is none.",
                    cfg.sandbox.image, cfg.sandbox.network
                ),
                crate::config::Runtime::Host => "the host machine, inside the workspace folder".to_string(),
            },
            catalog = if catalog.is_empty() { "(none)".to_string() } else { catalog.join("\n") },
            loaded = if loaded.is_empty() { "(none loaded yet)".to_string() } else { loaded.join("\n\n") },
            memory = if memory.is_empty() { "(empty)".to_string() } else { memory.join("\n") },
            files = if files.is_empty() { "(empty)".to_string() } else { files.join("\n") },
            transcript = self.transcript.lock().unwrap().join("\n\n"),
        )
    }

    /// 사용자의 지시 하나를 끝까지 처리한다. 호출 전에 `try_begin` 이 true 였어야 한다.
    pub async fn run_turn(self: Arc<Self>, text: String) {
        let run = &self.run;
        let sid = format!("t{}", self.turns.fetch_add(1, Ordering::SeqCst) + 1);
        let (human, agent, harness) = (self.human.clone(), self.agent.clone(), self.harness.clone());
        self.cancel.store(false, Ordering::SeqCst);

        run.emit(EventBody::StepStarted { step_id: sid.clone(), role: agent.clone(), title: clip(&text, 60) });
        run.emit(EventBody::ChatUser { step_id: sid.clone(), role: human.clone(), text: text.clone() });
        run.emit(EventBody::Handoff {
            step_id: sid.clone(),
            from: human.clone(),
            to: agent.clone(),
            artifact: "지시".into(),
            kind: HandoffKind::Artifact,
        });
        self.remember(format!("USER: {text}"));

        if let Err(reason) = self.work(&sid).await {
            run.emit(EventBody::TurnFailed { step_id: sid.clone(), role: agent.clone(), reason });
        }

        let workspace = run.workspace();
        if let Ok((hash, files)) = checkpoint::hash_workspace(&workspace) {
            let _ = checkpoint::snapshot(&workspace, &run.dir().join("checkpoints").join(&sid));
            run.emit(EventBody::CheckpointSaved { step_id: sid.clone(), role: harness, hash, files });
        }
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

        for _ in 0..MAX_ITERATIONS {
            if self.cancel.load(Ordering::SeqCst) || (self.sop_mode && run.stop_requested()) {
                return Err(STOPPED_BY_USER.into());
            }
            let prompt = self.build_prompt(&workspace);
            let started = Instant::now();
            // SOP 중단 요청은 엔진 응답을 기다리지 않는다. future 를 버리면 CLI 프로세스도 종료된다(kill_on_drop).
            let answer = if self.sop_mode {
                tokio::select! {
                    answer = self.model.complete(&prompt) => answer,
                    _ = run.stopped() => return Err(STOPPED_BY_USER.into()),
                }
            } else {
                self.model.complete(&prompt).await
            };
            run.emit(EventBody::EngineCall {
                step_id: sid.to_string(),
                role: agent.clone(),
                engine: self.model.name().to_string(),
                duration_ms: started.elapsed().as_millis() as u64,
                ok: answer.is_ok(),
            });
            let answer = answer.map_err(|e| format!("{e:#}"))?;
            let reply = if self.sop_mode {
                extract_json(&answer).and_then(|json| serde_json::from_str::<Reply>(json).ok())
                    .ok_or("SOP 엔진이 유효한 행동 JSON을 반환하지 않았습니다")?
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
                    Action::Read { path } => {
                        if let Some(v) = guardrails::check_path(cfg, &path) {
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
                        match std::fs::read_to_string(workspace.join(&path)) {
                            Ok(content) => {
                                run.emit(EventBody::ToolRead {
                                    step_id: sid.to_string(),
                                    role: agent.clone(),
                                    path: path.clone(),
                                    bytes: content.len(),
                                });
                                results.push(format!("read {path} ->\n{}", clip(&content, READ_LIMIT)));
                            }
                            Err(e) => { action_failed = true; results.push(format!("read {path} -> ERROR: {e}")); },
                        }
                    }
                    Action::Write { path, content } => {
                        if let Some(v) = guardrails::check_write(cfg, &path, &content) {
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
                    Action::Skill { name } => match self.skills.get(&name) {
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
                    Action::Remember { text } => match self.memory.add(&text, &run.id) {
                        Ok(entry) => {
                            results.push("remember -> saved".to_string());
                            run.emit(EventBody::MemorySaved { step_id: sid.to_string(), role: agent.clone(), text: entry.text });
                        }
                        Err(e) => results.push(format!("remember -> REJECTED: {e}")),
                    },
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
                run.emit(EventBody::Handoff {
                    step_id: sid.to_string(),
                    from: agent.clone(),
                    to: harness.clone(),
                    artifact: format!("변경 파일 {}개", written.len()),
                    kind: HandoffKind::Verify,
                });
                let mut hook = hooks::run_post_edit(cfg, sid, &workspace, &written).await;
                hook.result.checkpoint_hash = checkpoint::hash_workspace(&workspace).map(|h| h.0).unwrap_or_default();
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
                    failures = 0;
                    results.push(if checked { "checks -> PASSED".into() } else { "checks -> (no check configured for these file types)".into() });
                } else {
                    failures += 1;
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

            let had_results = !results.is_empty();
            if had_results {
                self.remember(format!("RESULTS:\n{}", results.join("\n")));
            }
            // 끝났다고 했고 고칠 것이 없으면 종료. 결과를 받을 행동이 없었는데 계속하겠다는 경우도 종료한다.
            if !must_continue && (reply.done || (!self.sop_mode && !had_results)) {
                return Ok(());
            }
        }
        Err(format!("엔진과 {MAX_ITERATIONS}번 주고받았지만 끝나지 않아 멈췄습니다. 지시를 더 작게 나눠 보세요."))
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
}
