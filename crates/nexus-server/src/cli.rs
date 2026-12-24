//! 화면 없이 쓰는 명령줄. `nexusforge` 의 하위 명령이다(`sops`, `engines`, `run`, `remote`).
//!
//! 로컬 API 의 클라이언트다: 127.0.0.1 의 서버에 HTTP 로 요청하고, 데이터 폴더나 작업 폴더의 파일을 직접 읽거나 쓰지 않는다.
//! 서버가 떠 있지 않으면 같은 포트에 서버를 띄워 쓰고 끝나면 정리하고 끈다. 데이터 폴더를 쓰는 프로세스는 그 포트를 잡은
//! 하나뿐이다.
//!
//! 사람에게만 맡긴 일을 옵션으로 대신하지 않는다: 자동 승인 옵션이 없고(사람이 없으면 승인에서 멈춘다), 커밋·push·실행 삭제·
//! 체크포인트 되돌리기 명령이 없다.

use std::io::IsTerminal as _;
use std::time::Duration;

use futures::StreamExt as _;
use serde_json::{json, Value};

use crate::{build, run, AppConfig, Control};

/// 종료 코드
pub const DONE: i32 = 0;
pub const FAILED: i32 = 1;
pub const USAGE: i32 = 2;
pub const NEEDS_APPROVAL: i32 = 3;
pub const STOPPED: i32 = 4;

pub const HELP: &str = "\
nexusforge                       서버를 띄운다 (nexusforge serve 와 같다)
nexusforge sops                  SOP 목록
nexusforge engines               엔진 목록과 쓸 수 있는지
nexusforge engines check <id> [--model <id>]
                                 엔진을 실제로 한 번 불러 점검한다
nexusforge run --sop <id> --goal <글 또는 @파일>
               [--engine <id>] [--model <id>] [--repo <경로>]
               [--skip <단계,단계>] [--harness <파일>] [--json]
                                 SOP 를 실행한다. --engine 이 없으면 시뮬레이션이다.
                                 종료 코드: 0 완료, 1 실패, 2 잘못 쓴 명령, 3 사람의 승인이 필요해 멈춤, 4 멈춤
nexusforge remote                원격 접속 상태와 계정·연결 목록 (서버가 떠 있어야 한다)
nexusforge remote add <id> --name <이름> --email <주소> --role <member|viewer>
nexusforge remote reset-password <id> | reset-totp <id> | disable <id> | enable <id>
nexusforge remote role <id> <member|viewer> | revoke <연결 id>

서버는 PORT(기본 4777)의 127.0.0.1 에서 찾는다. 떠 있지 않으면 sops, engines, run 은 서버를 띄워 쓰고 끝나면 끈다.
승인 게이트는 사람이 답한다: 터미널에서 돌리면 묻고, 사람이 없으면(스크립트, CI) 멈춤으로 남기고 종료 코드 3 으로 끝난다.
PowerShell 에서는 @ 로 시작하는 인자를 따옴표로 감싼다: --goal '@goal.md'
";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunArgs {
    pub sop: String,
    /// 목표. `@파일` 이면 그 파일의 내용.
    pub goal: String,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub repo: Option<String>,
    pub skip: Vec<String>,
    /// 이 실행에만 쓸 하네스 설정 파일(TOML)
    pub harness: Option<String>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCommand {
    Overview,
    Add { id: String, name: String, email: String, role: String },
    ResetPassword(String),
    ResetTotp(String),
    SetDisabled(String, bool),
    Role(String, String),
    Revoke(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve,
    Help,
    Sops,
    Engines,
    EngineCheck { id: String, model: Option<String> },
    Run(RunArgs),
    Remote(RemoteCommand),
}

/// `--이름 값` 꼴의 옵션을 뽑아낸다. 남은 것은 자리 인자다. `flags` 는 값이 없는 옵션이다.
fn split_options(args: &[String], flags: &[&str]) -> Result<(Vec<String>, Options), String> {
    let (mut positional, mut options) = (Vec::new(), Vec::new());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.strip_prefix("--") {
            Some(name) if flags.contains(&name) => options.push((name.to_string(), String::new())),
            Some(name) => {
                let value = rest.next().ok_or_else(|| format!("--{name} 뒤에 값이 필요합니다"))?;
                options.push((name.to_string(), value.clone()));
            }
            None => positional.push(arg.clone()),
        }
    }
    Ok((positional, Options(options)))
}

