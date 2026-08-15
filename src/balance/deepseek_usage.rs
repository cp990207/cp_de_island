//! DeepSeek platform usage statistics (per-day / per-model / per-key), fed
//! by the account-login token instead of an API key.
//!
//! The public API only exposes `/user/balance`; the platform's web endpoints
//! (`platform.deepseek.com`) require a login token and have no SLA — fields
//! may change, so the parse layer degrades missing fields to zero instead of
//! failing, and an expired token is reported as `Auth(TOKEN_EXPIRED)` so
//! callers can re-login and retry. All endpoints were verified against a
//! real account; see AGENTS.md "DeepSeek 平台内部接口" for the field-level
//! notes (number/string duality, per-day buckets, cartesian key×model
//! series, cost as decimal strings).

use super::{BalanceBreakdown, BalanceInfo, ProviderError};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Canonical "login token expired" message; the UI matches on it to show the
/// yellow re-login state instead of a hard failure.
pub const TOKEN_EXPIRED: &str = "usage token expired";
/// Login endpoint said the password is wrong. `identify_credential` consumes
/// this and falls back to treating the secret as a pasted usage token.
pub const PASSWORD_WRONG: &str = "密码错误";

const HOST: &str = "https://platform.deepseek.com";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";
/// How many trailing days each fetch covers ("30 天" view, one request).
const DAYS: i64 = 30;

/// Compatible with both JSON number and decimal string. The old usage API
/// returned strings; the new one returns numbers; cost is always a string.
fn de_f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    use serde::de::Error;
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Number(n) => n.as_f64().ok_or_else(|| D::Error::custom("bad number")),
        serde_json::Value::String(s) => s.trim().parse::<f64>().map_err(D::Error::custom),
        serde_json::Value::Null => Ok(0.0),
        _ => Err(D::Error::custom("expect number or string")),
    }
}

// --- §4.1 parse structures ------------------------------------------------

// Common envelope: `{ code, msg, data: { biz_code, biz_msg, biz_data } }`.
// Success requires `code == 0 && data.biz_code == 0`.
#[derive(Deserialize)]
struct Envelope<T> {
    code: i64,
    #[serde(default)]
    msg: String,
    data: Option<Biz<T>>,
}

#[derive(Deserialize)]
struct Biz<T> {
    biz_code: i64,
    #[serde(default)]
    biz_msg: String,
    biz_data: Option<T>,
}

// Login: `data.biz_data.user.{token,currency}`.
#[derive(Deserialize)]
struct LoginBiz {
    user: LoginUser,
}

#[derive(Deserialize)]
struct LoginUser {
    token: String,
    #[serde(default)]
    currency: String,
}

// Account summary: wallets are high-precision decimal strings.
#[derive(Default, Deserialize)]
struct SummaryBiz {
    #[serde(default)]
    normal_wallets: Vec<Wallet>,
    #[serde(default)]
    bonus_wallets: Vec<Wallet>,
}

#[derive(Deserialize)]
struct Wallet {
    // Per the plan's structure; only the balance is consumed today.
    #[allow(dead_code)]
    currency: String,
    #[serde(deserialize_with = "de_f64")]
    balance: f64,
}

// by_api_key/amount: `biz_data.series` (key × model cartesian).
#[derive(Deserialize)]
struct AmountBiz {
    #[serde(default)]
    series: Vec<Series<AmountBucket>>,
}

// by_api_key/cost: `biz_data.data` is grouped by currency, each with series.
#[derive(Deserialize)]
struct CostBiz {
    #[serde(default)]
    data: Vec<CostBlock>,
}

#[derive(Deserialize)]
struct CostBlock {
    currency: String,
    #[serde(default)]
    series: Vec<Series<CostBucket>>,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "B: Deserialize<'de>"))]
struct Series<B> {
    api_key: ApiKeyMeta,
    model: String,
    #[serde(default)]
    buckets: Vec<B>,
}

#[derive(Clone, Default, Deserialize)]
struct ApiKeyMeta {
    #[serde(default)]
    tracking_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    sensitive_id: String,
    #[serde(default)]
    valid: bool,
}

