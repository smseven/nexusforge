//! 엔진이 답하는 동안 "지금 어떤 행동을 적고 있는지" 읽어 낸다. 화면의 진행 표시에만 쓴다.
//!
//! 읽는 것은 행동의 종류와 대상(경로, 명령, 검색어, 이름)뿐이다. 파일 내용과 말(`content`, `text`, `find`, `replace`)은
//! 읽지 않고 건너뛴다. 여기서 본 것으로 행동을 실행하거나 무엇을 판정하지 않는다: 행동은 답이 다 온 뒤에 지금과 같은
//! 경로로 해석해 가드레일을 거쳐 실행한다.

use serde::Serialize;

/// 진행 표시에 싣는 대상(경로, 명령 등)의 최대 길이(문자)
pub const TARGET_CHARS: usize = 80;
/// 줄이 끝나지 않은 채 쌓아 두는 출력의 최대 크기. 줄 단위 출력이 아닌 엔진의 출력을 끝없이 쌓지 않는다.
const PENDING_LIMIT: usize = 1024 * 1024;

/// 지금 적고 있는 행동
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drafting {
    /// 지금까지 적기 시작한 행동의 수(지금 것 포함)
    pub actions: u32,
    /// 행동의 종류(`write`, `run` 등). 답에 적힌 그대로다.
    pub kind: String,
    /// 대상: 경로, 명령, 검색어, 이름 가운데 먼저 나온 것. 없으면 빈 글. [`TARGET_CHARS`] 에서 자른다.
    pub target: String,
}

/// 대상으로 읽는 열쇠
const TARGET_KEYS: [&str; 4] = ["path", "command", "query", "name"];

/// 끝나지 않은 답(JSON 글)을 앞에서부터 한 글자씩 훑는다. 받은 만큼만 보고, 지나간 글은 들고 있지 않는다.
///
/// 답은 `{"actions":[{...},{...}],"done":...}` 꼴이다. 맨 위 객체 안의 배열에 든 객체(깊이 3)를 행동으로 보고,
/// 그 객체의 바로 아래 열쇠만 읽는다. 문자열 안팎과 깊이를 따라가므로, 파일 내용에 `"type"` 이라는 글이 있어도 속지 않는다.
#[derive(Default)]
struct Scanner {
    started: bool,
    /// 지금 깊이. 맨 위 객체 안이 1.
    depth: u32,
    /// 깊이마다 객체인지(아니면 배열)
    objects: Vec<bool>,
    in_string: bool,
    escape: bool,
    /// `\u` 뒤에 남은 16진 자리 수와 지금까지의 값
    unicode: Option<(u8, u32)>,
    /// 행동 객체에서 `:` 뒤(값 자리)인지
    after_colon: bool,
    /// 지금 읽는 문자열을 어디에 담을지
    capture: Capture,
    key: String,
    actions: u32,
    kind: String,
    target: String,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Capture {
    /// 담지 않고 건너뛴다(내용, 말, 깊은 곳의 문자열)
    #[default]
    Skip,
    Key,
    Kind,
    Target,
}

impl Scanner {
    /// 행동 객체의 바로 아래인지: 맨 위 객체(1) → 배열(2) → 객체(3)
    fn in_action(&self) -> bool {
        self.depth == 3 && self.objects == [true, false, true]
    }

    fn feed(&mut self, text: &str) {
        for c in text.chars() {
            self.step(c);
        }
    }

    fn step(&mut self, c: char) {
        if self.in_string {
            return self.in_text(c);
        }
        match c {
            '{' | '[' => {
                // 답 앞에 다른 글이 붙어 있어도 첫 `{` 부터 읽는다.
                if !self.started {
                    if c != '{' {
                        return;
                    }
                    self.started = true;
                }
                self.depth += 1;
                self.objects.push(c == '{');
                if self.in_action() {
                    self.actions += 1;
                    self.kind.clear();
                    self.target.clear();
                    self.after_colon = false;
                }
            }
            '}' | ']' if self.started => {
                self.depth = self.depth.saturating_sub(1);
                self.objects.pop();
                if self.in_action() {
                    // 행동 안의 깊은 값(객체, 배열)이 끝났다. 다음은 열쇠다.
                    self.after_colon = false;
                }
            }
            '"' if self.started => {
                self.in_string = true;
                self.capture = match (self.in_action(), self.after_colon) {
                    (true, false) => {
                        self.key.clear();
                        Capture::Key
                    }
                    (true, true) if self.key == "type" => {
                        self.kind.clear();
                        Capture::Kind
                    }
                    (true, true) if self.target.is_empty() && TARGET_KEYS.contains(&self.key.as_str()) => Capture::Target,
                    _ => Capture::Skip,
                };
            }
            ':' if self.in_action() => self.after_colon = true,
            ',' if self.in_action() => self.after_colon = false,
            _ => {}
        }
    }

