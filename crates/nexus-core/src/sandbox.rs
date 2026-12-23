//! 실행 샌드박스. 에이전트의 명령과 검증 훅은 모두 여기를 거쳐 실행된다.
//! `runtime = "docker"` 면 작업공간만 마운트한 컨테이너 안에서, `"host"` 면 호스트 프로세스로 실행한다.
//!
//! 컨테이너는 작업공간마다 하나를 띄워 두고 다시 쓴다(`sandbox.reuse_container`). 격리 옵션은 명령마다 새로 띄울 때와 같고,
//! 명령이 끝날 때마다 남은 프로세스를 끝내고 임시 폴더를 비워 다음 명령에 아무것도 넘어가지 않게 한다.
//! 검증이 끝난 뒤에 파일을 바꾸는 백그라운드 프로세스를 남길 수 없어야 하네스의 판정을 믿을 수 있다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::Command;

use crate::config::{HarnessConfig, Preview, Runtime};
use crate::hooks::{read_capped, run_shell, CommandOutput, OUTPUT_LIMIT};

/// 컨테이너 안에서 작업공간이 보이는 경로
pub const CONTAINER_WORKSPACE: &str = "/workspace";

fn docker() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new("docker");
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// 진단 메시지에서 걷어낼 작업공간 경로. 컨테이너에서는 `/workspace`.
pub fn workspace_prefix<'a>(cfg: &HarnessConfig, workspace: &'a Path) -> &'a Path {
    match cfg.sandbox.runtime {
        Runtime::Docker => Path::new(CONTAINER_WORKSPACE),
        Runtime::Host => workspace,
    }
}

/// 명령 하나만 실행하고 사라지는 컨테이너의 인자
fn docker_args(cfg: &HarnessConfig, name: &str, workspace: &Path, command: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["run".into(), "--rm".into()];
    args.extend(isolation_args(cfg, name, workspace));
    args.extend(["sh".to_string(), "-c".to_string(), command.to_string()]);
    args
}

/// 컨테이너의 격리 인자와 이미지. 작업공간 외에는 아무것도 마운트하지 않고, 권한과 자원을 최소로 준다.
/// 명령마다 띄우는 컨테이너와 다시 쓰는 컨테이너가 같은 인자를 쓴다.
fn isolation_args(cfg: &HarnessConfig, name: &str, workspace: &Path) -> Vec<String> {
    let sb = &cfg.sandbox;
    let mut args: Vec<String> = [
        "--pull",
        "never",
        "--name",
        name,
        "--network",
        &sb.network,
        "--memory",
        &format!("{}m", sb.memory_mb),
        "--cpus",
        &sb.cpus.to_string(),
        "--pids-limit",
        "256",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--read-only",
        "--tmpfs",
        "/tmp:rw,size=256m",
        "-e",
        "HOME=/tmp",
        "-w",
        CONTAINER_WORKSPACE,
        "-v",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(format!("{}:{}", workspace.to_string_lossy(), CONTAINER_WORKSPACE));
    args.extend(user_args(workspace));
    args.push(sb.image.clone());
    args
}

/// 컨테이너를 띄울 사용자. Linux 처럼 마운트한 폴더의 권한을 그대로 따르는 곳에서는, 권한을 모두 버린(`--cap-drop ALL`)
/// root 가 다른 사용자 소유인 작업 폴더에 쓰지 못한다. 그래서 작업 폴더의 주인으로 띄운다.
/// Windows 의 Docker Desktop 은 마운트한 폴더의 주인을 따지지 않으므로 붙이지 않는다.
fn user_args(workspace: &Path) -> Vec<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let Ok(meta) = std::fs::metadata(workspace) {
            return vec!["--user".into(), format!("{}:{}", meta.uid(), meta.gid())];
        }
    }
    let _ = workspace;
    Vec::new()
}

/// 다시 쓰는 컨테이너가 명령 없이 버티는 최소 시간(분). 서버가 정리하지 못하고 꺼져도 컨테이너가 스스로 사라진다.
const IDLE_MINUTES: u64 = 10;
/// 컨테이너를 띄우거나 정리하는 명령을 기다리는 시간
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);

/// 띄워 둔 컨테이너 하나
struct Warm {
    name: String,
    /// 띄울 때의 격리 인자(이름 제외). 하네스가 바뀌면 다시 쓰지 않는다.
    shape: Vec<String>,
}

/// 작업공간 → 쉬고 있는 컨테이너. 명령을 실행하는 동안에는 꺼내 두므로, 두 명령이 한 컨테이너를 함께 쓰지 않는다.
static WARM: LazyLock<Mutex<HashMap<PathBuf, Warm>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn warm_pool() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Warm>> {
    WARM.lock().unwrap_or_else(|e| e.into_inner())
}