#[derive(Deserialize)]
struct AmountBucket {
    time: i64,
    #[serde(default)]
    usage: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct CostBucket {
    time: i64,
    #[serde(default, deserialize_with = "de_f64")]
    cost: f64,
}

// --- §4.2 report structures ----------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeepSeekUsageReport {
    pub fetched_at: i64,
    pub currency: String,
    /// `normal_wallets` total (recharge).
    pub balance_paid: f64,
    /// `bonus_wallets` total (granted).
    pub balance_granted: f64,
    pub today_cost: f64,
    pub cost_30d: f64,
    pub tokens_30d: u64,
    pub requests_30d: u64,
    /// 30 days ascending (slots aligned to natural days in the request tz),
    /// zero-filled days included.
    pub days: Vec<DayStat>,
    /// Sorted by cost descending; zero-cost models last.
    pub models: Vec<ModelStat>,
    /// Sorted by cost descending.
    pub keys: Vec<KeyStat>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DayStat {
    /// "MM-DD" in the request timezone.
    pub date: String,
    pub cost: f64,
    pub tokens: u64,
    pub requests: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModelStat {
    pub model: String,
    pub cost: f64,
    pub tokens: u64,
    pub requests: u64,
    /// hit / (hit + miss); 0.0 when there is no cache traffic (UI shows "--").
    pub cache_hit_rate: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KeyStat {
    pub name: String,
    /// `sensitive_id` from the API (masked sk-***).
    pub masked: String,
    /// false = deleted key that still has historical usage.
    pub valid: bool,
    pub cost: f64,
    pub tokens: u64,
    pub requests: u64,
}

// --- time helpers ----------------------------------------------------------

/// Local timezone offset in seconds; 28800 (UTC+8) fallback when the OS
/// cannot report a local offset (also the documented Beijing offset).
pub fn local_tz_secs() -> i32 {
    time::UtcOffset::current_local_offset()
        .map(|o| o.whole_seconds())
        .unwrap_or(28800)
}

/// `(start, end)` for the trailing-30-days window: end = tomorrow 00:00 in
/// `tz_secs` (so today — possibly empty — is inside), start = end - 30 days.
fn usage_range(tz_secs: i32) -> (i64, i64) {
    let tz = time::UtcOffset::from_whole_seconds(tz_secs).unwrap_or(time::UtcOffset::UTC);
    let now = time::OffsetDateTime::now_utc().to_offset(tz);
    let end = (now.date() + time::Duration::days(1))
        .midnight()
        .assume_offset(tz)
        .unix_timestamp();
    (end - DAYS * 86400, end)
}

fn format_day(t: i64, tz: time::UtcOffset) -> String {
    let dt = time::OffsetDateTime::from_unix_timestamp(t)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .to_offset(tz);
    format!("{:02}-{:02}", dt.date().month() as u8, dt.date().day())
}

/// Normalize a bucket timestamp to its day-slot anchor (start + k*86400) if
/// it falls inside the 30-day window; buckets align to natural days, so the
/// anchor equals the bucket's own `time` in practice.
fn slot_for(t: i64, start: i64) -> Option<i64> {
    let idx = (t - start) / 86400;
    if (0..DAYS).contains(&idx) {
        Some(start + idx * 86400)
    } else {
        None
    }
}

/// One usage-map value; the four keys are fixed but may come as number or
/// string (and unknown keys are ignored entirely).
fn usage_u64(usage: &HashMap<String, serde_json::Value>, key: &str) -> u64 {
    usage
        .get(key)
        .map(|v| match v {
            serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
            serde_json::Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        })
        .unwrap_or(0.0)
        .max(0.0) as u64
}

// --- §4.3 client functions -------------------------------------------------

/// Check the envelope and return `biz_data`. Success is `code == 0` AND
/// `data.biz_code == 0`; anything else maps to `Parse` (with the platform's
/// message when available).
fn parse_envelope<T: DeserializeOwned>(json: &str) -> Result<T, ProviderError> {
    let env: Envelope<T> =
        serde_json::from_str(json).map_err(|e| ProviderError::Parse(e.to_string()))?;
    if env.code != 0 {
        return Err(ProviderError::Parse(format!(
            "api error {}: {}",
            env.code,
            env.msg.trim()
        )));
    }
    let Some(data) = env.data else {
        return Err(ProviderError::Parse("api response missing data".into()));
    };
    if data.biz_code != 0 {
        return Err(ProviderError::Parse(data.biz_msg));
    }
    data.biz_data
        .ok_or_else(|| ProviderError::Parse("api response missing biz_data".into()))
}

/// GET a data endpoint with the shared web-app headers. HTTP 401 means the
/// login token expired — surfaced as `Auth(TOKEN_EXPIRED)`.
async fn get_envelope<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<T, ProviderError> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .header("x-client-platform", "web")
        .header("x-app-version", "1.0.0")
        .header("Accept", "application/json")
        .header("User-Agent", UA)
        .send()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    if resp.status() == 401 {
        return Err(ProviderError::Auth(TOKEN_EXPIRED.into()));
    }
    if !resp.status().is_success() {
        return Err(ProviderError::Network(format!("http {}", resp.status())));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| ProviderError::Parse(e.to_string()))?;
    parse_envelope(&text)
}

async fn fetch_summary(client: &reqwest::Client, token: &str) -> Result<SummaryBiz, ProviderError> {
    get_envelope(
        client,
        &format!("{HOST}/api/v0/users/get_user_summary"),
        token,
    )
    .await
}

/// Log in with the account (phone or email) and password. `device_id` is a
/// persistent random fingerprint (16 random bytes, base64) — generated once
/// per device and reused. Returns `(token, currency)`.
pub async fn login(user: &str, pass: &str, device_id: &str) -> Result<(String, String), ProviderError> {
    let (email, mobile) = if user.contains('@') {
        (user, "")
    } else {
        ("", user)
    };
    let body = serde_json::json!({
        "email": email,
        "mobile": mobile,
        "area_code": "+86",
        "password": pass,
        "device_id": device_id,
        "os": "web",
    });
    let resp = reqwest::Client::new()
        .post(format!("{HOST}/auth-api/v0/users/login"))
        .header("Content-Type", "application/json")
        .header("x-client-platform", "web")
        .header("x-client-version", "1.0.0")
        .header("x-app-version", "1.0.0")
        .header("User-Agent", UA)
        .json(&body)
        .send()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(ProviderError::Network(format!(
            "login http {}",
            resp.status()
        )));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| ProviderError::Parse(e.to_string()))?;
    let env: Envelope<LoginBiz> =
        serde_json::from_str(&text).map_err(|e| ProviderError::Parse(e.to_string()))?;
    if env.code != 0 {
        return Err(ProviderError::Parse(format!(
            "login error {}: {}",
            env.code,
            env.msg.trim()
        )));
    }
    let Some(data) = env.data else {
        return Err(ProviderError::Parse("login response missing data".into()));
    };
    if data.biz_code == 2 {
        return Err(ProviderError::Auth(PASSWORD_WRONG.into()));
    }
    if data.biz_code != 0 {
        return Err(ProviderError::Parse(data.biz_msg));
    }
    let Some(biz) = data.biz_data else {
        return Err(ProviderError::Parse("login response missing biz_data".into()));
    };
    if biz.user.token.is_empty() {
        return Err(ProviderError::Parse("login returned an empty token".into()));
    }
    Ok((biz.user.token, biz.user.currency))
}

/// What kind of credential an add-form secret turned out to be.
pub enum Credential {
    /// The secret was accepted as a password; `token` is the fresh login
    /// token (and `currency` the account currency).
    Password {
        token: String,
        #[allow(dead_code)]
        currency: String,
    },
    /// The secret was rejected as a password but validates as a pasted
    /// usage token (方案 B).
    Token,
}

/// Add-form credential identification: first try the secret as a password;
/// when the platform explicitly says the password is wrong (biz_code == 2),
/// validate the secret as a pasted usage token instead. Users never have to
/// know which form they're typing.
pub async fn identify_credential(
    user: &str,
    secret: &str,
    device_id: &str,
) -> Result<Credential, ProviderError> {
    match login(user, secret, device_id).await {
        Ok((token, currency)) => Ok(Credential::Password { token, currency }),
        Err(ProviderError::Auth(msg)) if msg == PASSWORD_WRONG => {
            // Not a password — check whether it works as a usage token.
            let client = reqwest::Client::new();
            match fetch_summary(&client, secret).await {
                Ok(_) => Ok(Credential::Token),
                Err(ProviderError::Auth(_)) => {
                    Err(ProviderError::Auth("密码错误或 token 无效".into()))
                }
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// Fetch the full usage report: summary (wallets) + amount + cost, all for
/// the trailing 30 days. Any of the three calls failing fails the whole
/// fetch (callers keep serving the last cached report).
pub async fn fetch_usage(
    token: &str,
    tz_offset_secs: i32,
) -> Result<DeepSeekUsageReport, ProviderError> {
    let (start, end) = usage_range(tz_offset_secs);
    let client = reqwest::Client::new();
    let summary = fetch_summary(&client, token).await?;
    let amount: AmountBiz = get_envelope(
        &client,
        &format!(
            "{HOST}/api/v0/usage/by_api_key/amount?start={start}&end={end}&tz={tz_offset_secs}"
        ),
        token,
    )
    .await?;
    let cost: CostBiz = get_envelope(
        &client,
        &format!(
            "{HOST}/api/v0/usage/by_api_key/cost?start={start}&end={end}&tz={tz_offset_secs}"
        ),
        token,
    )
    .await?;
    Ok(build_report(&summary, &amount, &cost, tz_offset_secs))
}

// --- aggregation ------------------------------------------------------------

/// Per (tracking_id, model) accumulation; hit/miss kept apart for the model
/// cache-hit rate.
#[derive(Default)]
struct KeyModelAgg {
    hit: u64,
    miss: u64,
    resp: u64,
    reqs: u64,
    cost: f64,
}

fn build_report(
    summary: &SummaryBiz,
    amount: &AmountBiz,
    cost: &CostBiz,
    tz_secs: i32,
) -> DeepSeekUsageReport {
    let tz = time::UtcOffset::from_whole_seconds(tz_secs).unwrap_or(time::UtcOffset::UTC);
    let (start, _end) = usage_range(tz_secs);

    let balance_paid: f64 = summary.normal_wallets.iter().map(|w| w.balance).sum();
    let balance_granted: f64 = summary.bonus_wallets.iter().map(|w| w.balance).sum();

    // Currency: prefer the cost block matching the account currency, else
    // the first block, else "CNY".
    let block_currency = cost
        .data
        .iter()
        .find(|b| !b.currency.trim().is_empty())
        .map(|b| b.currency.clone())
        .unwrap_or_else(|| "CNY".to_string());
    let currency = block_currency.clone();
    let cost_blocks: Vec<&CostBlock> = cost
        .data
        .iter()
        .filter(|b| b.currency == currency)
        .collect();

    let mut per: HashMap<(String, String), KeyModelAgg> = HashMap::new();
    let mut key_meta: HashMap<String, ApiKeyMeta> = HashMap::new();
    let mut day_cost: BTreeMap<i64, f64> = BTreeMap::new();
    let mut day_usage: BTreeMap<i64, (u64, u64)> = BTreeMap::new();

    for s in &amount.series {
        key_meta
            .entry(s.api_key.tracking_id.clone())
            .or_insert_with(|| s.api_key.clone());
        for b in &s.buckets {
            let hit = usage_u64(&b.usage, "PROMPT_CACHE_HIT_TOKEN");
            let miss = usage_u64(&b.usage, "PROMPT_CACHE_MISS_TOKEN");
            let resp = usage_u64(&b.usage, "RESPONSE_TOKEN");
            let reqs = usage_u64(&b.usage, "REQUEST");
            let agg = per
                .entry((s.api_key.tracking_id.clone(), s.model.clone()))
                .or_default();
            agg.hit += hit;
            agg.miss += miss;
            agg.resp += resp;
            agg.reqs += reqs;
            if let Some(slot) = slot_for(b.time, start) {
                let e = day_usage.entry(slot).or_insert((0, 0));
                e.0 += hit + miss + resp;
                e.1 += reqs;
            }
        }
    }
    for block in cost_blocks {
        for s in &block.series {
            key_meta
                .entry(s.api_key.tracking_id.clone())
                .or_insert_with(|| s.api_key.clone());
            for b in &s.buckets {
                per.entry((s.api_key.tracking_id.clone(), s.model.clone()))
                    .or_default()
                    .cost += b.cost;
                if let Some(slot) = slot_for(b.time, start) {
                    *day_cost.entry(slot).or_insert(0.0) += b.cost;
                }
            }
        }
    }

    // Days: 30 ascending slots, zero-filled; "today" is the last slot.
    let mut days: Vec<DayStat> = Vec::with_capacity(DAYS as usize);
    for i in 0..DAYS {
        let t = start + i * 86400;
        let (tokens, requests) = day_usage.get(&t).copied().unwrap_or_default();
        days.push(DayStat {
            date: format_day(t, tz),
            cost: day_cost.get(&t).copied().unwrap_or(0.0),
            tokens,
            requests,
        });
    }
    let today_cost = days.last().map(|d| d.cost).unwrap_or(0.0);
    let cost_30d: f64 = days.iter().map(|d| d.cost).sum();
    let tokens_30d: u64 = days.iter().map(|d| d.tokens).sum();
    let requests_30d: u64 = days.iter().map(|d| d.requests).sum();

    // Models: cost desc, then name; zero-cost models land last.
    let mut model_map: HashMap<String, KeyModelAgg> = HashMap::new();
    for ((_, model), agg) in &per {
        let m = model_map.entry(model.clone()).or_default();
        m.hit += agg.hit;
        m.miss += agg.miss;
        m.resp += agg.resp;
        m.reqs += agg.reqs;
        m.cost += agg.cost;
    }
    let mut models: Vec<ModelStat> = model_map
        .into_iter()
        .map(|(model, m)| ModelStat {
            cache_hit_rate: if m.hit + m.miss > 0 {
                m.hit as f64 / (m.hit + m.miss) as f64
            } else {
                0.0
            },
            model,
            cost: m.cost,
            tokens: m.hit + m.miss + m.resp,
            requests: m.reqs,
        })
        .collect();
    models.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.model.cmp(&b.model))
    });

    // Keys: cost desc, then name.
    let mut key_map: HashMap<String, KeyModelAgg> = HashMap::new();
    for ((tid, _), agg) in &per {
        let k = key_map.entry(tid.clone()).or_default();
        k.hit += agg.hit;
        k.miss += agg.miss;
        k.resp += agg.resp;
        k.reqs += agg.reqs;
        k.cost += agg.cost;
    }
    let mut keys: Vec<KeyStat> = key_map
        .into_iter()
        .map(|(tid, k)| {
            let meta = key_meta.get(&tid);
            KeyStat {
                name: meta
                    .map(|m| m.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| tid.clone()),
                masked: meta.map(|m| m.sensitive_id.clone()).unwrap_or_default(),
                valid: meta.map(|m| m.valid).unwrap_or(true),
                cost: k.cost,
                tokens: k.hit + k.miss + k.resp,
                requests: k.reqs,
            }
        })
        .collect();
    keys.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });

    DeepSeekUsageReport {
        fetched_at: crate::memo::unix_now(),
        currency,
        balance_paid,
        balance_granted,
        today_cost,
        cost_30d,
        tokens_30d,
        requests_30d,
        days,
        models,
        keys,
    }
}

/// Synthesize the balance card entry for keyless DeepSeek instances: the
/// summary wallets carry the same paid/granted split the official
/// `/user/balance` API reports, so no API key is needed.
pub fn balance_from_report(report: &DeepSeekUsageReport) -> BalanceInfo {
    BalanceInfo {
        provider: "DeepSeek".into(),
        currency: report.currency.clone(),
        total: report.balance_paid + report.balance_granted,
        used: 0.0,
        remaining: report.balance_paid + report.balance_granted,
        breakdown: Some(BalanceBreakdown {
            paid: report.balance_paid,
            granted: report.balance_granted,
        }),
    }
}

// --- §5.3 usage cache --------------------------------------------------------

fn cache_path(instance_id: &str) -> Option<std::path::PathBuf> {
    Some(
        crate::storage::data_dir()?.join(format!("deepseek-usage-{instance_id}.json")),
    )
}

pub fn load_cached(instance_id: &str) -> Option<DeepSeekUsageReport> {
    let path = cache_path(instance_id)?;
    std::fs::read_to_string(path)
        .ok()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// Load every `deepseek-usage-<id>.json` in the data dir (startup cache).
pub fn load_all_cached() -> HashMap<String, DeepSeekUsageReport> {
    let Some(dir) = crate::storage::data_dir() else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return out;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(id) = name
            .strip_prefix("deepseek-usage-")
            .and_then(|n| n.strip_suffix(".json"))
            && let Some(report) = load_cached(id)
        {
            out.insert(id.to_string(), report);
        }
    }
    out
}