/// 옵션을 이름으로 꺼낸다. 모르는 옵션이 남으면 거절한다(오타로 조용히 다른 일을 하지 않게 한다).
struct Options(Vec<(String, String)>);

impl Options {
    fn take(&mut self, name: &str) -> Option<String> {
        let at = self.0.iter().position(|(n, _)| n == name)?;
        Some(self.0.remove(at).1)
    }

    fn need(&mut self, name: &str) -> Result<String, String> {
        self.take(name).filter(|v| !v.trim().is_empty()).ok_or_else(|| format!("--{name} 이(가) 필요합니다"))
    }

    fn done(self) -> Result<(), String> {
        match self.0.first() {
            Some((name, _)) => Err(format!("모르는 옵션입니다: --{name}")),
            None => Ok(()),
        }
    }
}

/// 실행 파일 이름 뒤의 인자를 명령으로 읽는다.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some((first, rest)) = args.split_first() else { return Ok(Command::Serve) };
    let exactly = |positional: &[String], count: usize, usage: &str| {
        if positional.len() == count {
            Ok(())
        } else {
            Err(format!("쓰는 법: nexusforge {usage}"))
        }
    };
    match first.as_str() {
        "serve" if rest.is_empty() => Ok(Command::Serve),
        "help" | "--help" | "-h" => Ok(Command::Help),
        "sops" if rest.is_empty() => Ok(Command::Sops),
        "engines" => {
            let (positional, mut options) = split_options(rest, &[])?;
            match positional.as_slice() {
                [] => {
                    options.done()?;
                    Ok(Command::Engines)
                }
                [check, id] if check == "check" => {
                    let model = options.take("model");
                    options.done()?;
                    Ok(Command::EngineCheck { id: id.clone(), model })
                }
                _ => Err("쓰는 법: nexusforge engines [check <id> [--model <id>]]".into()),
            }
        }
        "run" => {
            let (positional, mut options) = split_options(rest, &["json"])?;
            exactly(&positional, 0, "run --sop <id> --goal <글 또는 @파일> [...]")?;
            let run = RunArgs {
                sop: options.need("sop")?,
                goal: options.need("goal")?,
                engine: options.take("engine"),
                model: options.take("model"),
                repo: options.take("repo"),
                skip: options
                    .take("skip")
                    .map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect())
                    .unwrap_or_default(),
                harness: options.take("harness"),
                json: options.take("json").is_some(),
            };
            options.done()?;
            Ok(Command::Run(run))
        }
        "remote" => {
            let (positional, mut options) = split_options(rest, &[])?;
            let command = match positional.as_slice() {
                [] => RemoteCommand::Overview,
                [add, id] if add == "add" => RemoteCommand::Add {
                    id: id.clone(),
                    name: options.need("name")?,
                    email: options.need("email")?,
                    role: options.need("role")?,
                },
                [action, id] => match action.as_str() {
                    "reset-password" => RemoteCommand::ResetPassword(id.clone()),
                    "reset-totp" => RemoteCommand::ResetTotp(id.clone()),
                    "disable" => RemoteCommand::SetDisabled(id.clone(), true),
                    "enable" => RemoteCommand::SetDisabled(id.clone(), false),
                    "revoke" => RemoteCommand::Revoke(id.clone()),
                    _ => return Err(format!("모르는 명령입니다: remote {action}")),
                },
                [role, id, value] if role == "role" => RemoteCommand::Role(id.clone(), value.clone()),
                _ => return Err("쓰는 법: nexusforge remote [add|reset-password|reset-totp|disable|enable|role|revoke] ...".into()),
            };
            options.done()?;
            Ok(Command::Remote(command))
        }
        other => Err(format!("모르는 명령입니다: {other}")),
    }
}

/// 로컬 서버와 주고받는 연결. 이 명령이 서버를 띄웠으면 끝날 때 정리하고 끈다.
struct Local {
    http: reqwest::Client,
    base: String,
    /// 이 명령이 띄운 서버의 손잡이. 이미 떠 있던 서버에 붙었으면 없다.
    owned: Option<Control>,
}

