//! 페이지에 보이는 글. 기본은 한국어이고, 앱이 [`crate::Config::texts`] 에서 필요한 것만 바꾼다.
//!
//! 글은 모두 일반 글이다. 페이지에 넣을 때 언제나 이스케이프하므로, 설정으로 페이지에 마크업을 끼워 넣을 수 없다.
//! 값이 들어갈 자리는 `{이름}` 으로 적는다(글마다 쓸 수 있는 이름이 정해져 있다). 강조 같은 마크업은 코드가 붙인다.

/// 페이지에 보이는 글 전체. `Texts { login_title: "Sign in".into(), ..Texts::default() }` 처럼 일부만 바꾼다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    /// `<html lang>` 에 적는 언어 코드
    pub lang: String,

    // 공통
    pub forbidden_title: String,
    pub forbidden_text: String,
    pub bad_request_title: String,
    pub bad_request_text: String,
    pub error_title: String,
    pub error_text: String,
    pub wait_title: String,
    /// 비밀번호를 확인할 자리가 나지 않았을 때
    pub hashing_busy_text: String,
    /// 한 주소의 로그인 시도가 한도를 넘었을 때
    pub too_many_text: String,
    pub try_later: String,
    pub logout: String,

    // 로그인
    pub login_title: String,
    pub label_id: String,
    pub label_password: String,
    pub next: String,
    pub login_stale: String,
    pub login_invalid: String,
    /// `{minutes}`: 남은 분, `{time}`: 풀리는 시각(UTC, HH:MM)
    pub locked: String,

    // OTP 코드
    pub totp_title: String,
    pub totp_prompt: String,
    pub label_code: String,
    pub sign_in: String,
    pub totp_invalid: String,

    // 계정
    pub account_title: String,
    pub setup_title: String,
    /// `{name}`: 이름, `{id}`: 아이디
    pub setup_greeting: String,
    pub label_name: String,
    pub label_email: String,
    pub label_role: String,
    pub password_heading: String,
    pub label_current_password: String,
    /// `{min}`: 최소 글자 수
    pub label_new_password: String,
    pub label_confirm_password: String,
    pub change_password: String,
    pub password_mismatch: String,
    pub current_password_wrong: String,
    /// `{min}`: 최소 글자 수
    pub password_too_short: String,
    pub password_failed: String,
    pub request_busy: String,
    pub enroll_heading: String,
    pub enroll_prompt: String,
    pub label_secret: String,
    pub label_uri: String,
    pub enroll: String,
    pub enroll_no_secret: String,
    pub enroll_code_wrong: String,
    pub totp_heading: String,
    pub totp_enrolled: String,

    // 인가와 동의
    pub authorize_bad_title: String,
    pub authorize_missing: String,
    pub authorize_unknown_client: String,
    pub authorize_bad_params: String,
    pub leave_title: String,
    /// `{link}`: 돌아갈 주소로 가는 링크([`Texts::leave_link`] 가 그 글이다)
    pub leave_text: String,
    pub leave_link: String,
    pub consent_title: String,
    pub unnamed_client: String,
    pub unverified: String,
    /// `{client}`: 클라이언트 이름과 "확인되지 않은 이름" 표시, `{account}`: 이름, `{id}`: 아이디, `{app}`: 앱 이름
    pub consent_request: String,
    /// `{destination}`: 허용하면 돌아갈 주소
    pub consent_notice: String,
    pub consent_heading: String,
    pub allow: String,
    pub deny: String,
}