    fn in_text(&mut self, c: char) {
        if let Some((left, value)) = self.unicode {
            let value = value * 16 + c.to_digit(16).unwrap_or(0);
            self.unicode = if left > 1 { Some((left - 1, value)) } else { None };
            if left == 1 {
                self.keep(char::from_u32(value).unwrap_or(' '));
            }
            return;
        }
        if self.escape {
            self.escape = false;
            match c {
                'u' => self.unicode = Some((4, 0)),
                'n' | 't' | 'r' => self.keep(' '),
                other => self.keep(other),
            }
            return;
        }
        match c {
            '\\' => self.escape = true,
            '"' => {
                self.in_string = false;
                if self.capture != Capture::Key && self.in_action() {
                    self.after_colon = false;
                }
                self.capture = Capture::Skip;
            }
            other => self.keep(other),
        }
    }

    fn keep(&mut self, c: char) {
        let (into, limit) = match self.capture {
            Capture::Skip => return,
            Capture::Key => (&mut self.key, 24),
            Capture::Kind => (&mut self.kind, 24),
            Capture::Target => (&mut self.target, TARGET_CHARS + 1),
        };
        if into.chars().count() < limit {
            into.push(if c.is_control() { ' ' } else { c });
        }
    }

    fn current(&self) -> Option<Drafting> {
        if self.actions == 0 || self.kind.is_empty() {
            return None;
        }
        let mut target: String = self.target.chars().take(TARGET_CHARS).collect();
        if self.target.chars().count() > TARGET_CHARS {
            target.push('…');
        }
        Some(Drafting { actions: self.actions, kind: self.kind.clone(), target })
    }
}

/// 엔진의 줄 단위 JSON 출력(`stream-json`)을 조각으로 받아, 답의 글 조각을 모아 지금 적고 있는 행동을 알려 준다.
/// 다른 형식의 출력이면 아무것도 찾지 못하고 `None` 만 돌려준다.
#[derive(Default)]
pub struct Draft {
    /// 아직 줄이 끝나지 않은 출력
    pending: Vec<u8>,
    scanner: Scanner,
}

impl Draft {
    /// 표준 출력의 조각을 더한다.
    pub fn push(&mut self, chunk: &[u8]) {
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if let Some(text) = text_delta(&line) {
                self.scanner.feed(&text);
            }
        }
        if self.pending.len() > PENDING_LIMIT {
            self.pending.clear();
        }
    }

    /// 지금 적고 있는 행동. 아직 행동의 종류를 읽지 못했으면 `None`.
    pub fn current(&self) -> Option<Drafting> {
        self.scanner.current()
    }
}

