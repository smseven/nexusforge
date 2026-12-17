//! 해시 자리 가운데 하나는 관리 함수(동기 호출)의 몫이다. 네트워크 요청이 자리를 모두 쥐고 있어도 계정 추가와
//! 비밀번호 초기화는 그 자리로 금방 끝나고, 동시에 부른 관리 함수들은 tokio 런타임 없이 차례로 모두 끝난다.
//! 해시 자리는 프로세스에 하나이므로, 다른 시험과 섞이지 않게 이 파일에 시험을 하나만 둔다.

use std::sync::Arc;
use std::time::{Duration, Instant};

use authgate::accounts::{HashSlot, HASH_SLOTS, HASH_WAIT};
use authgate::secret::SystemClock;
use authgate::store::FileStore;
use authgate::{Config, Gate};

#[tokio::test]
async fn admin_calls_finish_while_network_requests_hold_every_slot_they_can_get() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::new(dir.path()).unwrap());
    let config = Config {
        app_name: "데모".into(),
        public_url: "http://127.0.0.1:4788".into(),
        resource_path: "/mcp".into(),
        roles: vec![("member".into(), Vec::new())],
        ..Default::default()
    };
    let gate = Gate::open_with(config, store, Arc::new(SystemClock)).unwrap();

    // 네트워크 요청(로그인·비밀번호 변경 페이지)이 쓰는 자리를 잡을 수 있는 만큼 잡는다.
    let mut held = Vec::new();
    while held.len() <= HASH_SLOTS {
        let started = Instant::now();
        match HashSlot::acquire().await {
            Some(slot) => held.push(slot),
            None => {
                assert!(started.elapsed() >= HASH_WAIT, "자리가 없으면 정해진 시간만큼 기다린다");
                break;
            }
        }
    }
    assert!(held.len() < HASH_SLOTS, "네트워크 요청이 관리 함수의 자리까지 잡았다({}개)", held.len());

    // 관리 함수는 tokio 런타임이 없는 스레드에서도 남은 자리로 끝난다. 여럿을 동시에 불러도 모두 끝난다.
    let (tx, rx) = std::sync::mpsc::channel();
    let names = ["kim", "lee", "park", "choi"];
    for id in names {
        let (gate, tx) = (gate.clone(), tx.clone());
        std::thread::spawn(move || {
            let added = gate.admin().add_account(id, "이름", &format!("{id}@h.example"), "member");
            let reset = added.and_then(|_| gate.admin().reset_password(id));
            tx.send((id, reset.map(|password| password.len()))).unwrap();
        });
    }
    drop(tx);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut done = Vec::new();
    while done.len() < names.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        let (id, result) = rx.recv_timeout(left).expect("관리 함수가 자리를 얻지 못하고 기다리기만 했다");
        assert!(result.is_ok(), "{id}: {result:?}");
        done.push(id);
    }
    drop(held);
}