impl Local {
    /// 떠 있는 서버에 붙는다. 없고 `start` 면 같은 포트에 띄운다.
    async fn connect(cfg: AppConfig, port: u16, start: bool) -> Result<Self, String> {
        let http = reqwest::Client::builder().build().map_err(|e| e.to_string())?;
        let base = format!("http://127.0.0.1:{port}");
        let alive = |http: reqwest::Client, base: String| async move {
            matches!(
                tokio::time::timeout(Duration::from_secs(3), http.get(format!("{base}/api/bootstrap")).send()).await,
                Ok(Ok(response)) if response.status().is_success()
            )
        };
        if alive(http.clone(), base.clone()).await {
            return Ok(Self { http, base, owned: None });
        }
        if !start {
            return Err(format!("서버가 떠 있지 않습니다({base}). 먼저 `nexusforge` 로 서버를 띄우세요"));
        }
        // 포트를 잡은 프로세스만 데이터 폴더를 쓴다. 잡지 못하면 다른 프로그램이 그 포트를 쓰고 있는 것이다.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("127.0.0.1:{port} 에 서버를 띄우지 못했습니다({e}). 다른 프로그램이 그 포트를 쓰고 있으면 PORT 로 바꾸세요"))?;
        let (router, control) = build(cfg, None);
        tokio::spawn(async move {
            let _ = run(listener, router).await;
        });
        Ok(Self { http, base, owned: Some(control) })
    }

    async fn finish(self) {
        if let Some(control) = self.owned {
            control.shutdown().await;
        }
    }

    /// 응답을 JSON 으로 읽는다. 실패한 응답이면 서버가 적은 이유를 돌려준다.
    async fn read(response: Result<reqwest::Response, reqwest::Error>) -> Result<Value, String> {
        let response = response.map_err(|e| format!("서버에 닿지 못했습니다: {e}"))?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(body);
        }
        Err(body.get("error").and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("서버가 {status} 로 답했습니다")))
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        Self::read(self.http.get(format!("{}{path}", self.base)).send().await).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        Self::read(self.http.post(format!("{}{path}", self.base)).json(&body).send().await).await
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// 이벤트 하나를 사람이 읽는 한 줄로. 보여 줄 것이 없는 이벤트는 `None`.
fn describe(event: &Value) -> Option<String> {
    let step = text(event, "stepId");
    Some(match text(event, "type") {
        "run.started" => format!("시작: {} · {}", text(event, "sopId"), if text(event, "provider") == "simulated" { "시뮬레이션 에이전트" } else { text(event, "provider") }),
        "step.started" => format!("단계 {step}: {}", text(event, "title")),
        "step.skipped" => format!("단계 {step} 건너뜀: {}", text(event, "detail")),
        "agent.message" => format!("  [{}] {}", text(event, "role"), text(event, "text").lines().next().unwrap_or_default()),
        "tool.write" => format!("  쓰기 {}", text(event, "path")),
        "tool.command" => format!("  실행 {} → 종료 코드 {}", text(event, "command"), event.get("exitCode").map(Value::to_string).unwrap_or_else(|| "없음".into())),
        "guardrail.blocked" => format!("  차단({}): {}", text(event, "rule"), text(event, "target")),
        "hook.result" => {
            let passed = event["result"]["passed"].as_bool().unwrap_or(false);
            format!("  검증 {}", if passed { "통과" } else { "실패" })
        }
        "selfheal.retry" => format!("  자가 수정 {}번째", event.get("attempt").map(Value::to_string).unwrap_or_default()),
        "circuit.open" => "  검증에 연속 실패해 서킷 브레이커가 열렸습니다".to_string(),
        "review.checked" => format!("  리뷰 {step}: P1 {}건 · {}번째", event["blocking"], event["round"]),
        "rework.started" => format!("  재작업: {step} 부터 다시 ({} 의 지적)", text(event, "from")),
        "exit.checked" => format!("  완료 조건: {}", if event["met"].as_bool().unwrap_or(false) { "충족" } else { "미충족" }),
        "approval.requested" => format!("승인 요청({step}): {}", text(event, "summary")),
        "approval.resolved" => format!("  {}", if event["approved"].as_bool().unwrap_or(false) { "승인됨" } else { "반려됨" }),
        "repo.attached" => format!("저장소 연결: {} → 결과 브랜치 {}", text(event, "source"), text(event, "branch")),
        "run.completed" => "완료".to_string(),
        "run.failed" => format!("실패: {}", text(event, "reason")),
        "run.stopped" => "멈춤".to_string(),
        _ => return None,
    })
}