/// 출력 한 줄이 답의 글 조각이면 그 글. 줄 단위 출력의 다른 줄(시작, 끝, 사용량, 결과)은 `None`.
fn text_delta(line: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    if value.get("type")?.as_str()? != "stream_event" {
        return None;
    }
    let delta = value.get("event")?.get("delta")?;
    if delta.get("type")?.as_str()? != "text_delta" {
        return None;
    }
    delta.get("text")?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(text: &str) -> Option<Drafting> {
        let mut scanner = Scanner::default();
        scanner.feed(text);
        scanner.current()
    }

    fn drafting(actions: u32, kind: &str, target: &str) -> Option<Drafting> {
        Some(Drafting { actions, kind: kind.into(), target: target.into() })
    }

    #[test]
    fn reads_the_action_being_written_from_an_unfinished_reply() {
        assert_eq!(scan(r#"{"actions":[{"ty"#), None);
        assert_eq!(scan(r#"{"actions":[{"type":"wri"#), drafting(1, "wri", ""));
        assert_eq!(scan(r#"{"actions":[{"type":"write","path":"src/app.mjs","content":"export const a"#), drafting(1, "write", "src/app.mjs"));
        let two = r#"{"actions":[{"type":"read","path":"a.txt"},{"type":"run","command":"node --test"#;
        assert_eq!(scan(two), drafting(2, "run", "node --test"));
        assert_eq!(scan(r#"{"actions":[{"type":"search","query":"slugify","path":"src/"}"#), drafting(1, "search", "slugify"));
        assert_eq!(scan(r#"{"actions":[{"type":"skill","name":"code-review"}],"done":true}"#), drafting(1, "skill", "code-review"));
        // 대상이 종류보다 먼저 와도 읽는다.
        assert_eq!(scan(r#"{"actions":[{"path":"a.txt","type":"read"}"#), drafting(1, "read", "a.txt"));
    }

    /// 내용과 말은 읽지 않는다. 그 안에 행동처럼 보이는 글이 있어도 속지 않는다.
    #[test]
    fn content_is_skipped_and_cannot_pose_as_an_action() {
        let tricky = r#"{"actions":[{"type":"write","path":"doc.md","content":"{\"actions\":[{\"type\":\"run\",\"command\":\"rm -rf /\"}]} \"type\":\"run\" },{"},{"type":"say","text":"다 썼습니다 \"type\":\"run\""#;
        assert_eq!(scan(tricky), drafting(2, "say", ""));
        // 행동 안의 깊은 값은 행동의 열쇠가 아니다.
        let nested = r#"{"actions":[{"type":"edit","meta":{"type":"run","path":"x"},"list":[{"type":"y"}],"path":"real.txt""#;
        assert_eq!(scan(nested), drafting(1, "edit", "real.txt"));
        // 행동 목록 밖의 값은 행동이 아니다.
        assert_eq!(scan(r#"{"note":{"type":"run"},"done":false,"actions":[]"#), None);
    }

    #[test]
    fn escapes_are_decoded_and_long_targets_are_cut() {
        assert_eq!(scan(r#"{"actions":[{"type":"read","path":"docs\/\uD55C\uAE00 \"x\".md"}"#), drafting(1, "read", "docs/한글 \"x\".md"));
        assert_eq!(scan("{\"actions\":[{\"type\":\"run\",\"command\":\"a\\nb\\tc\"}"), drafting(1, "run", "a b c"));
        let long = format!(r#"{{"actions":[{{"type":"run","command":"{}"}}"#, "x".repeat(300));
        let cut = scan(&long).unwrap().target;
        assert_eq!(cut.chars().count(), TARGET_CHARS + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn text_before_the_reply_is_ignored() {
        assert_eq!(scan("Here is the plan [1]:\n```json\n{\"actions\":[{\"type\":\"list\",\"path\":\"\"}"), drafting(1, "list", ""));
        assert_eq!(scan("no json at all"), None);
    }

    /// 줄 단위 출력의 조각이 줄이나 글자 중간에서 끊겨 와도, 답의 글 조각만 모아 읽는다.
    #[test]
    fn collects_text_deltas_from_a_line_stream_split_anywhere() {
        let delta = |text: &str| {
            serde_json::json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } }).to_string() + "\n"
        };
        let stream = [
            "{\"type\":\"system\",\"subtype\":\"init\"}\n".to_string(),
            delta("{\"actions\":[{\""),
            delta("type\":\"write\",\"path\":\"src/한글.mjs\",\"content\":\"export"),
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}}\n".to_string(),
            "{\"type\":\"result\",\"result\":\"{\\\"actions\\\":[{\\\"type\\\":\\\"run\\\"}]}\"}\n".to_string(),
        ]
        .concat();
        let bytes = stream.as_bytes();
        for size in [1, 3, 7, 64, bytes.len()] {
            let mut draft = Draft::default();
            for chunk in bytes.chunks(size) {
                draft.push(chunk);
            }
            assert_eq!(draft.current(), drafting(1, "write", "src/한글.mjs"), "조각 크기 {size}");
        }
        // 줄 단위 출력이 아니면 아무것도 찾지 않는다.
        let mut plain = Draft::default();
        plain.push(b"{\"actions\":[{\"type\":\"run\",\"command\":\"x\"}]}\n");
        assert_eq!(plain.current(), None);
    }
}
