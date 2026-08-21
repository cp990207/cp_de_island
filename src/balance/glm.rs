use super::{Provider, ProviderError, ProviderResult, QuotaInfo, QuotaSet};
use serde::Deserialize;

pub struct GlmProvider;

impl GlmProvider {
    pub fn new() -> Self {
        Self
    }
}

/// GLM Coding Plan 用量查询返回结构。
/// 端点：GET https://open.bigmodel.cn/api/monitor/usage/quota/limit
/// 认证：Authorization: <API_TOKEN>（裸 key，不带 Bearer 前缀）。
/// 该端点与官方 glm-plan-usage 插件、cc-switch 社区脚本一致。
#[derive(Deserialize)]
struct GlmResponse {
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Option<GlmData>,
}

#[derive(Deserialize)]
struct GlmData {
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    limits: Vec<GlmLimit>,
}

#[derive(Deserialize)]
struct GlmLimit {
    /// "TOKENS_LIMIT"（旧 token 制套餐的 5h / weekly）或 "CREDIT_LIMIT"
    /// （2026-08 起信用制套餐的 5h / weekly），或 "TIME_LIMIT"（MCP 每月）
    #[serde(rename = "type")]
    kind: String,
    /// 已用百分比（可能缺省；有真实 usage/currentValue 时不用它）
    #[serde(default)]
    percentage: Option<u64>,
    /// 下次重置时间，毫秒时间戳（5h/weekly 两个对象按它升序区分）
    #[serde(default, rename = "nextResetTime")]
    next_reset_time: Option<i64>,
    /// 窗口总额度 / 已用 / 剩余（TIME_LIMIT 与 CREDIT_LIMIT 携带真实值）
    #[serde(default)]
    usage: Option<u64>,
    #[serde(default, rename = "currentValue")]
    current_value: Option<u64>,
    #[serde(default)]
    remaining: Option<u64>,
}

/// 把毫秒（非法时按秒）时间戳转成 Rfc3339，供面板 reset_label 复用。
fn ms_to_rfc3339(ts: i64) -> Option<String> {
    // 1000_000_000_000 以下视为秒（13 位才是毫秒）。
    let secs = if ts > 1_000_000_000_000 { ts / 1000 } else { ts };
    let t = time::OffsetDateTime::from_unix_timestamp(secs).ok()?;
    Some(t.format(&time::format_description::well_known::Rfc3339).ok()?)
}

/// 把"已用百分比"映射成 limit=100 的 QuotaInfo，方便复用 Kimi 的进度条渲染。
fn pct_quota(provider: &str, window: &str, pct: Option<u64>, reset_ts: Option<i64>) -> QuotaInfo {
    let used = pct.unwrap_or(0).min(100);
    QuotaInfo {
        provider: provider.into(),
        window: window.into(),
        limit: 100,
        used,
        remaining: 100 - used,
        reset_at: reset_ts.and_then(ms_to_rfc3339),
    }
}

/// 把一个 5h/weekly 窗口映射成 QuotaInfo。CREDIT_LIMIT（及部分
/// TOKENS_LIMIT）携带真实 usage/currentValue 计数，直接给出真额度；
/// 只有百分比时退回 limit=100 的伪额度。
fn window_quota(provider: &str, window: &str, l: &GlmLimit) -> QuotaInfo {
    if let Some(limit) = l.usage.filter(|&v| v > 0) {
        let used = l.current_value.unwrap_or(0);
        return QuotaInfo {
            provider: provider.into(),
            window: window.into(),
            limit,
            used,
            remaining: l.remaining.unwrap_or_else(|| limit.saturating_sub(used)),
            reset_at: l.next_reset_time.and_then(ms_to_rfc3339),
        };
    }
    pct_quota(provider, window, l.percentage, l.next_reset_time)
}

/// 把 limits 数组转成展示用额度：5h / weekly 窗口对（按 nextResetTime
/// 升序，较早重置的是 5h）+ MCP 每月窗口（TIME_LIMIT，若存在）。
fn parse_quotas(data: &GlmData) -> Vec<QuotaInfo> {
    let mut quotas = Vec::new();

    // 信用制套餐报 CREDIT_LIMIT，旧 token 制报 TOKENS_LIMIT，两种都认。
    let mut windows: Vec<&GlmLimit> = data
        .limits
        .iter()
        .filter(|l| l.kind == "TOKENS_LIMIT" || l.kind == "CREDIT_LIMIT")
        .collect();
    windows.sort_by_key(|l| l.next_reset_time.unwrap_or(0));
    if let Some(h5) = windows.first() {
        quotas.push(window_quota("GLM", "5h", h5));
    }
    if let Some(wk) = windows.get(1) {
        quotas.push(window_quota("GLM", "weekly", wk));
    }

    // TIME_LIMIT = MCP 每月次数。
    if let Some(mcp) = data.limits.iter().find(|l| l.kind == "TIME_LIMIT") {
        let limit = mcp.usage.unwrap_or(0);
        let used = mcp.current_value.unwrap_or(0);
        quotas.push(QuotaInfo {
            provider: "GLM".into(),
            window: "MCP".into(),
            limit,
            used,
            remaining: mcp.remaining.unwrap_or_else(|| limit.saturating_sub(used)),
            reset_at: None,
        });
    }
    quotas
}

