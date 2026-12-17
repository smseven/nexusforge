//! 비밀번호 확인의 자리가 모두 찼을 때: 기다림은 정해진 시간으로 끝나고, 로그인은 503 쪽지로 끝난다.
//! 해시 자리는 프로세스에 하나이므로, 다른 시험과 섞이지 않게 이 파일에 시험을 하나만 둔다.

use std::sync::Arc;

use authgate::accounts::{HashSlot, HASH_WAIT, NETWORK_HASH_SLOTS};
use authgate::secret::SystemClock;
use authgate::store::FileStore;
use authgate::{Config, Gate};
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use tower::ServiceExt;

#[tokio::test]
async fn a_full_hashing_pool_answers_503_after_a_bounded_wait() {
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
    let router = gate.router();

    let page = router.clone().oneshot(Request::get("/login").body(Body::empty()).unwrap()).await.unwrap();
    let cookie = page.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let body = String::from_utf8(to_bytes(page.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    let csrf = body.split_once(r#"name="csrf" value=""#).unwrap().1.split_once('"').unwrap().0.to_string();

    let mut held = Vec::new();
    for _ in 0..NETWORK_HASH_SLOTS {
        held.push(HashSlot::acquire().await.expect("빈 자리"));
    }
    let form = serde_urlencoded::to_string([("csrf", csrf.as_str()), ("id", "kim"), ("password", "wrong password!!")]).unwrap();
    let request = Request::post("/login")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    let started = std::time::Instant::now();
    let reply = router.clone().oneshot(request).await.unwrap();
    let took = started.elapsed();
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(took >= HASH_WAIT && took < HASH_WAIT * 2, "{took:?}");
    let body = String::from_utf8(to_bytes(reply.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(body.contains("잠시 뒤 다시"), "{body}");
    drop(held);
}
