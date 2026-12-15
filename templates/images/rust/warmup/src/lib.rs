//! 이미지를 만들 때 받아 둔 크레이트가 실제로 빌드되는지 확인하는 작은 코드. 이미지에는 남지 않는다.

use axum::{routing::get, Router};

pub fn app() -> Router {
    Router::new().route("/health", get(|| async { "ok" }))
}

pub fn add(a: i64, b: i64) -> i64 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn adds() {
        assert_eq!(add(2, 3), 5);
    }

    #[tokio::test]
    async fn health_answers_ok() {
        let response = app()
            .oneshot(axum::http::Request::builder().uri("/health").body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"ok");
    }
}
