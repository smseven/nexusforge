//! 서버를 품은 프로그램(데스크톱 앱, 웹 서버 실행 파일)이 쓰는 손잡이: 진행 중인 일 세기, 안전하게 끝내기, 알림 받기.

use std::sync::Arc;
use std::time::Duration;

use nexus_core::engine::Run;
use nexus_core::model::EventBody;
use nexus_core::sandbox;

use super::{run_busy, Shared};

/// 사람이 봐야 할 일
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: &'static str,
    /// 어느 실행인지: 목표나 첫 지시의 첫 줄
    pub body: String,
}

/// 알림을 받을 함수. 데스크톱 앱이 OS 알림을 띄우는 데 쓴다.
pub type Notifier = Arc<dyn Fn(Notice) + Send + Sync>;

/// 멈춰 달라고 한 실행이 멈추기를 기다리는 최대 시간
const STOP_WAIT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Control(pub(super) Shared);

impl Control {
    /// 진행 중인 SOP 실행과 지시를 처리하는 대화의 수
    pub fn active(&self) -> usize {
        let runs = self.0.runs.lock().unwrap().clone();
        runs.values().filter(|run| run_busy(&self.0, run)).count()
    }

    /// 원격 창구의 인증 서버. 열려 있지 않으면 None. 관리 화면과 시험이 계정·연결을 다루는 데 쓴다.
    pub fn remote_gate(&self) -> Option<authgate::Gate> {
        self.0.remote.as_ref().map(|remote| remote.gate.clone())
    }

    /// `shutdown` 이 불리면 끝나는 미래. 공개 리스너의 `with_graceful_shutdown` 에 넘긴다.
    pub fn closing(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut closing = self.0.closing.subscribe();
        async move {
            let _ = closing.wait_for(|closed| *closed).await;
        }
    }

    /// 공개 리스너를 닫고, 진행 중인 일을 멈추고 미리보기 서버와 띄워 둔 컨테이너를 정리한다.
    /// SOP 실행은 "멈춤"으로 남아 다음에 재개할 수 있다.
    pub async fn shutdown(&self) {
        // 원격 요청을 먼저 막는다. 그 뒤로는 원격에서 새 일을 시작하지 못한다.
        self.0.closing.send_replace(true);
        // 미리보기 서버(그 아래 프로세스나 컨테이너 포함)는 서버가 끝나도 남을 수 있다. 먼저 모두 끝낸다.
        let previews: Vec<_> = self.0.previews.lock().await.drain().map(|(_, server)| server).collect();
        for server in previews {
            server.stop().await;
        }
        let runs = self.0.runs.lock().unwrap().clone();
        let chats = self.0.chats.lock().unwrap().clone();
        for (id, run) in &runs {
            match chats.get(id) {
                Some(chat) => chat.stop(),
                None => {
                    run.request_stop();
                }
            }
        }
        let deadline = tokio::time::Instant::now() + STOP_WAIT;
        while self.active() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        sandbox::release_all().await;
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(79).collect::<String>())
    } else {
        line.to_string()
    }
}

/// 이 이벤트가 사람에게 알릴 일이면 그 제목. `chat` 은 대화형 개발인지다.
fn headline(body: &EventBody, chat: bool) -> Option<&'static str> {
    Some(match body {
        EventBody::ApprovalRequested { .. } => "승인이 필요합니다",
        EventBody::RunCompleted {} => "SOP 실행을 마쳤습니다",
        EventBody::RunFailed { .. } => "SOP 실행이 실패했습니다",
        EventBody::TurnFailed { .. } => "지시를 끝내지 못했습니다",
        EventBody::StepCompleted { .. } if chat => "에이전트가 답했습니다",
        _ => return None,
    })
}

/// 실행의 이벤트를 지켜보다 사람이 봐야 할 일을 알린다. 실행이 서버의 기억에서 사라지면 끝난다.
pub(super) fn watch(notifier: Notifier, run: &Arc<Run>) {
    let (past, mut rx) = run.subscribe();
    let chat = !past.iter().any(|e| matches!(e.body, EventBody::RunStarted { .. }))
        || past.iter().any(|e| matches!(e.body, EventBody::ChatContinued { .. }));
    let mut subject = String::new();
    let mut is_chat = chat;
    let mut turn_failed = false;
    let learn = move |body: &EventBody, subject: &mut String, is_chat: &mut bool| match body {
        EventBody::RunStarted { goal, .. } => {
            *subject = first_line(goal);
            *is_chat = false;
        }
        EventBody::ChatUser { text, .. } => *subject = first_line(text),
        EventBody::ChatContinued { .. } => *is_chat = true,
        _ => {}
    };
    for event in &past {
        learn(&event.body, &mut subject, &mut is_chat);
    }
    tokio::spawn(async move {
        loop {
            let event = match rx.recv().await {
                Ok(event) => event,
                // 놓친 이벤트가 있어도 그 뒤의 일은 알린다.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            };
            learn(&event.body, &mut subject, &mut is_chat);
            // 실패한 지시에는 `turn.failed` 와 `step.completed` 가 이어서 온다. 한 번만 알린다.
            let after_failure = std::mem::replace(&mut turn_failed, matches!(event.body, EventBody::TurnFailed { .. }));
            if matches!(event.body, EventBody::CheckpointSaved { .. } | EventBody::Handoff { .. }) {
                turn_failed = after_failure;
                continue;
            }
            if after_failure && matches!(event.body, EventBody::StepCompleted { .. }) {
                continue;
            }
            if let Some(title) = headline(&event.body, is_chat) {
                notifier(Notice { title, body: subject.clone() });
            }
        }
    });
}