/// 사람에게 승인을 묻는다. (승인 여부, 반려 사유). 입력이 끝났으면(Ctrl+D) `None`.
fn ask_approval() -> Option<(bool, Option<String>)> {
    let mut line = String::new();
    let read = |prompt: &str, line: &mut String| -> Option<String> {
        use std::io::Write as _;
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        line.clear();
        match std::io::stdin().read_line(line) {
            Ok(n) if n > 0 => Some(line.trim().to_string()),
            _ => None,
        }
    };
    loop {
        let answer = read("승인(y) / 반려(n): ", &mut line)?.to_lowercase();
        match answer.as_str() {
            "y" | "yes" | "ㅛ" => return Some((true, None)),
            "n" | "no" | "ㅜ" => {
                let reason = read("반려 사유(없으면 Enter): ", &mut line).filter(|r| !r.is_empty());
                return Some((false, reason));
            }
            _ => println!("y 또는 n 으로 답하세요."),
        }
    }
}

async fn run_sop(local: &Local, args: RunArgs) -> Result<i32, String> {
    let read_file = |path: &str, what: &str| std::fs::read_to_string(path).map_err(|e| format!("{what} 파일을 읽지 못했습니다({path}): {e}"));
    let goal = match args.goal.strip_prefix('@') {
        Some(path) => read_file(path, "목표")?,
        None => args.goal.clone(),
    };
    let mut body = json!({ "sopId": args.sop, "goal": goal, "skipSteps": args.skip });
    for (key, value) in [("engine", &args.engine), ("model", &args.model), ("repoPath", &args.repo)] {
        if let Some(value) = value {
            body[key] = json!(value);
        }
    }
    if let Some(path) = &args.harness {
        body["harnessToml"] = json!(read_file(path, "하네스 설정")?);
    }
    // 시작하지 못한 것(없는 SOP, 뺄 수 없는 단계, 쓸 수 없는 엔진)은 명령을 잘못 쓴 것이다.
    let started = match local.post("/api/runs", body).await {
        Ok(started) => started,
        Err(reason) => {
            eprintln!("{reason}");
            return Ok(USAGE);
        }
    };
    let id = text(&started, "runId").to_string();
    if !args.json {
        println!("실행 id: {id} · Studio: {}", local.base);
    }

    let response = local
        .http
        .get(format!("{}/api/runs/{id}/events", local.base))
        .send()
        .await
        .map_err(|e| format!("이벤트를 받지 못했습니다: {e}"))?;
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let interactive = std::io::stdin().is_terminal();
    // 사람이 없어 승인에서 멈추게 했는지
    let mut waiting_for_human = false;
    let mut interrupted = false;
    loop {
        let chunk = tokio::select! {
            chunk = stream.next() => chunk,
            _ = tokio::signal::ctrl_c(), if !interrupted => {
                interrupted = true;
                eprintln!("멈추는 중…");
                let _ = local.post(&format!("/api/runs/{id}/stop"), json!({})).await;
                continue;
            }
        };
        let Some(Ok(chunk)) = chunk else { return Err("서버와의 연결이 끊겼습니다".into()) };
        buffer.extend_from_slice(&chunk);
        // 이벤트 하나는 빈 줄로 끝난다.
        while let Some(end) = buffer.windows(2).position(|w| w == b"\n\n") {
            let block: Vec<u8> = buffer.drain(..end + 2).collect();
            let block = String::from_utf8_lossy(&block);
            // 진행 표시(`event: progress`)는 화면용이다. 줄로 남기지 않는다.
            if block.lines().any(|l| l.trim() == "event: progress") {
                continue;
            }
            let data: String = block.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect::<Vec<_>>().join("\n");
            let Ok(event) = serde_json::from_str::<Value>(&data) else { continue };
            if args.json {
                println!("{event}");
            } else if let Some(line) = describe(&event) {
                println!("{line}");
            }
            match text(&event, "type") {
                "run.completed" => return Ok(DONE),
                "run.failed" => return Ok(FAILED),
                "run.stopped" => return Ok(if waiting_for_human { NEEDS_APPROVAL } else { STOPPED }),
                "approval.requested" => {
                    let step = text(&event, "stepId").to_string();
                    let answer = if interactive { tokio::task::spawn_blocking(ask_approval).await.ok().flatten() } else { None };
                    match answer {
                        Some((approved, reason)) => {
                            local.post(&format!("/api/runs/{id}/approval"), json!({ "stepId": step, "approved": approved, "reason": reason })).await?;
                        }
                        None => {
                            // 승인은 사람이 한다. 사람이 없으면 답하지 않고 멈춤으로 남긴다.
                            waiting_for_human = true;
                            eprintln!(
                                "사람의 승인이 필요합니다({step}). 이 명령은 승인을 대신하지 않습니다. 실행을 멈춤으로 남깁니다: \
Studio({})의 지난 실행에서 {id} 을(를) 열어 재개하고 승인하세요.",
                                local.base
                            );
                            local.post(&format!("/api/runs/{id}/stop"), json!({})).await?;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

async fn list_sops(local: &Local) -> Result<i32, String> {
    let boot = local.get("/api/bootstrap").await?;
    for sop in boot["sops"].as_array().into_iter().flatten() {
        if sop["interactive"].as_bool() == Some(true) {
            continue;
        }
        let steps = sop["steps"].as_array().map(Vec::as_slice).unwrap_or_default();
        let optional: Vec<&str> = steps.iter().filter(|s| s["optional"].as_bool() == Some(true)).map(|s| text(s, "id")).collect();
        println!("{}  {}  ({}단계)", text(sop, "id"), text(sop, "name"), steps.len());
        if !optional.is_empty() {
            println!("    뺄 수 있는 단계(--skip): {}", optional.join(", "));
        }
    }
    Ok(DONE)
}

async fn list_engines(local: &Local) -> Result<i32, String> {
    let boot = local.get("/api/bootstrap").await?;
    for engine in boot["engines"].as_array().into_iter().flatten() {
        let state = if engine["available"].as_bool() == Some(true) { "쓸 수 있음" } else { "쓸 수 없음" };
        println!("{}  {}  {state}", text(engine, "id"), text(engine, "name"));
        if engine["available"].as_bool() != Some(true) && !text(engine, "loginHint").is_empty() {
            println!("    {}", text(engine, "loginHint"));
        }
    }
    Ok(DONE)
}

async fn check_engine(local: &Local, id: &str, model: Option<String>) -> Result<i32, String> {
    let result = local.post(&format!("/api/engines/{id}/check"), json!({ "model": model })).await?;
    let ok = result["ok"].as_bool().unwrap_or(false);
    println!("{id}: {}", if ok { "정상" } else { "실패" });
    println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
    Ok(if ok { DONE } else { FAILED })
}

async fn remote(local: &Local, command: RemoteCommand) -> Result<i32, String> {
    // 임시 비밀번호는 표준 출력에 한 번만 적는다. 다른 곳에 남기지 않는다.
    let show_password = |reply: &Value, id: &str| {
        println!("{id} 의 임시 비밀번호(다시 볼 수 없습니다. 안전한 방법으로 전하세요):");
        println!("{}", text(reply, "password"));
    };
    match command {
        RemoteCommand::Overview => {
            let view = local.get("/api/remote").await?;
            if view["enabled"].as_bool() != Some(true) {
                println!("원격 접속: 꺼짐{}", view["error"].as_str().map(|e| format!(" ({e})")).unwrap_or_default());
                return Ok(DONE);
            }
            println!("원격 접속: 켜짐 · {}", text(&view, "mcpUrl"));
            println!("계정:");
            for account in view["accounts"].as_array().into_iter().flatten() {
                let mut marks = Vec::new();
                if account["disabled"].as_bool() == Some(true) {
                    marks.push("비활성");
                }
                if account["hasTotp"].as_bool() != Some(true) {
                    marks.push("OTP 미등록");
                }
                if account["mustChangePassword"].as_bool() == Some(true) {
                    marks.push("임시 비밀번호");
                }
                println!("  {}  {}  {}  {}  {}", text(account, "id"), text(account, "name"), text(account, "email"), text(account, "role"), marks.join(", "));
            }
            println!("연결:");
            for grant in view["grants"].as_array().into_iter().flatten() {
                println!("  {}  {}  {}", text(grant, "id"), text(grant, "accountId"), text(grant, "clientName"));
            }
        }
        RemoteCommand::Add { id, name, email, role } => {
            let reply = local.post("/api/remote/accounts", json!({ "id": id, "name": name, "email": email, "role": role })).await?;
            show_password(&reply, &id);
        }
        RemoteCommand::ResetPassword(id) => {
            let reply = local.post(&format!("/api/remote/accounts/{id}/password"), json!({})).await?;
            show_password(&reply, &id);
        }
        RemoteCommand::ResetTotp(id) => {
            local.post(&format!("/api/remote/accounts/{id}/totp"), json!({})).await?;
            println!("{id} 의 OTP 를 초기화했습니다. 다음 로그인에서 다시 등록합니다.");
        }
        RemoteCommand::SetDisabled(id, disabled) => {
            local.post(&format!("/api/remote/accounts/{id}/disabled"), json!({ "disabled": disabled })).await?;
            println!("{id}: {}", if disabled { "비활성으로 바꿨습니다(연결과 세션이 끊깁니다)" } else { "다시 쓸 수 있게 했습니다" });
        }
        RemoteCommand::Role(id, role) => {
            local.post(&format!("/api/remote/accounts/{id}/role"), json!({ "role": role })).await?;
            println!("{id}: 역할을 {role} (으)로 바꿨습니다.");
        }
        RemoteCommand::Revoke(id) => {
            local.post(&format!("/api/remote/grants/{id}/revoke"), json!({})).await?;
            println!("연결 {id} 을(를) 끊었습니다.");
        }
    }
    Ok(DONE)
}

/// 하위 명령 하나를 실행하고 종료 코드를 돌려준다. `Command::Serve` 는 여기서 다루지 않는다.
pub async fn execute(command: Command, cfg: AppConfig, port: u16) -> i32 {
    if command == Command::Help {
        print!("{HELP}");
        return DONE;
    }
    // 원격 계정과 세션은 떠 있는 서버가 들고 있다. 그 서버를 거쳐야 한다.
    let start = !matches!(command, Command::Remote(_));
    let local = match Local::connect(cfg, port, start).await {
        Ok(local) => local,
        Err(reason) => {
            eprintln!("{reason}");
            return USAGE;
        }
    };
    let result = match command {
        Command::Sops => list_sops(&local).await,
        Command::Engines => list_engines(&local).await,
        Command::EngineCheck { id, model } => check_engine(&local, &id, model).await,
        Command::Run(args) => run_sop(&local, args).await,
        Command::Remote(command) => remote(&local, command).await,
        Command::Serve | Command::Help => Ok(DONE),
    };
    local.finish().await;
    match result {
        Ok(code) => code,
        Err(reason) => {
            eprintln!("{reason}");
            FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn no_arguments_starts_the_server_as_before() {
        assert_eq!(parse(&[]), Ok(Command::Serve));
        assert_eq!(parse(&args("serve")), Ok(Command::Serve));
        assert_eq!(parse(&args("--help")), Ok(Command::Help));
        assert!(parse(&args("frobnicate")).unwrap_err().contains("frobnicate"));
    }

    #[test]
    fn run_reads_its_options_and_refuses_unknown_ones() {
        let parsed = parse(&args("run --sop app-delivery --goal @goal.md --engine claude --skip code-review,test-review --json")).unwrap();
        let Command::Run(run) = parsed else { panic!("{parsed:?}") };
        assert_eq!((run.sop.as_str(), run.goal.as_str(), run.engine.as_deref()), ("app-delivery", "@goal.md", Some("claude")));
        assert_eq!(run.skip, ["code-review", "test-review"]);
        assert!(run.json && run.repo.is_none() && run.harness.is_none());

        assert!(parse(&args("run --goal x")).unwrap_err().contains("--sop"));
        assert!(parse(&args("run --sop a")).unwrap_err().contains("--goal"));
        assert!(parse(&args("run --sop a --goal")).unwrap_err().contains("값이 필요"));
        assert!(parse(&args("run --sop a --goal x extra")).is_err());
    }

    /// 사람에게만 맡긴 일을 옵션으로 대신할 수 없다: 자동 승인 옵션과 커밋·push·삭제·되돌리기 명령이 없다.
    #[test]
    fn there_is_no_way_to_approve_commit_push_delete_or_restore_from_the_command_line() {
        for option in ["--yes", "--approve", "--auto-approve", "--force"] {
            let line = format!("run --sop a --goal x {option}");
            assert!(parse(&args(&line)).is_err(), "{option} 이(가) 받아들여졌다");
            let with_value = format!("run --sop a --goal x {option} true");
            assert!(parse(&args(&with_value)).unwrap_err().contains("모르는 옵션"), "{option}");
        }
        for command in ["commit", "push", "delete", "restore", "approve", "merge"] {
            assert!(parse(&args(command)).unwrap_err().contains("모르는 명령"), "{command}");
            assert!(parse(&args(&format!("run {command}"))).is_err(), "run {command}");
        }
        for word in ["--yes", "--approve", "commit", "push"] {
            assert!(!HELP.contains(word), "도움말에 {word} 이(가) 있다");
        }
        // 목표를 파일로 주는 법을 PowerShell 에서 그대로 따라 하면 명령이 실행되기 전에 오류가 난다. 도움말이 알려 준다.
        assert!(HELP.contains("--goal '@goal.md'") && HELP.contains("PowerShell"));
    }

    #[test]
    fn engine_and_remote_commands() {
        assert_eq!(parse(&args("engines")), Ok(Command::Engines));
        assert_eq!(parse(&args("engines check claude --model opus")), Ok(Command::EngineCheck { id: "claude".into(), model: Some("opus".into()) }));
        assert!(parse(&args("engines check")).is_err());
        assert_eq!(parse(&args("remote")), Ok(Command::Remote(RemoteCommand::Overview)));
        assert_eq!(
            parse(&args("remote add kim --name Kim --email kim@example.com --role member")),
            Ok(Command::Remote(RemoteCommand::Add { id: "kim".into(), name: "Kim".into(), email: "kim@example.com".into(), role: "member".into() }))
        );
        assert!(parse(&args("remote add kim --name Kim")).unwrap_err().contains("--email"));
        assert_eq!(parse(&args("remote disable kim")), Ok(Command::Remote(RemoteCommand::SetDisabled("kim".into(), true))));
        assert_eq!(parse(&args("remote enable kim")), Ok(Command::Remote(RemoteCommand::SetDisabled("kim".into(), false))));
        assert_eq!(parse(&args("remote role kim viewer")), Ok(Command::Remote(RemoteCommand::Role("kim".into(), "viewer".into()))));
        assert_eq!(parse(&args("remote revoke g1")), Ok(Command::Remote(RemoteCommand::Revoke("g1".into()))));
        assert!(parse(&args("remote delete kim")).unwrap_err().contains("모르는 명령"));
    }

    #[test]
    fn events_become_one_readable_line_each() {
        let line = |value: Value| describe(&value);
        assert_eq!(line(json!({ "type": "run.started", "sopId": "s", "provider": "simulated" })).unwrap(), "시작: s · 시뮬레이션 에이전트");
        assert_eq!(line(json!({ "type": "tool.command", "command": "node --test", "exitCode": 0 })).unwrap(), "  실행 node --test → 종료 코드 0");
        assert_eq!(line(json!({ "type": "agent.message", "role": "qa", "text": "첫 줄\n둘째 줄" })).unwrap(), "  [qa] 첫 줄");
        assert_eq!(line(json!({ "type": "run.failed", "reason": "완료 조건을 충족하지 못했습니다" })).unwrap(), "실패: 완료 조건을 충족하지 못했습니다");
        assert_eq!(line(json!({ "type": "engine.call" })), None);
    }
}