#[async_trait::async_trait]
impl Provider for GlmProvider {
    fn name(&self) -> &str {
        "GLM"
    }

    async fn fetch(&self, api_key: &str) -> Result<ProviderResult, ProviderError> {
        let client = reqwest::Client::new();
        let resp = client
            .get("https://open.bigmodel.cn/api/monitor/usage/quota/limit")
            // GLM 的 monitor 端点用裸 key 鉴权，不带 "Bearer " 前缀。
            .header("Authorization", api_key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;

        if resp.status() == 401 || resp.status() == 403 {
            return Err(ProviderError::Auth("glm api key invalid or expired".into()));
        }

        let body: GlmResponse = resp
            .json()
            .await
            .map_err(|e| ProviderError::Parse(e.to_string()))?;

        if !body.success {
            return Err(ProviderError::Parse(format!(
                "glm api error: {}",
                body.msg.unwrap_or_else(|| "unknown error".into())
            )));
        }

        let data = body
            .data
            .ok_or_else(|| ProviderError::Parse("no usage data in response".into()))?;

        let quotas = parse_quotas(&data);
        Ok(ProviderResult::Quota(QuotaSet {
            plan: data.level,
            quotas,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-08 实测的信用制响应：TOKENS_LIMIT 已改名 CREDIT_LIMIT，
    /// usage=总额度、currentValue=已用，两个窗口按重置时间先后区分。
    #[test]
    fn credit_limits_map_to_5h_and_weekly_with_real_counters() {
        let body = r#"{"code":200,"msg":"操作成功","data":{"level":"lite","limits":[
            {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":431,"remaining":1568,"percentage":21,"nextResetTime":1787334531218},
            {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":10000,"currentValue":431,"remaining":9568,"percentage":4,"nextResetTime":1787920971998}]},"success":true}"#;
        let resp: GlmResponse = serde_json::from_str(body).unwrap();
        assert!(resp.success);
        let quotas = parse_quotas(resp.data.as_ref().unwrap());
        assert_eq!(quotas.len(), 2);
        assert_eq!(quotas[0].window, "5h");
        assert_eq!((quotas[0].used, quotas[0].limit, quotas[0].remaining), (431, 2000, 1568));
        assert!(quotas[0].reset_at.is_some());
        assert_eq!(quotas[1].window, "weekly");
        assert_eq!((quotas[1].used, quotas[1].limit, quotas[1].remaining), (431, 10000, 9568));
    }

    /// 只有百分比的旧 TOKENS_LIMIT 响应退回 limit=100 伪额度。
    #[test]
    fn percentage_only_token_limits_fall_back_to_pseudo_quota() {
        let body = r#"{"data":{"level":"pro","limits":[
            {"type":"TOKENS_LIMIT","percentage":17,"nextResetTime":1787334531218},
            {"type":"TOKENS_LIMIT","percentage":55,"nextResetTime":1787920971998}]},"success":true}"#;
        let resp: GlmResponse = serde_json::from_str(body).unwrap();
        let quotas = parse_quotas(resp.data.as_ref().unwrap());
        assert_eq!(quotas.len(), 2);
        assert_eq!(quotas[0].window, "5h");
        assert_eq!((quotas[0].used, quotas[0].limit), (17, 100));
        assert_eq!(quotas[1].window, "weekly");
        assert_eq!((quotas[1].used, quotas[1].limit), (55, 100));
    }

    #[test]
    fn time_limit_maps_to_monthly_mcp_window() {
        let body = r#"{"data":{"level":"max","limits":[
            {"type":"TIME_LIMIT","usage":100,"currentValue":30,"remaining":70,"nextResetTime":1789999999999}]},"success":true}"#;
        let resp: GlmResponse = serde_json::from_str(body).unwrap();
        let quotas = parse_quotas(resp.data.as_ref().unwrap());
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].window, "MCP");
        assert_eq!((quotas[0].used, quotas[0].limit, quotas[0].remaining), (30, 100, 70));
        assert_eq!(quotas[0].reset_at, None);
    }
}
