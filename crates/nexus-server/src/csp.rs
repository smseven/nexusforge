//! Studio 페이지에 붙이는 Content-Security-Policy.
//!
//! 로컬 API 는 파일을 쓰고 명령을 실행한다. Studio 페이지에 남의 스크립트가 끼어들면 그 API 를 그대로 부를 수 있으므로,
//! 페이지가 실행할 수 있는 스크립트를 서버가 내보내는 파일과, 그 페이지에 원래 들어 있던 인라인 스크립트(해시로 고정)로만
//! 묶는다. 데스크톱 앱의 창도 이 서버의 주소를 열므로 같은 정책을 받는다(앱 설정의 CSP 는 서버 주소의 페이지에 닿지 않는다).

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// 정책을 붙이려고 읽어 들이는 HTML 의 최대 크기. Studio 의 페이지는 수 KB 다.
const HTML_LIMIT: usize = 4 * 1024 * 1024;

/// `html` 에 들어 있는 인라인 스크립트(`src` 가 없는 `<script>`)의 본문들
fn inline_scripts(html: &str) -> Vec<&str> {
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = lower[at..].find("<script").map(|i| at + i) {
        let Some(tag_end) = lower[open..].find('>').map(|i| open + i) else { break };
        let Some(close) = lower[tag_end..].find("</script").map(|i| tag_end + i) else { break };
        let tag = &lower[open..tag_end];
        let body = &html[tag_end + 1..close];
        // `<script src=...>` 는 주소로 허용 여부가 정해진다. 본문이 있는 것만 해시로 허용한다.
        let external = tag.contains(" src=") || tag.contains("\tsrc=") || tag.contains("\nsrc=");
        if !external && !body.is_empty() {
            found.push(body);
        }
        at = close + "</script".len();
    }
    found
}

/// `html` 에 붙일 정책.
///
/// - 스크립트: 서버가 내보내는 파일과 이 페이지의 인라인 스크립트(해시)만. 끼워 넣은 스크립트, 인라인 이벤트 핸들러,
///   `eval` 은 실행되지 않는다.
/// - 연결(`fetch`, 이벤트 스트림): 이 서버만.
/// - 프레임: 이 서버와, 미리보기 탭이 띄우는 이 PC 의 미리보기 서버(127.0.0.1)만. 이 페이지를 다른 페이지의 프레임에
///   넣을 수는 없다.
/// - 스타일은 인라인을 허용한다: 화면 라이브러리가 요소에 직접 넣고, 설계 미리보기(스크립트를 끈 격리 프레임)의 문서가 쓴다.
pub(crate) fn policy_for(html: &str) -> String {
    let hashes: Vec<String> = inline_scripts(html)
        .into_iter()
        .map(|body| format!(" 'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(body.as_bytes()))))
        .collect();
    format!(
        "default-src 'self'; script-src 'self'{}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
connect-src 'self'; frame-src 'self' http://127.0.0.1:* http://localhost:*; object-src 'none'; base-uri 'none'; form-action 'self'; \
frame-ancestors 'none'",
        hashes.concat()
    )
}

/// 정적 파일 응답이 HTML 문서면 정책 헤더를 붙인다. 다른 파일(스크립트, 스타일, 글꼴)은 그대로 둔다.
pub(crate) async fn add_policy(response: Response) -> Response {
    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"));
    // 본문 전체가 있어야 해시를 낼 수 있다. 본문이 없는 응답(304)과 일부만 담은 응답은 손대지 않는다.
    if !html || response.status() != StatusCode::OK {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, HTML_LIMIT).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response_plain();
    };
    // 정책을 만들지 못하면 정책 없이 내보내지 않는다: 아무 스크립트도 허용하지 않는 정책으로 막는다.
    let policy = std::str::from_utf8(&bytes).map(policy_for).unwrap_or_else(|_| "default-src 'none'".into());
    let value = HeaderValue::from_str(&policy).unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"));
    parts.headers.insert(header::CONTENT_SECURITY_POLICY, value);
    parts.headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Response::from_parts(parts, Body::from(bytes))
}

trait PlainResponse {
    fn into_response_plain(self) -> Response;
}

impl PlainResponse for StatusCode {
    fn into_response_plain(self) -> Response {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = self;
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(body: &str) -> String {
        format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(body.as_bytes())))
    }

    #[test]
    fn inline_scripts_are_allowed_by_hash_and_nothing_else_inline() {
        let html = r#"<!doctype html><html><head><script>try{a()}catch(e){}</script>
<script src="/_next/static/chunks/a.js" async=""></script><SCRIPT id="_R_">self.x=1</SCRIPT><script></script></head>
<body><script>self.__next_f.push([1,"</div>"])</script></body></html>"#;
        assert_eq!(inline_scripts(html), ["try{a()}catch(e){}", "self.x=1", r#"self.__next_f.push([1,"</div>"])"#]);
        let policy = policy_for(html);
        for body in inline_scripts(html) {
            assert!(policy.contains(&hash(body)), "{body}: {policy}");
        }
        assert!(!policy.contains(&hash("alert(1)")));
        let script = policy.split(';').find(|d| d.trim_start().starts_with("script-src")).unwrap();
        assert!(!script.contains("unsafe-inline") && !script.contains("unsafe-eval") && !script.contains('*'), "{script}");
        for directive in ["default-src 'self'", "connect-src 'self'", "object-src 'none'", "base-uri 'none'", "frame-ancestors 'none'"] {
            assert!(policy.contains(directive), "{directive}: {policy}");
        }
    }

    #[test]
    fn a_page_without_inline_scripts_allows_only_files() {
        let policy = policy_for("<!doctype html><title>t</title>");
        assert!(policy.contains("script-src 'self';"), "{policy}");
        assert!(!policy.contains("sha256-"));
    }

    #[tokio::test]
    async fn only_whole_html_documents_get_the_policy() {
        let page = |status: StatusCode, kind: &str, body: &'static str| {
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = status;
            response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(kind).unwrap());
            response
        };
        let html = add_policy(page(StatusCode::OK, "text/html; charset=utf-8", "<script>self.x=1</script>")).await;
        let policy = html.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(policy.contains(&hash("self.x=1")), "{policy}");
        assert_eq!(axum::body::to_bytes(html.into_body(), 1024).await.unwrap(), "<script>self.x=1</script>");
        let script = add_policy(page(StatusCode::OK, "text/javascript", "self.x=1")).await;
        assert!(script.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
        let partial = add_policy(page(StatusCode::PARTIAL_CONTENT, "text/html", "<scr")).await;
        assert!(partial.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
    }
}