pub fn save_cached(instance_id: &str, report: &DeepSeekUsageReport) {
    let Some(path) = cache_path(instance_id) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(json) = serde_json::to_string_pretty(report) else {
        return;
    };
    // Atomic replace, same pattern as the other app data files.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn delete_cached(instance_id: &str) {
    if let Some(path) = cache_path(instance_id) {
        let _ = std::fs::remove_file(path);
    }
}

// --- tests (§10 fixtures) ---------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// (start, end, today-slot) of the trailing-30-days window in UTC+8 —
    /// mirrors what `fetch_usage` computes for a Beijing user.
    fn range() -> (i64, i64, i64) {
        let tz = time::UtcOffset::from_whole_seconds(28800).unwrap();
        let now = time::OffsetDateTime::now_utc().to_offset(tz);
        let end = (now.date() + time::Duration::days(1))
            .midnight()
            .assume_offset(tz)
            .unix_timestamp();
        (end - 30 * 86400, end, end - 86400)
    }

    /// 3 keys × 3 models = 9 series, one bucket each on days 0..8; the third
    /// key (zed) emits usage values as strings to exercise the dual parse.
    fn amount_fixture() -> String {
        let (start, _, _) = range();
        let keys = [
            ("k-021d76de", "zcode", "sk-e45b8****9f42"),
            ("k-harness", "deepseek harness", "sk-a1111****1111"),
            ("k-zed", "zed", "sk-b2222****2222"),
        ];
        let models = [
            "deepseek-v4-flash",
            "deepseek-v4-pro",
            "deepseek-chat & deepseek-reasoner",
        ];
        // (hit, miss, resp, req) per model; REQUEST never counts as a token.
        let usage = [(9000, 1000, 2000, 100), (0, 0, 500, 50), (100, 300, 50, 10)];
        let mut series = Vec::new();
        for (ki, (tid, name, masked)) in keys.iter().enumerate() {
            for (mi, model) in models.iter().enumerate() {
                let (hit, miss, resp, req) = usage[mi];
                let t = start + (ki * 3 + mi) as i64 * 86400;
                let quoted = ki == 2;
                let num = |v: u64| {
                    if quoted {
                        format!("\"{v}\"")
                    } else {
                        v.to_string()
                    }
                };
                series.push(format!(
                    r#"{{"api_key":{{"tracking_id":"{tid}","name":"{name}","sensitive_id":"{masked}","valid":true}},"model":"{model}","buckets":[{{"time":{t},"usage":{{"RESPONSE_TOKEN":{rsp},"REQUEST":{rq},"PROMPT_CACHE_HIT_TOKEN":{hit},"PROMPT_CACHE_MISS_TOKEN":{miss}}}}}]}}"#,
                    rsp = num(resp),
                    rq = num(req),
                    hit = num(hit),
                    miss = num(miss),
                ));
            }
        }
        format!(r#"{{"start":{start},"bucket":86400,"series":[{}]}}"#, series.join(","))
    }

    /// Costs only for zcode (the two other keys are cost-less): flash ¥3.40
    /// on day 0, pro ¥1.49 on day 1, chat&reasoner ¥0.0045 today — total
    /// ¥4.8945, matching the §2.4 baseline.
    fn cost_fixture() -> String {
        let (start, _, today) = range();
        let d0 = start;
        let d1 = start + 86400;
        format!(
            r#"{{"bucket":86400,"data":[{{"currency":"CNY","series":[
                {{"api_key":{{"tracking_id":"k-021d76de","name":"zcode","sensitive_id":"sk-e45b8****9f42","valid":true}},"model":"deepseek-v4-flash","buckets":[{{"time":{d0},"cost":"3.4000000000000000"}}]}},
                {{"api_key":{{"tracking_id":"k-021d76de","name":"zcode","sensitive_id":"sk-e45b8****9f42","valid":true}},"model":"deepseek-v4-pro","buckets":[{{"time":{d1},"cost":"1.4900000000000000"}}]}},
                {{"api_key":{{"tracking_id":"k-021d76de","name":"zcode","sensitive_id":"sk-e45b8****9f42","valid":true}},"model":"deepseek-chat & deepseek-reasoner","buckets":[{{"time":{today},"cost":"0.0045000000000000"}}]}}
            ]}}]}}"#
        )
    }

    #[test]
    fn envelope_with_biz_error_is_parse_error() {
        let json = r#"{"code":0,"msg":"","data":{"biz_code":5,"biz_msg":"server error","biz_data":null}}"#;
        assert!(matches!(
            parse_envelope::<SummaryBiz>(json),
            Err(ProviderError::Parse(_))
        ));
        let json = r#"{"code":100,"msg":"bad request","data":null}"#;
        assert!(matches!(
            parse_envelope::<SummaryBiz>(json),
            Err(ProviderError::Parse(_))
        ));
    }

    #[test]
    fn amount_series_is_key_x_model_cartesian() {
        let amt: AmountBiz = serde_json::from_str(&amount_fixture()).unwrap();
        assert_eq!(amt.series.len(), 9);
        // tokens = HIT + MISS + RESPONSE; REQUEST counts separately.
        let s = &amt.series[0];
        let b = &s.buckets[0];
        let hit = usage_u64(&b.usage, "PROMPT_CACHE_HIT_TOKEN");
        let miss = usage_u64(&b.usage, "PROMPT_CACHE_MISS_TOKEN");
        let resp = usage_u64(&b.usage, "RESPONSE_TOKEN");
        let reqs = usage_u64(&b.usage, "REQUEST");
        assert_eq!(hit + miss + resp, 12000);
        assert_eq!(reqs, 100);
        // zed's series parse string-typed usage values into the same sums.
        assert_eq!(
            usage_u64(&amt.series[7].buckets[0].usage, "PROMPT_CACHE_HIT_TOKEN"),
            0
        );
        assert_eq!(
            usage_u64(&amt.series[8].buckets[0].usage, "PROMPT_CACHE_HIT_TOKEN"),
            100
        );
    }

    #[test]
    fn full_report_matches_fixture_baseline() {
        let summary = SummaryBiz::default();
        let amount: AmountBiz = serde_json::from_str(&amount_fixture()).unwrap();
        let cost: CostBiz = serde_json::from_str(&cost_fixture()).unwrap();
        let report = build_report(&summary, &amount, &cost, 28800);

        assert_eq!(report.days.len(), 30);
        assert_eq!(report.tokens_30d, 38850); // 12950 per key × 3
        assert_eq!(report.requests_30d, 480); // 160 per key × 3
        assert!((report.cost_30d - 4.8945).abs() < 1e-9);
        assert!((report.today_cost - 0.0045).abs() < 1e-9);
        assert_eq!(report.currency, "CNY");

        // Models sorted by cost desc; per-model cache hit rate.
        let names: Vec<&str> = report.models.iter().map(|m| m.model.as_str()).collect();
        assert_eq!(
            names,
            [
                "deepseek-v4-flash",
                "deepseek-v4-pro",
                "deepseek-chat & deepseek-reasoner"
            ]
        );
        assert!((report.models[0].cache_hit_rate - 0.9).abs() < 1e-9);
        assert_eq!(report.models[1].cache_hit_rate, 0.0); // no cache traffic
        assert!((report.models[2].cache_hit_rate - 0.25).abs() < 1e-9);
        assert_eq!(report.models[0].tokens, 36000);
        assert_eq!(report.models[0].requests, 300);

        // Keys sorted by cost desc; zero-cost keys last.
        assert_eq!(report.keys.len(), 3);
        assert_eq!(report.keys[0].name, "zcode");
        assert_eq!(report.keys[0].masked, "sk-e45b8****9f42");
        assert!(report.keys[0].valid);
        assert!((report.keys[0].cost - 4.8945).abs() < 1e-9);
        assert_eq!(report.keys[0].tokens, 12950);
        assert_eq!(report.keys[0].requests, 160);
        assert_eq!(report.keys[1].name, "deepseek harness");
        assert_eq!(report.keys[1].cost, 0.0);

        // Day slots: day 0 carries flash's cost and (zcode×flash) tokens;
        // day 5 (harness×chat) has tokens but no cost.
        assert_eq!(report.days[0].date.len(), 5); // "MM-DD"
        assert!((report.days[0].cost - 3.40).abs() < 1e-9);
        assert_eq!(report.days[0].tokens, 12000);
        assert_eq!(report.days[5].tokens, 450);
        assert_eq!(report.days[5].cost, 0.0);
        assert_eq!(report.days[29].cost, 0.0045); // today's slot
    }

    #[test]
    fn empty_series_and_missing_usage_keys_are_safe() {
        let amt: AmountBiz = serde_json::from_str(r#"{"series":[]}"#).unwrap();
        let cost: CostBiz = serde_json::from_str(r#"{"data":[]}"#).unwrap();
        let report = build_report(&SummaryBiz::default(), &amt, &cost, 28800);
        assert_eq!(report.days.len(), 30);
        assert!(report.days.iter().all(|d| d.cost == 0.0 && d.tokens == 0));
        assert_eq!(report.today_cost, 0.0);
        assert_eq!(report.cost_30d, 0.0);
        assert!(report.models.is_empty());
        assert!(report.keys.is_empty());

        // A bucket with an empty usage map must parse and count as zero.
        let amt: AmountBiz = serde_json::from_str(
            r#"{"series":[{"api_key":{"tracking_id":"t","name":"n","valid":true},"model":"m","buckets":[{"time":0,"usage":{}}]}]}"#,
        )
        .unwrap();
        let report = build_report(&SummaryBiz::default(), &amt, &cost, 28800);
        assert_eq!(report.tokens_30d, 0);
        assert_eq!(report.requests_30d, 0);
        assert_eq!(report.models[0].tokens, 0);
    }

    #[test]
    fn deleted_keys_stay_visible_with_usage() {
        let amt: AmountBiz = serde_json::from_str(&amount_fixture()).unwrap();
        let mut amt = amt;
        amt.series[6].api_key.valid = false; // zed × flash key deleted
        let cost: CostBiz = serde_json::from_str(r#"{"data":[]}"#).unwrap();
        let report = build_report(&SummaryBiz::default(), &amt, &cost, 28800);
        let zed = report.keys.iter().find(|k| k.name == "zed").unwrap();
        assert!(!zed.valid);
        assert_eq!(zed.tokens, 12950); // still counted in totals
        assert_eq!(report.tokens_30d, 38850);
    }

    #[test]
    fn synthetic_balance_matches_report() {
        let report = DeepSeekUsageReport {
            currency: "CNY".into(),
            balance_paid: 41.69,
            balance_granted: 0.0,
            ..DeepSeekUsageReport::default()
        };
        let b = balance_from_report(&report);
        assert_eq!(b.provider, "DeepSeek");
        assert_eq!(b.currency, "CNY");
        assert_eq!(b.total, 41.69);
        assert_eq!(b.remaining, 41.69);
        let br = b.breakdown.unwrap();
        assert_eq!((br.paid, br.granted), (41.69, 0.0));
    }

    #[test]
    fn usage_range_covers_30_days_ending_tomorrow() {
        let (start, end, today) = range();
        assert_eq!(end - start, 30 * 86400);
        assert_eq!(end - today, 86400);
        let tz = time::UtcOffset::from_whole_seconds(28800).unwrap();
        let dt = time::OffsetDateTime::from_unix_timestamp(end)
            .unwrap()
            .to_offset(tz);
        assert_eq!((dt.hour(), dt.minute(), dt.second()), (0, 0, 0));
    }
}