/// 정해진 인자로 docker 를 부르고 (종료 코드, 출력)을 돌려준다. 시간을 넘기면 None.
async fn docker_control(args: &[&str]) -> Option<(Option<i32>, String)> {
    let run = docker().args(args).stdin(Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(CONTROL_TIMEOUT, run).await.ok()?.ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Some((out.status.code(), text))
}

async fn discard(name: &str) {
    let _ = docker_control(&["rm", "-f", name]).await;
}

/// 작업공간의 컨테이너를 정리한다. 실행이 끝났거나 지울 때 부른다. 없으면 아무것도 하지 않는다.
pub async fn release(workspace: &Path) {
    let warm = warm_pool().remove(workspace);
    if let Some(warm) = warm {
        discard(&warm.name).await;
    }
}

/// 쉬고 있는 컨테이너를 모두 정리한다. 서버를 끄거나 이미지를 다시 만든 뒤에 부른다.
pub async fn release_all() {
    let all: Vec<Warm> = warm_pool().drain().map(|(_, warm)| warm).collect();
    for warm in all {
        discard(&warm.name).await;
    }
}

/// 컨테이너의 첫 프로세스. 마지막 명령 뒤 `minutes` 분이 지나면 스스로 끝난다.
fn idle_script(minutes: u64) -> String {
    format!("touch /tmp/.nexus-alive; while [ -n \"$(find /tmp/.nexus-alive -mmin -{minutes} 2>/dev/null)\" ]; do sleep 15; done")
}

async fn start_warm(cfg: &HarnessConfig, workspace: &Path) -> Result<Warm, CommandOutput> {
    let started = Instant::now();
    let name = format!("nexus-warm-{}", uuid::Uuid::new_v4().simple());
    // 가장 긴 명령이 도는 동안에도 사라지지 않게 제한 시간보다 길게 버틴다.
    let idle = IDLE_MINUTES.max(cfg.sandbox.timeout_ms / 60_000 + 2);
    let mut args: Vec<String> = vec!["run".into(), "-d".into(), "--rm".into()];
    args.extend(isolation_args(cfg, &name, workspace));
    args.extend(["sh".to_string(), "-c".to_string(), idle_script(idle)]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let guard = ContainerGuard::new(name.clone());
    let mut last = String::from("Docker 가 응답하지 않습니다");
    for attempt in 0..3 {
        match docker_control(&refs).await {
            Some((Some(0), _)) => {
                guard.finished();
                return Ok(Warm { name, shape: shape_of(cfg, workspace) });
            }
            Some((_, text)) => last = text,
            None => break,
        }
        // Docker Desktop 이 바쁠 때 있는 이미지를 "없다"고 하는 일이 있어, 그 경우만 다시 시도한다.
        if attempt == 2 || !last.to_lowercase().contains("no such image") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    Err(CommandOutput {
        exit_code: Some(125),
        output: format!("샌드박스 컨테이너를 시작하지 못했습니다.\n{}", last.trim()),
        duration_ms: started.elapsed().as_millis() as u64,
        timed_out: false,
    })
}

fn shape_of(cfg: &HarnessConfig, workspace: &Path) -> Vec<String> {
    isolation_args(cfg, "", workspace)
}

/// 명령이 남긴 프로세스를 모두 끝내고 임시 폴더를 비운다. `kill -9 -1` 은 첫 프로세스와 자신을 빼고 모두에게 간다.
/// 생존 표시는 지우지 않는다. `sleep` 이 끝난 첫 프로세스가 바로 표시를 확인하므로, 잠깐이라도 없으면 컨테이너가 스스로 끝난다.
const RESET: &str = "touch /tmp/.nexus-alive && { kill -9 -1 2>/dev/null; find /tmp /dev/shm -mindepth 1 ! -path /tmp/.nexus-alive -delete; }";

/// 이미지에 시작 스크립트(`nexus-entry`: 빌드 캐시 폴더 표시)가 있으면 그것을 거친다. `docker exec` 는 시작 스크립트를 부르지 않는다.
const ENTRY: &str = "if [ -x /usr/local/bin/nexus-entry ]; then exec /usr/local/bin/nexus-entry sh -c \"$1\"; else exec sh -c \"$1\"; fi";

async fn run_warm(cfg: &HarnessConfig, command: &str, workspace: &Path) -> CommandOutput {
    let mut retried = false;
    loop {
        let idle = warm_pool().remove(workspace);
        let warm = match idle {
            Some(warm) if warm.shape == shape_of(cfg, workspace) => warm,
            other => {
                if let Some(old) = other {
                    discard(&old.name).await;
                }
                match start_warm(cfg, workspace).await {
                    Ok(warm) => warm,
                    Err(failed) => return failed,
                }
            }
        };
        // 중단으로 이 future 가 버려지면 컨테이너째 끝낸다. `docker exec` 만 죽이면 안의 명령은 계속 돈다.
        let guard = ContainerGuard::new(warm.name.clone());
        let args = ["exec", "-w", CONTAINER_WORKSPACE, &warm.name, "sh", "-c", ENTRY, "sh", command].map(String::from);
        let (out, finished) = run_client(&args, cfg.sandbox.timeout_ms).await;
        if !finished {
            discard(&warm.name).await;
            guard.finished();
            return out;
        }
        let reset = docker_control(&["exec", &warm.name, "sh", "-c", RESET]).await;
        guard.finished();
        if reset.as_ref().is_some_and(|(code, _)| *code == Some(0)) {
            let replaced = warm_pool().insert(workspace.to_path_buf(), warm);
            if let Some(extra) = replaced {
                discard(&extra.name).await;
            }
            return out;
        }
        // 남은 프로세스를 정리하지 못한 컨테이너는 다시 쓰지 않는다.
        discard(&warm.name).await;
        // 쉬는 동안 사라진 컨테이너였으면 명령은 시작되지도 않았다. 새로 띄워 한 번만 다시 한다.
        if !never_started(&out) {
            return out;
        }
        if retried {
            // 띄워 두는 방식이 맞지 않는 이미지다(바로 끝나 버림). 명령마다 새로 띄운다.
            return run_docker(cfg, command, workspace).await;
        }
        retried = true;
    }
}

/// `docker exec` 가 명령을 시작하기 전에 컨테이너가 없다고 답했는지
fn never_started(out: &CommandOutput) -> bool {
    let text = out.output.trim();
    out.exit_code == Some(1)
        && text.lines().count() == 1
        && (text.contains("No such container") || (text.contains("container") && text.contains("is not running")))
}

async fn run_docker(cfg: &HarnessConfig, command: &str, workspace: &Path) -> CommandOutput {
    // Docker Desktop 이 바쁠 때 있는 이미지를 "없다"며 시작을 거부하는 일이 있어, 그 경우만 다시 시도한다.
    let mut out = run_docker_once(cfg, command, workspace).await;
    for _ in 0..2 {
        if out.exit_code != Some(125) || !out.output.to_lowercase().contains("no such image") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        out = run_docker_once(cfg, command, workspace).await;
    }
    out
}

/// 실행 중인 컨테이너를 기다리다 그만둘 때(중단으로 future 가 버려질 때) 컨테이너를 고아로 남기지 않는다.
struct ContainerGuard(Option<String>);

impl ContainerGuard {
    fn new(name: String) -> Self {
        Self(Some(name))
    }

    fn finished(mut self) {
        self.0 = None;
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if let Some(name) = self.0.take() {
            docker_blocking(&["kill", &name]);
        }
    }
}

/// 정리(`Drop`)에서 docker 클라이언트를 끝날 때까지 기다리는 최대 시간
const CLEANUP_LIMIT: Duration = Duration::from_secs(15);

/// 정리(`Drop`)에서 docker 클라이언트를 실행하고 끝나기를 기다린다. 컨테이너가 끝난 것을 확인한 뒤에 다음으로 넘어가게
/// 기다리되(끝내지 않은 컨테이너가 작업 폴더를 바꾸는 사이에 다음 일을 하지 않는다), Docker 가 답하지 않으면
/// [`CLEANUP_LIMIT`] 뒤에 클라이언트를 끝내고 돌아온다(스레드를 끝없이 붙잡지 않는다). 시간 안에 끝났으면 참.
fn docker_blocking(args: &[&str]) -> bool {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = std::process::Command::new("docker");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        c.creation_flags(0x0800_0000);
    }
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    wait_limited(c, CLEANUP_LIMIT)
}

/// `command` 를 실행하고 `limit` 안에 끝나기를 기다린다. 넘기면 그 프로세스를 끝내고 거짓을 돌려준다. 띄우지 못해도 거짓.
fn wait_limited(mut command: std::process::Command, limit: Duration) -> bool {
    let Ok(mut child) = command.spawn() else { return false };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// docker 클라이언트를 제한 시간 안에 실행한다. (결과, 시간 안에 끝났는지)
async fn run_client(args: &[String], timeout_ms: u64) -> (CommandOutput, bool) {
    let started = Instant::now();
    let elapsed = |s: Instant| s.elapsed().as_millis() as u64;
    let spawned = docker()
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let output = format!("Docker 를 실행하지 못했습니다: {e}");
            return (CommandOutput { exit_code: None, output, duration_ms: elapsed(started), timed_out: false }, true);
        }
    };
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let work = async {
        let (mut out, err, status) =
            tokio::join!(read_capped(stdout, OUTPUT_LIMIT), read_capped(stderr, OUTPUT_LIMIT), child.wait());
        out.extend_from_slice(&err);
        (status.ok().and_then(|s| s.code()), String::from_utf8_lossy(&out).into_owned())
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
        Ok((exit_code, output)) => (CommandOutput { exit_code, output, duration_ms: elapsed(started), timed_out: false }, true),
        Err(_) => {
            let output = format!("제한 시간 {timeout_ms}ms 를 넘겨 컨테이너를 종료했습니다");
            (CommandOutput { exit_code: None, output, duration_ms: elapsed(started), timed_out: true }, false)
        }
    }
}

async fn run_docker_once(cfg: &HarnessConfig, command: &str, workspace: &Path) -> CommandOutput {
    let name = format!("nexus-{}", uuid::Uuid::new_v4().simple());
    let guard = ContainerGuard::new(name.clone());
    let (mut out, finished) = run_client(&docker_args(cfg, &name, workspace, command), cfg.sandbox.timeout_ms).await;
    if !finished {
        let _ = docker().args(["kill", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
    } else if out.exit_code == Some(125) {
        // 125: 컨테이너를 시작조차 못 한 경우(데몬 꺼짐, 이미지 없음 등)
        out.output = format!("샌드박스 컨테이너를 시작하지 못했습니다.\n{}", out.output.trim());
    }
    guard.finished();
    out
}

/// `docker run` 에 그대로 넘기는 설정 값이 옵션으로 읽히지 않는지 확인한다.
/// `-` 로 시작하는 이미지 이름은 `--privileged` 같은 옵션을 끼워 넣을 수 있다.
fn check_docker_values(cfg: &HarnessConfig) -> Result<(), String> {
    for (label, value) in [("image", &cfg.sandbox.image), ("network", &cfg.sandbox.network)] {
        let bad = value.is_empty() || value.starts_with('-') || value.chars().any(|c| c.is_whitespace() || c.is_control());
        if bad {
            return Err(format!("sandbox.{label} 값 '{value}' 은(는) 쓸 수 없습니다"));
        }
    }
    // 컨테이너가 호스트의 네트워크·다른 컨테이너의 네트워크에 붙지 못하게 한다.
    let network = cfg.sandbox.network.to_lowercase();
    if network == "host" || network.starts_with("container:") {
        return Err(format!("sandbox.network = '{}' 는 격리를 깨므로 쓸 수 없습니다", cfg.sandbox.network));
    }
    Ok(())
}

/// 설정된 런타임으로 명령 하나를 실행한다. Docker 를 쓸 수 없어도 호스트로 넘어가지 않고 실패한다.
pub async fn exec(cfg: &HarnessConfig, command: &str, workspace: &Path) -> CommandOutput {
    match cfg.sandbox.runtime {
        Runtime::Docker => {
            if let Err(why) = check_docker_values(cfg) {
                return CommandOutput { exit_code: None, output: why, duration_ms: 0, timed_out: false };
            }
            if cfg.sandbox.reuse_container {
                run_warm(cfg, command, workspace).await
            } else {
                run_docker(cfg, command, workspace).await
            }
        }
        Runtime::Host => run_shell(command, workspace, cfg.sandbox.timeout_ms).await,
    }
}

/// 미리보기 명령의 `{port}`·`{host}` 를 채운다. 둘 다 하네스가 정한 값이라 셸 인자로 감싸지 않는다.
pub fn fill_preview(command: &str, port: u16, host: &str) -> String {
    command.replace("{port}", &port.to_string()).replace("{host}", host)
}

/// 미리보기 서버가 들을 주소. 컨테이너 안에서는 포트를 밖으로 내보내야 하므로 모든 주소에서 듣는다.
pub fn preview_host(cfg: &HarnessConfig) -> &'static str {
    match cfg.sandbox.runtime {
        Runtime::Docker => "0.0.0.0",
        Runtime::Host => "127.0.0.1",
    }
}

/// 미리보기 컨테이너 실행 인자. 작업공간만 마운트하고, 포트는 이 PC 의 127.0.0.1 에만 연다.
/// 제한 시간은 없다(사람이 멈추거나 실행을 지울 때까지 돈다).
fn docker_serve_args(cfg: &HarnessConfig, preview: &Preview, name: &str, workspace: &Path, port: u16) -> Vec<String> {
    let sb = &cfg.sandbox;
    let command = fill_preview(&preview.command, port, CONTAINER_HOST);
    let mut args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "--pull".into(),
        "never".into(),
        "--name".into(),
        name.into(),
        "--label".into(),
        PREVIEW_LABEL.into(),
        "--network".into(),
        preview.network.clone(),
        "-p".into(),
        format!("127.0.0.1:{port}:{port}"),
        "--memory".into(),
        format!("{}m", sb.memory_mb),
        "--cpus".into(),
        sb.cpus.to_string(),
        "--pids-limit".into(),
        "256".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "--read-only".into(),
        // 패키지 설치 캐시가 들어갈 만큼 둔다.
        "--tmpfs".into(),
        "/tmp:rw,size=1g".into(),
        "-e".into(),
        "HOME=/tmp".into(),
        "-e".into(),
        format!("PORT={port}"),
        "-e".into(),
        format!("HOST={CONTAINER_HOST}"),
        "-e".into(),
        "BROWSER=none".into(),
        "-w".into(),
        CONTAINER_WORKSPACE.into(),
        "-v".into(),
        format!("{}:{}", workspace.to_string_lossy(), CONTAINER_WORKSPACE),
    ];
    args.extend(user_args(workspace));
    args.extend([sb.image.clone(), "sh".into(), "-c".into(), command]);
    args
}

const CONTAINER_HOST: &str = "0.0.0.0";
/// 미리보기 컨테이너에 붙이는 표시. 남은 컨테이너를 사람이 docker ps --filter label=nexusforge.preview 로 찾을 수 있다.
const PREVIEW_LABEL: &str = "nexusforge.preview=1";

/// 사람이 띄운 미리보기 서버 프로세스. 버리면(drop) 그 아래 프로세스와 컨테이너까지 끝낸다.
pub struct Service {
    child: tokio::process::Child,
    pid: Option<u32>,
    container: Option<String>,
    #[cfg(windows)]
    _job: Option<job::Job>,
}

impl Service {
    /// 표준 출력과 오류. 한 번만 꺼낼 수 있다.
    pub fn take_output(&mut self) -> (Option<tokio::process::ChildStdout>, Option<tokio::process::ChildStderr>) {
        (self.child.stdout.take(), self.child.stderr.take())
    }

    /// 끝났으면 종료 코드(신호로 끝났으면 None)를 돌려준다. 아직 돌고 있으면 None.
    pub fn exited(&mut self) -> Option<Option<i32>> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }

    /// 프로세스와 그 아래 프로세스, 컨테이너까지 끝낸다.
    pub async fn stop(mut self) {
        if let Some(name) = self.container.take() {
            let _ = docker().args(["rm", "-f", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
        }
        crate::hooks::kill_tree(self.pid.take()).await;
        let _ = self.child.kill().await;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(name) = self.container.take() {
            docker_blocking(&["rm", "-f", &name]);
        }
        if let Some(pid) = self.pid.take() {
            crate::hooks::kill_tree_blocking(pid);
        }
    }
}

/// 미리보기 서버를 띄운다. 명령은 하네스의 `[preview] command` 뿐이며, 에이전트가 준 문자열은 쓰지 않는다.
/// `exec` 와 같은 런타임 규칙을 따른다: Docker 를 쓸 수 없어도 이 PC 에서 실행하는 것으로 넘어가지 않는다.
pub async fn serve(cfg: &HarnessConfig, workspace: &Path, port: u16) -> Result<Service, String> {
    let preview = cfg.preview.as_ref().filter(|p| !p.command.trim().is_empty()).ok_or("하네스에 미리보기 명령([preview] command)이 없습니다")?;
    let (mut command, container) = match cfg.sandbox.runtime {
        Runtime::Docker => {
            check_docker_values(cfg)?;
            let network = preview.network.to_lowercase();
            let bad = network.is_empty() || network.starts_with('-') || network.chars().any(|c| c.is_whitespace() || c.is_control());
            if bad || network == "host" || network == "none" || network.starts_with("container:") {
                return Err(format!(
                    "preview.network = '{}' 는 쓸 수 없습니다. 미리보기 컨테이너는 포트를 열어야 하므로 격리된 네트워크(예: bridge)가 필요합니다",
                    preview.network
                ));
            }
            // 이 실행의 미리보기 컨테이너가 남아 있으면 먼저 지운다(서버가 갑자기 끝났던 경우).
            let name = format!("nexus-preview-{}", container_suffix(workspace));
            let _ = docker().args(["rm", "-f", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
            let mut c = docker();
            c.args(docker_serve_args(cfg, preview, &name, workspace, port));
            (c, Some(name))
        }
        Runtime::Host => {
            let host = preview_host(cfg);
            let mut c = crate::hooks::shell(&fill_preview(&preview.command, port, host));
            crate::hooks::own_group(&mut c);
            c.current_dir(workspace).env("PORT", port.to_string()).env("HOST", host).env("BROWSER", "none");
            (c, None)
        }
    };
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| match container {
            Some(_) => format!("Docker 를 실행하지 못했습니다: {e}"),
            None => format!("미리보기 명령을 시작하지 못했습니다: {e}"),
        })?;
    let pid = child.id();
    #[cfg(windows)]
    let _job = job::Job::contain(&child);
    Ok(Service {
        child,
        pid,
        container,
        #[cfg(windows)]
        _job,
    })
}

/// 작업공간 경로에서 컨테이너 이름에 붙일 짧은 식별자를 만든다(실행마다 다르고, 같은 실행이면 같다).
fn container_suffix(workspace: &Path) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(workspace.to_string_lossy().as_bytes());
    hex::encode(&digest[..6])
}

#[cfg(windows)]
mod job {
    //! Windows 작업 객체. 핸들이 닫히면(서버가 어떻게 끝나든) 안에 든 프로세스가 모두 끝난다.
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Job(HANDLE);

    // 핸들은 프로세스 전역 값이라 다른 스레드에서 닫아도 된다.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub fn contain(child: &tokio::process::Child) -> Option<Self> {
            let process = child.raw_handle()?;
            // SAFETY: 널 인자로 이름 없는 작업 객체를 만들고, 만든 핸들만 쓴다.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Job(handle);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 || AssignProcessToJobObject(handle, process as HANDLE) == 0 {
                    return None;
                }
                Some(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: contain 에서 만든 핸들을 한 번만 닫는다.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SandboxStatus {
    pub runtime: Runtime,
    pub image: String,
    pub network: String,
    /// 지금 바로 명령을 실행할 수 있는지
    pub ready: bool,
    /// 준비되지 않은 이유: "daemon"(Docker 꺼짐/미설치) 또는 "image"(이미지 없음)
    pub problem: Option<String>,
    pub detail: String,
}

/// 샌드박스를 쓸 수 있는 상태인지 확인한다.
pub async fn status(cfg: &HarnessConfig) -> SandboxStatus {
    let sb = &cfg.sandbox;
    let base = |ready: bool, problem: Option<&str>, detail: String| SandboxStatus {
        runtime: sb.runtime,
        image: sb.image.clone(),
        network: sb.network.clone(),
        ready,
        problem: problem.map(String::from),
        detail,
    };
    if sb.runtime == Runtime::Host {
        return base(true, None, "명령을 이 PC 에서 직접 실행합니다. 컨테이너 격리가 없습니다.".into());
    }
    if let Err(why) = check_docker_values(cfg) {
        return base(false, Some("config"), why);
    }
    let ready = || {
        base(
            true,
            None,
            format!(
                "작업 폴더만 마운트한 컨테이너에서 실행합니다. 네트워크: {}, 메모리 {}MB, CPU {}.",
                sb.network, sb.memory_mb, sb.cpus
            ),
        )
    };
    // Docker Desktop 이 바쁠 때 있는 이미지를 "없다"고 답하는 일이 있어, 없다는 답은 몇 번 더 확인한다.
    const ATTEMPTS: u32 = 10;
    for attempt in 1..=ATTEMPTS {
        let probe = docker().args(["image", "inspect", "--format", "{{.Id}}", &sb.image]).stdin(Stdio::null()).output();
        match tokio::time::timeout(Duration::from_secs(15), probe).await {
            Ok(Ok(out)) if out.status.success() => return ready(),
            Ok(Ok(out)) => {
                let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
                if !err.contains("no such image") {
                    return base(false, Some("daemon"), "Docker 에 연결할 수 없습니다. Docker Desktop 이 실행 중인지 확인하세요.".into());
                }
                if attempt < ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                }
            }
            Ok(Err(_)) => return base(false, Some("daemon"), "docker 명령을 찾을 수 없습니다. Docker 를 설치하세요.".into()),
            Err(_) => return base(false, Some("daemon"), "Docker 가 응답하지 않습니다.".into()),
        }
    }
    // inspect 가 계속 "없다"고 해도 이미지 목록에는 보이는 일이 있어, 없다고 판정하기 전에 목록과 대조한다.
    let list = docker().args(["image", "ls", "--format", "{{.Repository}}:{{.Tag}}"]).stdin(Stdio::null()).output();
    if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(15), list).await {
        if out.status.success() && image_listed(&String::from_utf8_lossy(&out.stdout), &sb.image) {
            return ready();
        }
    }
    base(false, Some("image"), format!("이미지 '{}' 이(가) 이 PC 에 없습니다. 받아야 실행할 수 있습니다.", sb.image))
}

/// `docker image ls` 의 `저장소:태그` 목록에 이 이미지가 있는지. 태그를 생략한 이름은 `latest` 로 본다.
fn image_listed(list: &str, image: &str) -> bool {
    fn normalize(name: &str) -> String {
        let name = name.trim();
        let name = name.strip_prefix("docker.io/").unwrap_or(name);
        let name = name.strip_prefix("library/").unwrap_or(name);
        // 마지막 '/' 뒤에 ':' 이 없으면 태그가 없는 이름이다(레지스트리 포트의 ':' 과 구분).
        let last = name.rsplit('/').next().unwrap_or(name);
        if last.contains(':') {
            name.to_string()
        } else {
            format!("{name}:latest")
        }
    }
    // 다이제스트로 고정한 이미지는 이름 목록으로 확인할 수 없다.
    if image.contains('@') {
        return false;
    }
    let wanted = normalize(image);
    list.lines().any(|line| normalize(line) == wanted)
}

/// 샌드박스 이미지를 받는다. 성공하면 Ok, 실패하면 Docker 가 낸 메시지.
pub async fn pull_image(cfg: &HarnessConfig) -> Result<(), String> {
    check_docker_values(cfg)?;
    let out = docker()
        .args(["pull", &cfg.sandbox.image])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("docker 를 실행하지 못했습니다: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 정리에서 기다리는 명령이 끝나지 않으면 제한 시간 뒤에 그 프로세스를 끝내고 돌아온다. 금방 끝나는 명령은 참이다.
    #[test]
    fn cleanup_waits_only_up_to_the_limit() {
        let quiet = |program: &str, args: &[&str]| {
            let mut c = std::process::Command::new(program);
            c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            c
        };
        let (slow, quick) = if cfg!(windows) {
            (quiet("ping", &["-n", "30", "127.0.0.1"]), quiet("cmd", &["/C", "exit", "0"]))
        } else {
            (quiet("sleep", &["30"]), quiet("true", &[]))
        };
        let started = Instant::now();
        assert!(!wait_limited(slow, Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(wait_limited(quick, Duration::from_secs(10)));
        assert!(!wait_limited(quiet("no-such-program-for-this-test", &[]), Duration::from_secs(1)));
    }

    #[test]
    fn docker_args_mount_only_the_workspace_and_drop_privileges() {
        let cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\nimage = 'node:24-alpine'\nmemory_mb = 512\n").unwrap();
        let args = docker_args(&cfg, "nexus-x", Path::new("D:/ws"), "node --test");
        let joined = args.join(" ");
        assert!(joined.contains("--network none"));
        assert!(joined.contains("--memory 512m"));
        assert!(joined.contains("--cap-drop ALL") && joined.contains("no-new-privileges") && joined.contains("--read-only"));
        assert!(joined.contains("--pull never"));
        assert_eq!(args.iter().filter(|a| *a == "-v").count(), 1, "마운트는 작업공간 하나뿐이어야 한다");
        assert!(joined.contains("-v D:/ws:/workspace node:24-alpine sh -c node --test"));
        // 명령은 셸 문자열 하나로 전달된다(인자로 쪼개지지 않는다).
        assert_eq!(args.last().unwrap(), "node --test");
    }

    #[test]
    fn a_reused_container_gets_the_same_isolation_as_a_one_shot_one() {
        let cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\nmemory_mb = 512\n").unwrap();
        let shared = isolation_args(&cfg, "n", Path::new("D:/ws"));
        let once = docker_args(&cfg, "n", Path::new("D:/ws"), "node -v");
        assert_eq!(once[2..2 + shared.len()], shared[..]);
        let mut other = cfg.clone();
        other.sandbox.network = "bridge".into();
        assert_ne!(shape_of(&cfg, Path::new("D:/ws")), shape_of(&other, Path::new("D:/ws")), "하네스가 바뀌면 다시 쓰지 않는다");
        // 기본값은 설정에 적지 않는다: 앞서 남긴 스냅샷의 해시가 그대로다.
        assert!(!serde_json::to_string(&cfg).unwrap().contains("reuse_container"));
        let off = HarnessConfig::parse("[sandbox]\nreuse_container = false\n").unwrap();
        assert!(!off.sandbox.reuse_container && serde_json::to_string(&off).unwrap().contains("reuse_container"));
    }

    /// 권한을 모두 버린 root 는 다른 사용자 소유인 작업 폴더에 쓰지 못한다. 컨테이너는 작업 폴더의 주인으로 뜬다.
    #[cfg(unix)]
    #[test]
    fn containers_run_as_the_owner_of_the_workspace() {
        use std::os::unix::fs::MetadataExt as _;
        let ws = std::env::temp_dir().join(format!("nexusforge-sandbox-user-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        let meta = std::fs::metadata(&ws).unwrap();
        let user = format!("--user {}:{}", meta.uid(), meta.gid());
        let cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\n[preview]\ncommand = 'npm start'\n").unwrap();
        let once = docker_args(&cfg, "n", &ws, "node -v").join(" ");
        assert!(once.contains(&format!("{user} {}", cfg.sandbox.image)), "{once}");
        assert!(shape_of(&cfg, &ws).join(" ").contains(&user), "다시 쓰는 컨테이너도 같은 사용자로 뜬다");
        let preview = cfg.preview.clone().unwrap();
        let serve = docker_serve_args(&cfg, &preview, "p", &ws, 5123).join(" ");
        assert!(serve.contains(&format!("{user} {} sh -c npm start", cfg.sandbox.image)), "{serve}");
        let _ = std::fs::remove_dir(&ws);
    }

    #[test]
    fn only_a_missing_container_counts_as_never_started() {
        let out = |code: i32, text: &str| CommandOutput { exit_code: Some(code), output: text.into(), duration_ms: 0, timed_out: false };
        assert!(never_started(&out(1, "Error response from daemon: No such container: nexus-warm-x\n")));
        assert!(never_started(&out(1, "Error response from daemon: container abc is not running\n")));
        assert!(!never_started(&out(1, "tests failed\nNo such container\n")));
        assert!(!never_started(&out(0, "No such container")));
    }

    #[test]
    fn preview_container_publishes_only_to_localhost_and_mounts_only_the_workspace() {
        let cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\n[preview]\ncommand = 'npx next dev -p {port} -H {host}'\n").unwrap();
        let preview = cfg.preview.clone().unwrap();
        let args = docker_serve_args(&cfg, &preview, "nexus-preview-x", Path::new("D:/ws"), 5123);
        let joined = args.join(" ");
        assert!(joined.contains("-p 127.0.0.1:5123:5123"), "{joined}");
        assert!(joined.contains("--network bridge") && joined.contains("--cap-drop ALL") && joined.contains("--read-only"));
        assert_eq!(args.iter().filter(|a| *a == "-v").count(), 1, "마운트는 작업공간 하나뿐이어야 한다");
        assert_eq!(args.last().unwrap(), "npx next dev -p 5123 -H 0.0.0.0");
    }

    #[test]
    fn image_list_matches_only_the_same_repository_and_tag() {
        let list = "node:24-alpine\npostgres:16-alpine\nlocalhost:5000/tools/build:latest\n<none>:<none>\n";
        assert!(image_listed(list, "node:24-alpine"));
        assert!(image_listed(list, "docker.io/library/node:24-alpine"));
        assert!(image_listed(list, "localhost:5000/tools/build"));
        assert!(!image_listed(list, "node:24"));
        assert!(!image_listed(list, "node"));
        assert!(!image_listed(list, "alpine"));
        assert!(!image_listed(list, "node@sha256:abc"));
        assert!(!image_listed("", "node:24-alpine"));
    }

    #[tokio::test]
    async fn option_like_or_host_sharing_values_are_refused_before_docker_runs() {
        for (image, network) in [("--privileged", "none"), ("node:24", "--network=host"), ("node 24", "none"), ("node:24", "host"), ("node:24", "container:abc")] {
            let mut cfg = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\n").unwrap();
            cfg.sandbox.image = image.into();
            cfg.sandbox.network = network.into();
            let out = exec(&cfg, "node -v", Path::new(".")).await;
            assert!(out.exit_code.is_none() && out.output.contains("쓸 수 없습니다"), "{image} {network}: {}", out.output);
            let s = status(&cfg).await;
            assert!(!s.ready && s.detail.contains("쓸 수 없습니다"), "status {image} {network}: {}", s.detail);
            assert!(pull_image(&cfg).await.unwrap_err().contains("쓸 수 없습니다"), "pull {image} {network}");
        }
        let ok = HarnessConfig::parse("[sandbox]\nruntime = 'docker'\nimage = 'registry.local:5000/tools/node:24'\nnetwork = 'bridge'\n").unwrap();
        assert!(check_docker_values(&ok).is_ok());
    }

    #[test]
    fn a_missing_harness_file_does_not_mean_running_on_the_host() {
        let dir = std::env::temp_dir().join(format!("nexus-no-harness-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(HarnessConfig::load(&dir).unwrap().sandbox.runtime, Runtime::Docker);
    }

    #[tokio::test]
    async fn host_runtime_is_always_ready() {
        let s = status(&HarnessConfig::default()).await;
        assert!(s.ready && s.runtime == Runtime::Host);
    }
}
