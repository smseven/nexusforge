//! 어느 axum 앱에나 붙일 수 있는 계정·OAuth 2.1 인증 서버.

pub mod accounts;
pub mod http;
mod limit;
pub mod oauth;
pub mod pages;
pub mod secret;
mod session;
pub mod store;
pub mod texts;

use std::path::PathBuf;

use anyhow::{bail, Result};

pub use http::{client_addr, Gate, Identity};
pub use pages::{escape, Session};
pub use texts::Texts;

/// 앱이 인증 서버를 붙일 때 주는 설정.
#[derive(Debug, Clone)]
pub struct Config {
    /// 페이지와 동의 화면에 보일 앱 이름.
    pub app_name: String,
    /// 앞단이 내주는 공개 주소. [`Config::validate`] 뒤에는 끝에 `/` 가 없다.
    pub public_url: String,
    /// 토큰의 대상(audience)이 되는 경로. 예: `/mcp`.
    pub resource_path: String,
    /// 계정·클라이언트·토큰 파일을 두는 폴더.
    pub data_dir: PathBuf,
    /// (스코프 이름, 동의 화면 설명).
    pub scopes: Vec<(String, String)>,
    /// (역할, 그 역할이 가질 수 있는 스코프).
    pub roles: Vec<(String, Vec<String>)>,
    /// 참일 때만 `X-Forwarded-For` 의 마지막 값을 접속 주소로 본다.
    pub trusted_proxy: bool,
    /// 액세스 토큰 수명(초).
    pub access_ttl: u64,
    /// 갱신 토큰 수명(초).
    pub refresh_ttl: u64,
    /// 브라우저 세션 수명(초).
    pub session_ttl: u64,
    /// 페이지에 쓸 스타일시트. 없으면 기본.
    pub stylesheet: Option<String>,
    /// 페이지에 보이는 글. 기본은 한국어이고 필요한 것만 바꾼다. 언제나 일반 글로 이스케이프해 넣는다.
    pub texts: Texts,
}

impl Default for Config {
    /// 수명만 채운다. 나머지는 빈 값이다.
    fn default() -> Self {
        Self {
            app_name: String::new(),
            public_url: String::new(),
            resource_path: String::new(),
            data_dir: PathBuf::new(),
            scopes: Vec::new(),
            roles: Vec::new(),
            trusted_proxy: false,
            access_ttl: 3600,
            refresh_ttl: 2_592_000,
            session_ttl: 28_800,
            stylesheet: None,
            texts: Texts::default(),
        }
    }
}

impl Config {
    /// 값을 확인하고 `public_url` 을 정규화한다: 끝의 `/` 를 떼고, 호스트를 소문자로 바꾸고,
    /// 스킴의 기본 포트(`https` 443, `http` 80)를 뗀다.
    ///
    /// `public_url` 은 경로 없는 `https://호스트[:포트]` 여야 한다. 시험용으로 호스트가
    /// `127.0.0.1`·`localhost` 일 때만 `http://` 를 받는다. 호스트가 비었거나 포트가 1~65535 의
    /// 숫자가 아니면 거절한다.
    pub fn validate(&mut self) -> Result<()> {
        let url = self.public_url.trim_end_matches('/');
        let Some((scheme, authority)) = url.split_once("://") else {
            bail!("public_url 은 https:// 로 시작해야 한다: {:?}", self.public_url);
        };
        if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ', '[', ']']) {
            bail!("public_url 에는 경로 없이 호스트만 적는다: {:?}", self.public_url);
        }
        let Some(authority) = normalized_authority(scheme, authority) else {
            bail!("public_url 의 호스트나 포트가 올바르지 않다: {:?}", self.public_url);
        };
        match scheme {
            "https" => {}
            "http" if is_loopback(&authority) => {}
            _ => bail!(
                "public_url 은 https:// 여야 한다(http:// 는 127.0.0.1, localhost 만): {:?}",
                self.public_url
            ),
        }
        self.public_url = format!("{scheme}://{authority}");

