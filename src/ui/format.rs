//! Pure display-formatting helpers shared by the island and the panels.
//! No state, no I/O — data in, strings/classes out.

use crate::balance::{self, QuotaInfo};

pub fn local_time_hm() -> String {
    let now =
        time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    format!("{:02}:{:02}", now.hour(), now.minute())
}

/// Short balance line for the island pill: (optional provider label, amount).
/// Shared by the live line and the roll-out overlay of the swap animation.
/// `usage` is the DeepSeek platform report when one exists — the DeepSeek
/// line then becomes "¥41.69 · 今日¥0.52" (balance + today's spend).
pub fn coding_pill_line(
    result: &balance::ProviderResult,
    usage: Option<&balance::deepseek_usage::DeepSeekUsageReport>,
) -> (Option<String>, String) {
    match result {
        balance::ProviderResult::Balance(b)
        | balance::ProviderResult::Both { balance: b, .. } => {
            let sym = currency_symbol(&b.currency);
            let line = if b.provider == "DeepSeek" {
                if let Some(r) = usage {
                    format!("{sym}{:.2} · 今日{sym}{:.2}", b.remaining, r.today_cost)
                } else {
                    format!("{sym}{:.2}", b.remaining)
                }
            } else {
                format!("{sym}{:.2}", b.remaining)
            };
            (Some(b.provider.clone()), line)
        }
        balance::ProviderResult::Quota(qs) => {
            if qs.quotas.is_empty() {
                return (None, "No data".to_string());
            }
            // Compact per-window usage: "5h 20% · 7d 55%". The weekly window
            // is shortened to 7d to match the history toggle labels.
            let line = qs
                .quotas
                .iter()
                .take(2)
                .map(|q| {
                    let w = if q.window == "weekly" {
                        "7d"
                    } else {
                        q.window.as_str()
                    };
                    format!("{w} {:.0}%", quota_pct(q))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            (Some(qs.quotas[0].provider.clone()), line)
        }
    }
}

/// Currency symbol for display: CNY → ¥, USD → $, anything else shows the
/// raw currency code.
pub fn currency_symbol(currency: &str) -> String {
    match currency.to_uppercase().as_str() {
        "CNY" => "¥".to_string(),
        "USD" => "$".to_string(),
        c => c.to_string(),
    }
}

/// Mask an account identifier for display: phone → "180****7313",
/// email → "1**@qq.com". Anything unparseable degrades to bullets.
pub fn mask_account(user: &str) -> String {
    if let Some((local, domain)) = user.split_once('@') {
        let first = local.chars().next().unwrap_or('*');
        return format!("{first}**@{domain}");
    }
    let chars: Vec<char> = user.chars().collect();
    match chars.len() {
        0 => user.to_string(),
        1..=6 => "****".to_string(),
        n => format!(
            "{}****{}",
            chars[..3].iter().collect::<String>(),
            chars[n - 4..].iter().collect::<String>()
        ),
    }
}

/// Display order for provider types (Kimi first, then GLM, …). The coding
/// panel sorts its cards by this and the island pill cycles providers in
/// the same order, so the two views always agree.
pub fn provider_rank(name: &str) -> i32 {
    match name {
        "Kimi" => 0,
        "GLM" => 1,
        "DeepSeek" => 2,
        "MiniMax" => 3,
        _ => 99,
    }
}

/// Human label for an ISO reset timestamp: today's times show as "HH:MM",
/// later dates as "M-D HH:MM". Unparseable values pass through unchanged.
pub fn reset_label(iso: &str) -> String {
    let Ok(t) = time::OffsetDateTime::parse(iso, &time::format_description::well_known::Rfc3339)
    else {
        return iso.to_string();
    };
    let local = t.to_offset(time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC));
    let today = time::OffsetDateTime::now_local()
        .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
        .date();
    if local.date() == today {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else {
        format!(
            "{}-{} {:02}:{:02}",
            local.date().month() as u8,
            local.date().day(),
            local.hour(),
            local.minute()
        )
    }
}

/// Compact token counts: 1.2M / 45.3k / 123.
pub fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else if n >= 1_000 {
        format!("{:.2}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

pub fn quota_pct(q: &QuotaInfo) -> f64 {
    if q.limit == 0 {
        return 0.0;
    }
    (q.used as f64 / q.limit as f64 * 100.0).clamp(0.0, 100.0)
}

pub fn bar_class(pct: f64) -> &'static str {
    if pct >= 95.0 {
        "provider-bar-fill danger"
    } else if pct >= 80.0 {
        "provider-bar-fill warn"
    } else {
        "provider-bar-fill"
    }
}
