use super::{compare_proxy_candidates, ProxyCandidate, StoredAccount};
use crate::utils::local_date_at;
use std::cmp::Ordering;
use std::collections::HashMap;
use time::Date;

pub(super) fn account_priorities(
    accounts: &mut [StoredAccount],
    order: &[String],
) -> HashMap<String, usize> {
    accounts.sort_by(|left, right| {
        left.added_at
            .cmp(&right.added_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    // 构建一次索引，避免每个请求按账号数量重复线性查找优先级。
    let mut priorities = HashMap::new();
    for key in order {
        let next = priorities.len();
        priorities.entry(key.clone()).or_insert(next);
    }
    for account in accounts.iter() {
        let next = priorities.len();
        priorities.entry(account.account_key()).or_insert(next);
    }
    priorities
}

pub(super) fn sort_candidates(candidates: Vec<ProxyCandidate>, now: i64) -> Vec<ProxyCandidate> {
    // 每个账号只换算一次本地日期，避免排序比较时重复查询时区。
    let mut ranked: Vec<_> = candidates
        .into_iter()
        .map(|candidate| {
            let unavailable =
                candidate.auth_refresh_blocked || priority_quota_exhausted(&candidate, now);
            let date = weekly_reset_date(&candidate, now);
            (unavailable, date, candidate)
        })
        .collect();
    ranked.sort_unstable_by(|(a, left_date, left), (b, right_date, right)| {
        a.cmp(b).then_with(|| match (left_date, right_date) {
            (Some(l), Some(r)) => l.cmp(r).then_with(|| compare_proxy_candidates(left, right)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left
                .priority
                .cmp(&right.priority)
                .then_with(|| left.account_key.cmp(&right.account_key)),
        })
    });
    ranked.into_iter().map(|(_, _, candidate)| candidate).collect()
}

fn weekly_reset_date(candidate: &ProxyCandidate, now: i64) -> Option<Date> {
    // 只上报 5h 窗口时，额度映射也会把它填入 one_week。
    candidate
        .usage
        .as_ref()?
        .one_week
        .as_ref()
        .filter(|window| window.window_seconds == 7 * 24 * 60 * 60)
        .and_then(|window| window.reset_at)
        .filter(|reset| *reset > now)
        .and_then(local_date_at)
}

fn priority_quota_exhausted(candidate: &ProxyCandidate, now: i64) -> bool {
    candidate.usage.as_ref().is_some_and(|usage| {
        [usage.five_hour.as_ref(), usage.one_week.as_ref()]
            .into_iter()
            .flatten()
            .any(|window| {
                window.used_percent.is_finite()
                    && window.used_percent >= 100.0
                    && window.reset_at.map(|reset| reset > now).unwrap_or(true)
            })
    })
}