        let path_char = |c: char| c.is_ascii_alphanumeric() || "/-._~".contains(c);
        if !self.resource_path.starts_with('/') || !self.resource_path.chars().all(path_char) {
            bail!(
                "resource_path 는 / 로 시작하고 영문·숫자·`/-._~` 만 쓴다: {:?}",
                self.resource_path
            );
        }
        for (role, scopes) in &self.roles {
            for scope in scopes {
                if !self.scopes.iter().any(|(name, _)| name == scope) {
                    bail!("역할 {role:?} 가 scopes 에 없는 스코프 {scope:?} 를 가리킨다");
                }
            }
        }
        Ok(())
    }

    /// 토큰의 대상 주소: `public_url` + `resource_path`.
    pub fn resource(&self) -> String {
        format!("{}{}", self.public_url, self.resource_path)
    }

    /// `http://` 이고 호스트가 `127.0.0.1` 또는 `localhost` 인 시험용 주소인가.
    pub fn insecure(&self) -> bool {
        self.public_url
            .trim_end_matches('/')
            .strip_prefix("http://")
            .is_some_and(is_loopback)
    }
}

/// `호스트[:포트]` 를 비교할 수 있는 꼴로: 호스트는 소문자, 스킴의 기본 포트는 뗀다.
/// 호스트가 비었거나 영문·숫자·`.`·`-`·`_` 밖의 글자가 있거나, 포트가 1~65535 의 숫자가 아니면 `None`.
pub(crate) fn normalized_authority(scheme: &str, authority: &str) -> Option<String> {
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        return None;
    }
    let port = match port {
        None => None,
        Some(text) => {
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number: u16 = text.parse().ok().filter(|n| *n > 0)?;
            let default = match scheme {
                "https" => Some(443),
                "http" => Some(80),
                _ => None,
            };
            (Some(number) != default).then_some(number)
        }
    };
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// `호스트[:포트]` 의 호스트가 `127.0.0.1` 또는 `localhost` 인가.
fn is_loopback(authority: &str) -> bool {
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    };
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(public_url: &str) -> Config {
        Config {
            app_name: "Demo".into(),
            public_url: public_url.into(),
            resource_path: "/mcp".into(),
            scopes: vec![("demo:read".into(), "읽기".into())],
            roles: vec![("viewer".into(), vec!["demo:read".into()])],
            ..Default::default()
        }
    }

    fn error_of(public_url: &str) -> String {
        format!("{:#}", config(public_url).validate().unwrap_err())
    }

    #[test]
    fn validate_normalizes_and_rejects_bad_public_urls() {
        let mut c = config("https://h.example/");
        c.validate().unwrap();
        assert_eq!(c.public_url, "https://h.example");
        assert_eq!(c.resource(), "https://h.example/mcp");
        assert!(!c.insecure());

        for bad in ["https://h.example/forge", "http://h.example", "ftp://h", ""] {
            assert!(error_of(bad).contains("public_url"), "{bad:?} 를 받아들였다");
        }

        // 대문자 호스트와 기본 포트는 정규화하고, 빈 호스트·틀린 포트는 거절한다.
        for (given, want) in [
            ("https://Forge.Example.com", "https://forge.example.com"),
            ("https://forge.example.com:443/", "https://forge.example.com"),
            ("https://forge.example.com:8443", "https://forge.example.com:8443"),
            ("http://LOCALHOST:80", "http://localhost"),
            ("http://127.0.0.1:4788", "http://127.0.0.1:4788"),
        ] {
            let mut c = config(given);
            c.validate().unwrap();
            assert_eq!(c.public_url, want, "{given}");
        }
        for bad in [
            "https://:443",
            "https://h.example:abc",
            "https://h.example:",
            "https://h.example:0",
            "https://h.example:65536",
            "https://[::1]",
        ] {
            assert!(error_of(bad).contains("public_url"), "{bad:?} 를 받아들였다");
        }

        let mut local = config("http://127.0.0.1:4788");
        local.validate().unwrap();
        assert!(local.insecure());

        let mut bad_path = config("https://h.example");
        bad_path.resource_path = "mcp".into();
        assert!(bad_path.validate().is_err());

        let mut odd_path = config("https://h.example");
        odd_path.resource_path = "/{id}".into();
        assert!(odd_path.validate().is_err());

        let mut bad_role = config("https://h.example");
        bad_role.roles.push(("member".into(), vec!["demo:write".into()]));
        assert!(bad_role.validate().is_err());
    }
}
