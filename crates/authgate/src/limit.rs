//! 접속 주소별 횟수 제한에 쓰는 표. 주소 수에 상한을 둬, 주소를 바꿔 가며 보내는 요청으로 메모리가 끝없이 늘지 않게 한다.

use std::collections::HashMap;

/// 한 표가 기억하는 주소의 최대 수. 가득 차면 새 주소의 요청은 거절한다(이미 기억하는 주소는 그대로 센다).
/// 기억한 주소는 기간이 지나면 지워지므로, 몰려온 요청이 그치면 그 기간 뒤에 다시 받는다.
pub(crate) const MAX_TRACKED: usize = 10_000;

/// 주소(열쇠)마다 최근에 쓴 시각을 적는 표
pub(crate) struct Hits {
    times: HashMap<String, Vec<u64>>,
    /// 지난 것을 마지막으로 치운 시각. 같은 초에는 표 전체를 다시 훑지 않는다.
    swept_at: Option<u64>,
    capacity: usize,
}

impl Default for Hits {
    fn default() -> Self {
        Self::with_capacity(MAX_TRACKED)
    }
}

impl Hits {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self { times: HashMap::new(), swept_at: None, capacity }
    }

    /// 지난 `window` 초 동안 `key` 가 쓴 횟수
    pub(crate) fn count(&mut self, key: &str, now: u64, window: u64) -> usize {
        self.sweep(now, window);
        match self.times.get_mut(key) {
            Some(times) => {
                times.retain(|t| now.saturating_sub(*t) < window);
                times.len()
            }
            None => 0,
        }
    }

    /// `key` 를 새로 기억할 자리가 있는지. 이미 기억하는 주소면 참.
    pub(crate) fn has_room(&mut self, key: &str, now: u64, window: u64) -> bool {
        self.sweep(now, window);
        self.times.contains_key(key) || self.times.len() < self.capacity
    }

    /// `key` 가 한 번 썼다고 적는다. 자리가 없어 적지 못했으면 거짓.
    pub(crate) fn record(&mut self, key: &str, now: u64, window: u64) -> bool {
        if !self.has_room(key, now, window) {
            return false;
        }
        self.times.entry(key.to_string()).or_default().push(now);
        true
    }

    /// 지난 `window` 초 동안 `key` 가 `limit` 번 미만 썼으면 한 번을 쓰고 참. 표가 가득 차 새 주소를 기억할 수 없어도 거짓.
    pub(crate) fn allow(&mut self, key: &str, now: u64, window: u64, limit: usize) -> bool {
        self.count(key, now, window) < limit && self.record(key, now, window)
    }

    /// 기간이 지난 기록과 빈 주소를 치운다.
    fn sweep(&mut self, now: u64, window: u64) {
        if self.swept_at == Some(now) {
            return;
        }
        self.swept_at = Some(now);
        self.times.retain(|_, times| {
            times.retain(|t| now.saturating_sub(*t) < window);
            !times.is_empty()
        });
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize {
        self.times.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_key_within_the_window() {
        let mut hits = Hits::default();
        assert!(hits.allow("a", 100, 60, 2));
        assert!(hits.allow("a", 101, 60, 2));
        assert!(!hits.allow("a", 102, 60, 2), "한도를 넘으면 거절한다");
        assert!(hits.allow("b", 102, 60, 2), "다른 주소는 따로 센다");
        assert!(hits.allow("a", 160, 60, 2), "기간이 지난 것은 세지 않는다");
        assert_eq!(hits.count("a", 160, 60), 2);
    }

    /// 주소를 바꿔 가며 보내도 표는 상한을 넘지 않는다. 가득 차면 새 주소는 거절하고, 기억하는 주소는 그대로 받으며,
    /// 기간이 지나면 다시 받는다.
    #[test]
    fn the_table_never_grows_past_its_capacity() {
        let mut hits = Hits::with_capacity(3);
        for n in 0..10 {
            hits.allow(&format!("addr-{n}"), 100, 60, 5);
        }
        assert_eq!(hits.tracked(), 3);
        assert!(!hits.allow("newcomer", 100, 60, 5), "가득 차면 새 주소는 거절한다");
        assert!(hits.allow("addr-0", 100, 60, 5), "기억하는 주소는 그대로 받는다");
        assert!(!hits.record("newcomer", 130, 60));
        assert!(hits.allow("newcomer", 161, 60, 5), "기간이 지나 자리가 나면 받는다");
        assert_eq!(hits.tracked(), 1);
    }
}