impl Default for Texts {
    fn default() -> Self {
        let busy = "지금은 로그인 요청이 많아 처리하지 못했습니다. 잠시 뒤 다시 시도하세요.";
        Self {
            lang: "ko".into(),
            forbidden_title: "요청을 받을 수 없습니다".into(),
            forbidden_text: "보안 확인에 실패했습니다. 페이지를 새로 열고 다시 시도하세요.".into(),
            bad_request_title: "잘못된 요청".into(),
            bad_request_text: "요청을 읽지 못했습니다. 페이지를 새로 열고 다시 시도하세요.".into(),
            error_title: "오류".into(),
            error_text: "요청을 처리하지 못했습니다. 잠시 뒤 다시 시도하세요.".into(),
            wait_title: "잠시 기다리세요".into(),
            hashing_busy_text: busy.into(),
            too_many_text: "로그인 시도가 너무 많습니다. 1분 뒤 다시 시도하세요.".into(),
            try_later: "잠시 뒤 다시 시도하세요.".into(),
            logout: "로그아웃".into(),
            login_title: "로그인".into(),
            label_id: "아이디".into(),
            label_password: "비밀번호".into(),
            next: "다음".into(),
            login_stale: "로그인 화면이 오래되었습니다. 다시 로그인하세요.".into(),
            login_invalid: "아이디나 비밀번호가 맞지 않습니다.".into(),
            locked: "로그인 시도가 많아 계정이 잠겼습니다. 약 {minutes}분 뒤(UTC {time})에 다시 시도하세요.".into(),
            totp_title: "OTP 코드".into(),
            totp_prompt: "OTP 앱에 나온 6자리 코드를 적으세요.".into(),
            label_code: "코드".into(),
            sign_in: "로그인".into(),
            totp_invalid: "코드가 맞지 않습니다.".into(),
            account_title: "내 계정".into(),
            setup_title: "처음 설정".into(),
            setup_greeting: "{name}({id}) 님, 처음 쓰기 전에 설정을 마치세요.".into(),
            label_name: "이름".into(),
            label_email: "이메일".into(),
            label_role: "역할".into(),
            password_heading: "비밀번호 바꾸기".into(),
            label_current_password: "지금 비밀번호".into(),
            label_new_password: "새 비밀번호({min}자 이상)".into(),
            label_confirm_password: "새 비밀번호 확인".into(),
            change_password: "비밀번호 바꾸기".into(),
            password_mismatch: "새 비밀번호 두 칸이 같지 않습니다.".into(),
            current_password_wrong: "지금 비밀번호가 맞지 않습니다.".into(),
            password_too_short: "비밀번호를 바꾸지 못했습니다. {min}자 이상으로 정하세요.".into(),
            password_failed: "비밀번호를 바꾸지 못했습니다. 잠시 뒤 다시 시도하세요.".into(),
            request_busy: "지금은 요청이 많아 처리하지 못했습니다. 잠시 뒤 다시 시도하세요.".into(),
            enroll_heading: "OTP 등록".into(),
            enroll_prompt: "OTP 앱에 아래 비밀키를 직접 넣거나 주소를 여세요. 그다음 앱에 나온 6자리 코드를 적습니다.".into(),
            label_secret: "비밀키".into(),
            label_uri: "주소".into(),
            enroll: "등록".into(),
            enroll_no_secret: "등록할 비밀키가 없습니다. 아래 새 비밀키로 다시 등록하세요.".into(),
            enroll_code_wrong: "코드가 맞지 않습니다. 앱에 지금 나온 코드를 적으세요.".into(),
            totp_heading: "OTP".into(),
            totp_enrolled: "OTP 가 등록되어 있습니다. 다른 기기로 옮기려면 관리자에게 OTP 초기화를 요청하세요.".into(),
            authorize_bad_title: "잘못된 인가 요청".into(),
            authorize_missing: "client_id 와 redirect_uri 가 필요합니다.".into(),
            authorize_unknown_client: "등록되지 않은 클라이언트이거나 redirect 주소가 등록된 것과 다릅니다.".into(),
            authorize_bad_params: "인가 요청의 매개변수가 잘못되었거나 겹칩니다.".into(),
            leave_title: "앱으로 돌아가기".into(),
            leave_text: "앱으로 돌아갑니다. 넘어가지 않으면 {link}를 누르세요.".into(),
            leave_link: "여기".into(),
            consent_title: "접근 허용".into(),
            unnamed_client: "(이름 없음)".into(),
            unverified: "(확인되지 않은 이름)".into(),
            consent_request: "{client} 이(가) {account}({id}) 계정으로 {app} 에 접근하려고 합니다.".into(),
            consent_notice: "이름은 클라이언트가 스스로 적은 것입니다. 허용하면 {destination} 로 돌아갑니다. 이 주소를 알아보지 못하면 거부하세요.".into(),
            consent_heading: "허용할 권한".into(),
            allow: "허용".into(),
            deny: "거부".into(),
        }
    }
}

/// `template` 을 조각으로 나눈다: 글(true 가 아닌 쪽)과 `{이름}` 자리. 닫히지 않은 `{` 는 글로 둔다.
fn pieces(template: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|i| open + i) else { break };
        out.push((false, &rest[..open]));
        out.push((true, &rest[open + 1..close]));
        rest = &rest[close + 1..];
    }
    out.push((false, rest));
    out
}

/// `template` 의 `{이름}` 자리에 값을 넣은 일반 글. 모르는 이름은 적힌 그대로 둔다.
/// 결과는 일반 글이다. 페이지에 넣을 때는 부르는 쪽이 이스케이프한다.
pub(crate) fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    for (slot, piece) in pieces(template) {
        match values.iter().find(|(name, _)| slot && *name == piece) {
            Some((_, value)) => out.push_str(value),
            None if slot => out.extend(["{", piece, "}"]),
            None => out.push_str(piece),
        }
    }
    out
}

/// `template` 의 글은 이스케이프하고 `{이름}` 자리에는 HTML 조각을 그대로 넣는다. 조각은 부르는 쪽이 만든 것이다
/// (그 안에 넣은 값은 부르는 쪽이 이스케이프한다). 모르는 이름은 글로 보고 이스케이프한다.
pub(crate) fn fill_html(template: &str, fragments: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    for (slot, piece) in pieces(template) {
        match fragments.iter().find(|(name, _)| slot && *name == piece) {
            Some((_, html)) => out.push_str(html),
            None if slot => out.push_str(&crate::pages::escape(&format!("{{{piece}}}"))),
            None => out.push_str(&crate::pages::escape(piece)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_into_named_places_and_unknown_names_stay_as_written() {
        assert_eq!(fill("약 {minutes}분 뒤({time})", &[("minutes", "5"), ("time", "09:30")]), "약 5분 뒤(09:30)");
        assert_eq!(fill("{who} 님 {unknown} {", &[("who", "Kim")]), "Kim 님 {unknown} {");
        // 넣은 값 안의 `{이름}` 은 다시 바꾸지 않는다.
        assert_eq!(fill("{a}{b}", &[("a", "{b}"), ("b", "x")]), "{b}x");
    }

    /// 앱이 준 글에 마크업을 적어도 글로만 보인다. 코드가 만든 조각만 그대로 들어간다.
    #[test]
    fn configured_text_is_always_escaped_and_only_code_made_fragments_are_markup() {
        let html = fill_html("<b>허용</b>하면 {destination} 로 & {other}", &[("destination", "<strong>https://a.example</strong>")]);
        assert_eq!(html, "&lt;b&gt;허용&lt;/b&gt;하면 <strong>https://a.example</strong> 로 &amp; {other}");
    }

    #[test]
    fn every_default_text_is_filled_in() {
        let texts = Texts::default();
        let debug = format!("{texts:?}");
        assert!(!debug.contains(": \"\""), "빈 글이 있다: {debug}");
        assert_eq!(texts.lang, "ko");
    }
}
