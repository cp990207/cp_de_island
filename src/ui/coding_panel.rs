//! The coding panel: one collapsible card per saved monitor instance (quota
//! bars, usage history, local token cost), plus the always-visible "Add
//! monitor" row. Fetch results come in via `BalanceState`; everything else
//! (card expand state, history view toggle, add-row draft) is panel-local.
//!
//! DeepSeek instances are account-based: the add row switches to an
//! account+password/token form, and expanded cards show platform usage
//! (per-day / per-model / per-key) plus an account-config section.

use super::format::{self, fmt_tokens};
use super::state::BalanceState;
use crate::balance::deepseek_usage::{self, Credential};
use crate::balance::{
    ProviderResult,
    kimi_local::{CostData, TokenCount},
    quota_history::CyclePeak,
};
use crate::storage;
use dioxus::prelude::*;
use std::collections::HashSet;

#[component]
pub fn CodingPanel(balance: BalanceState) -> Element {
    // Coding side: per-provider card expand state. Each provider card can be
    // expanded independently (multiple open at once); collapsed cards show a
    // compact 5h/weekly summary, expanded cards show the full detail block.
    let mut card_expanded = use_signal(HashSet::<String>::new);
    // Default-expand the first card in display order (Kimi first, then GLM,
    // …) once, when monitor data first arrives — the panel should open onto
    // real content, not a wall of collapsed rows. Manual toggles afterwards
    // are respected; removing every monitor re-arms the default.
    let mut did_default_expand = use_signal(|| false);
    use_effect(move || {
        let data = balance.data.read();
        let errs = balance.errors.read();
        if data.is_empty() && errs.is_empty() {
            if *did_default_expand.peek() {
                did_default_expand.set(false);
            }
            return;
        }
        if *did_default_expand.peek() {
            return;
        }
        let meta = balance.meta.read();
        let rank = |id: &str| meta.get(id).map_or(99, |s| format::provider_rank(s));
        let first = data
            .keys()
            .chain(errs.keys())
            .min_by_key(|id| (rank(id.as_str()), id.to_string()));
        if let Some(first) = first {
            card_expanded.write().insert(first.to_string());
            did_default_expand.set(true);
        }
    });
    // History chart view: false = 5h cycles, true = weekly cycles.
    let hist_weekly = use_signal(|| false);
    // Bumped whenever a provider key is saved or removed, so the
    // "saved keys" list re-reads from disk.
    let saved_keys_version = use_signal(|| 0u32);
    // Always-on "Add monitor" row pinned at the bottom of the panel (below
    // the scrollable card list): a one-line form (provider select + key
    // input + Add button) so there's always a visible entry point. The card
    // list only renders instances already saved, so without this row there'd
    // be no way to add the very first (or next, or duplicate) provider.
    // DeepSeek swaps the key input for account + password/token inputs.
    let add_provider = use_signal(|| String::from("Kimi"));
    let add_key = use_signal(String::new);
    let add_secret = use_signal(String::new);
    let add_busy = use_signal(|| false);
    let add_error = use_signal(String::new);

    rsx! {
        div {
            class: "coding-panel-shell",
            div {
                class: "coding-panel",
                onclick: move |evt: MouseEvent| evt.stop_propagation(),
                {
                    let data = balance.data.read();
                    let errs = balance.errors.read();
                    let meta = balance.meta.read();
                    // Instance list = successes ∪ failures ∪ known types, so
                    // a fetch that errored still has a card to show, and
                    // keyless DeepSeek instances (registered via meta only)
                    // render their account-config card even before their
                    // first successful usage fetch. Keys here are monitor
                    // instance ids (e.g. "glm-mon-2"), not provider names.
                    let mut ids: Vec<&String> = data.keys().collect();
                    for k in errs.keys() {
                        if !ids.contains(&k) {
                            ids.push(k);
                        }
                    }
                    for k in meta.keys() {
                        if !ids.contains(&k) {
                            ids.push(k);
                        }
                    }
                    if ids.is_empty() {
                        // Distinguish three cases when nothing is shown:
                        //  1. No monitor saved at all        -> "No API keys configured"
                        //  2. Monitor saved but fetch errored -> show the error message
                        //  3. Monitor saved, fetch in-flight  -> "Fetching balance..."
                        let monitors = storage::load_monitors();
                        let err = balance.last_error.read().clone();
                        if monitors.is_empty() {
                            rsx! {
                                div {
                                    class: "coding-empty",
                                    span { class: "coding-empty-icon", "⚡" }
                                    p { "No API keys configured." }
                                    p { "Add one below to get started." }
                                    AddMonitorRow {
                                        add_provider,
                                        add_key,
                                        add_secret,
                                        add_busy,
                                        add_error,
                                        saved_keys_version,
                                        balance,
                                    }
                                }
                            }
                        } else if !err.is_empty() {
                            rsx! {
                                div {
                                    class: "coding-empty",
                                    span { class: "coding-empty-icon", "⚠" }
                                    p { "Couldn't fetch balance:" }
                                    p { "{err}" }
                                    p { "Check the API key is valid and reachable." }
                                }
                            }
                        } else {
                            rsx! {
                                div {
                                    class: "coding-empty",
                                    span { class: "coding-empty-icon", "⏳" }
                                    p { "Fetching balance..." }
                                }
                            }
                        }
                    } else {
                        // Stable display order: by provider type (Kimi/GLM/
                        // DeepSeek/MiniMax), then by instance id so duplicate
                        // providers stay grouped and stable. Each instance is
                        // its own collapsible card (multiple open at once).
                        let meta_for_sort = meta.clone();
                        let mut sorted: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
                        sorted.sort_by(|a, b| {
                            let rank = |id: &str| {
                                meta_for_sort.get(id).map_or(99, |s| format::provider_rank(s))
                            };
                            rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
                        });
                        let _v = *saved_keys_version.read();
                        let monitors = storage::load_monitors();
                        rsx! {
                            div {
                                class: "provider-list",
                                for id in sorted {
                                    ProviderCard {
                                        key: "{id}",
                                        id: id.clone(),
                                        result: data.get(&id).cloned(),
                                        error: errs.get(&id).cloned(),
                                        pname: meta.get(&id).cloned().unwrap_or_default(),
                                        entry: monitors.iter().find(|m| m.id == id).cloned(),
                                        balance,
                                        card_expanded,
                                        hist_weekly,
                                        saved_keys_version,
                                    }
                                }
                            }
                            // Persistent one-line "Add monitor" entry pinned
                            // below the scrollable list, at the panel bottom:
                            // [provider select] [key] [Add]. Always visible —
                            // no dedup, so adding a second GLM (etc.) just
                            // works. DeepSeek shows account + password/token
                            // inputs instead of the single key input.
                            AddMonitorRow {
                                add_provider,
                                add_key,
                                add_secret,
                                add_busy,
                                add_error,
                                saved_keys_version,
                                balance,
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Mask an API key for display: first 4 + last 3 chars, or bullets when too
/// short to be worth revealing.
fn mask_key(key: &str) -> String {
    if key.len() <= 8 {
        "••••".to_string()
    } else {
        format!("{}…{}", &key[..4], &key[key.len() - 3..])
    }
}

/// One provider card: header (icon, title, quick summary, key dot, chevron)
/// plus, when open, the detail block — error banner, quota bars, usage
/// history chart, local token cost, DeepSeek platform usage, and inline key
/// / account management.
#[component]
fn ProviderCard(
    id: String,
    result: Option<ProviderResult>,
    error: Option<String>,
    /// Provider TYPE name for this instance (e.g. "GLM"); duplicate instances
    /// share the title and are told apart by the masked key in the body.
    pname: String,
    /// The saved monitor entry (API key + optional DeepSeek account fields).
    entry: Option<storage::MonitorEntry>,
    balance: BalanceState,
    card_expanded: Signal<HashSet<String>>,
    hist_weekly: Signal<bool>,
    saved_keys_version: Signal<u32>,
) -> Element {
    let mut card_expanded = card_expanded;
    let mut hist_weekly = hist_weekly;
    let saved_keys_version = saved_keys_version;

    let is_open = card_expanded.read().contains(&id);
    let err_msg = error;
    let icon_letter = match pname.as_str() {
        "Kimi" => "K",
        "DeepSeek" => "DS",
        "MiniMax" => "MM",
        "GLM" => "G",
        _ => "?",
    };
    let icon_class = match pname.as_str() {
        "Kimi" => "provider-card-icon kimi",
        "DeepSeek" => "provider-card-icon deepseek",
        "MiniMax" => "provider-card-icon minimax",
        "GLM" => "provider-card-icon glm",
        _ => "provider-card-icon",
    };
    // Compact collapsed summary: first two quota windows (5h + weekly) as
    // "5h 20% · 7d 55%".
    let quick = result.as_ref().and_then(|r| match r {
        ProviderResult::Quota(qs) => {
            let line = qs
                .quotas
                .iter()
                .take(2)
                .map(|q| {
                    let w = if q.window == "weekly" { "7d" } else { q.window.as_str() };
                    format!("{w} {:.0}%", format::quota_pct(q))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            if line.is_empty() { None } else { Some(line) }
        }
        ProviderResult::Balance(b) => Some(format!("{:.2}", b.remaining)),
        ProviderResult::Both { balance: b, .. } => Some(format!("{:.2}", b.remaining)),
    });
    let id_for_toggle = id.clone();
    // Card title shows the provider TYPE name (e.g. "GLM"); duplicate
    // instances share the title and are told apart by the masked key.
    let title = pname.clone();
    // Pre-compute the cost view + history for this provider so the detail
    // block below stays uniform.
    let weekly_view = *hist_weekly.read();
    let kimi_hist = balance.kimi_history.read();
    let glm_hist = balance.glm_history.read();
    let kimi_cost_r = balance.kimi_cost.read();
    let zcode_cost_r = balance.zcode_cost.read();
    let is_kimi = pname == "Kimi";
    let is_glm = pname == "GLM";
    let is_deepseek = pname == "DeepSeek";
    let hist_peaks: Vec<CyclePeak> = if is_kimi {
        if weekly_view {
            kimi_hist.weekly.clone()
        } else {
            kimi_hist.session.clone()
        }
    } else if is_glm {
        if weekly_view {
            glm_hist.weekly.clone()
        } else {
            glm_hist.session.clone()
        }
    } else {
        Vec::new()
    };
    // Cost report as trait object for uniform render.
    let cost_opt: Option<&dyn CostData> = if is_kimi {
        kimi_cost_r.as_ref().map(|r| r as &dyn CostData)
    } else if is_glm {
        zcode_cost_r.as_ref().map(|r| r as &dyn CostData)
    } else {
        None
    };
    let cost_max = cost_opt
        .map(|r| r.daily().iter().map(|(_, d)| d.cost).fold(0.0f64, f64::max).max(1e-9))
        .unwrap_or(1e-9);
    let total_source_reqs: u64 = cost_opt
        .map(|r| r.by_source().iter().map(|s| s.requests).sum())
        .unwrap_or(0);
    let cost_title = if is_glm { "Token cost (est.) · ZCode" } else { "Token cost (est.)" };

    // Daily-tokens chart: model filter (None = all models) applied over the
    // report's per-day per-model buckets; the stacked bars then always show
    // input/output/cache for the chosen slice.
    let mut model_filter = use_signal(|| Option::<String>::None);
    // Hovered/pinned value bubble per chart, as (index into the chart's
    // series, pinned-by-click). Hover shows the value immediately; click
    // pins it so it survives the mouse leaving the chart; clicking the
    // same point again unpins.
    let mut hist_tip = use_signal(|| Option::<(usize, bool)>::None);
    let mut tok_tip = use_signal(|| Option::<(usize, bool)>::None);
    let mut line_tip = use_signal(|| Option::<(usize, bool)>::None);
    let hist_tip_state = *hist_tip.read();
    let tok_tip_state = *tok_tip.read();
    let line_tip_state = *line_tip.read();
    let active_model = model_filter.read().clone();
    let chart_days: Vec<(String, TokenCount)> = cost_opt
        .map(|r| match active_model.as_deref() {
            None => r
                .daily()
                .iter()
                .map(|(d, s)| (d.clone(), s.tokens))
                .collect(),
            Some(m) => r
                .daily_models()
                .iter()
                .map(|(d, v)| {
                    let t = v
                        .iter()
                        .find(|(n, _)| n == m)
                        .map(|(_, t)| *t)
                        .unwrap_or_default();
                    (d.clone(), t)
                })
                .collect(),
        })
        .unwrap_or_default();
    let tok_max = chart_days
        .iter()
        .map(|(_, t)| t.total())
        .fold(0u64, u64::max)
        .max(1);
    // Daily-cost line chart: SVG points on a 300x56 viewBox, 4px/6px padding.
    let line_pts: Vec<(f64, f64, String, f64)> = cost_opt
        .map(|r| {
            let daily = r.daily();
            let n = daily.len();
            daily
                .iter()
                .enumerate()
                .map(|(i, (day, d))| {
                    let x = 4.0 + if n > 1 { i as f64 / (n - 1) as f64 * 292.0 } else { 146.0 };
                    let y = 50.0 - (d.cost / cost_max) * 44.0;
                    (x, y, day.clone(), d.cost)
                })
                .collect()
        })
        .unwrap_or_default();
    let line_points: String = line_pts
        .iter()
        .map(|(x, y, _, _)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" ");
    let line_has_cost = line_pts.iter().any(|(_, _, _, c)| *c > 0.0);
    let line_first = line_pts.first().map(|(_, _, d, _)| d.clone());
    let line_last = line_pts.last().map(|(_, _, d, _)| d.clone());

    // DeepSeek: platform usage report + per-instance error state.
    let ds_usage = if is_deepseek {
        balance.deepseek_usage.read().get(&id).cloned()
    } else {
        None
    };
    let ds_err = if is_deepseek {
        balance.deepseek_usage_err.read().get(&id).cloned()
    } else {
        None
    };
    let ds_expired = ds_err
        .as_deref()
        .is_some_and(|e| e.contains(deepseek_usage::TOKEN_EXPIRED));
    // Account config: unconfigured (or legacy key-only) instances show the
    // same account + password/token form as the add row.
    let account_user = entry.as_ref().and_then(|e| e.account_user.clone());
    let account_pass = entry.as_ref().and_then(|e| e.account_pass.clone());
    let has_key = entry.as_ref().is_some_and(|e| !e.key.trim().is_empty());
    let masked_key = entry.as_ref().map(|e| mask_key(&e.key));
    let dot_class = if account_user.is_some() {
        if ds_err.is_none() { "on" } else { "warn" }
    } else {
        "off"
    };
    // Account-config draft state (per card).
    let mut acct_user = use_signal(String::new);
    let mut acct_secret = use_signal(String::new);
    let acct_busy = use_signal(|| false);
    let acct_error = use_signal(String::new);
    let acct_user_value = acct_user.read().clone();
    let acct_secret_value = acct_secret.read().clone();

    rsx! {
        div {
            class: if is_open { "coding-card open" } else { "coding-card" },
            key: "{id}",
            div {
                class: "coding-card-header",
                onclick: move |_| {
                    let mut s = card_expanded.write();
                    if s.contains(&id_for_toggle) {
                        s.remove(&id_for_toggle);
                    } else {
                        s.insert(id_for_toggle.clone());
                    }
                },
                div { class: "{icon_class}", "{icon_letter}" }
                span { class: "coding-card-title", "{title}" }
                if !is_open {
                    if let Some(ref e) = err_msg {
                        span { class: "coding-card-quick danger", title: "{e}", "⚠ fetch failed" }
                    } else if let Some(q) = quick {
                        span { class: "coding-card-quick", "{q}" }
                    } else {
                        span { class: "coding-card-quick", "—" }
                    }
                }
                span {
                    class: if has_key { "coding-card-key-dot on" } else { "coding-card-key-dot off" },
                    title: if has_key { "API key configured" } else { "No API key" },
                }
                span { class: "coding-card-chevron", "▸" }
            }
            if is_open {
                div {
                    class: "coding-card-body",
                    // Error banner when fetch failed.
                    if let Some(ref e) = err_msg {
                        div { class: "coding-card-error",
                            span { "⚠ {e}" }
                        }
                    }
                    // Quota windows with progress bars.
                    if let Some(ProviderResult::Quota(qs)) = &result {
                        if let Some(ref plan) = qs.plan {
                            span { class: "provider-summary-plan", "{plan}" }
                        }
                        for q in &qs.quotas {
                            {
                                let pct = format::quota_pct(q);
                                rsx! {
                                    div { class: "kimi-quota-row", key: "{q.window}",
                                        div { class: "kimi-quota-head",
                                            span { class: "kimi-quota-window", "{q.window}" }
                                            span { class: "kimi-quota-nums", "{q.used}/{q.limit} · {pct:.0}%" }
                                            if let Some(ref reset) = q.reset_at {
                                                span { class: "kimi-quota-reset", "↻ {format::reset_label(reset)}" }
                                            }
                                        }
                                        div { class: "provider-bar",
                                            div { class: format::bar_class(pct), style: "width: {pct:.0}%;" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Per-cycle usage history (5h / weekly peaks). Bars sit
                    // inside full-height hit columns, so hovering anywhere
                    // over a cycle (or clicking to pin) shows its numbers.
                    if !hist_peaks.is_empty() {
                        div { class: "kimi-block",
                            div { class: "kimi-block-head",
                                span { class: "kimi-block-title", "Usage history" }
                                div { class: "kimi-toggle",
                                    button {
                                        class: if weekly_view { "" } else { "on" },
                                        onclick: move |_| {
                                            hist_weekly.set(false);
                                            hist_tip.set(None);
                                        },
                                        "5h"
                                    }
                                    button {
                                        class: if weekly_view { "on" } else { "" },
                                        onclick: move |_| {
                                            hist_weekly.set(true);
                                            hist_tip.set(None);
                                        },
                                        "7d"
                                    }
                                }
                            }
                            div {
                                class: "kimi-chart hoverable",
                                onmouseleave: move |_| {
                                    if !(*hist_tip.read()).map(|(_, p)| p).unwrap_or(false) {
                                        hist_tip.set(None);
                                    }
                                },
                                for (i, peak) in hist_peaks.iter().enumerate() {
                                    div {
                                        class: if hist_tip_state.is_some_and(|(j, _)| j == i) {
                                            "kimi-chart-hit active"
                                        } else {
                                            "kimi-chart-hit"
                                        },
                                        key: "{i}",
                                        onmouseenter: move |_| hist_tip.set(Some((i, false))),
                                        onclick: move |_| {
                                            let pinned = *hist_tip.read() == Some((i, true));
                                            hist_tip.set(if pinned { None } else { Some((i, true)) });
                                        },
                                        div {
                                            class: "kimi-chart-bar",
                                            style: "height: {peak.pct:.0}%;",
                                        }
                                    }
                                }
                                if let Some((i, p)) = hist_tip_state
                                    .and_then(|(i, _)| hist_peaks.get(i).map(|p| (i, p)))
                                {
                                    {
                                        let at = (i as f64 + 0.5) / hist_peaks.len() as f64 * 100.0;
                                        let mut detail = format!("peak {:.0}%", p.pct);
                                        if p.limit > 0 {
                                            detail.push_str(&format!(
                                                " · {}/{}",
                                                fmt_tokens(p.used),
                                                fmt_tokens(p.limit)
                                            ));
                                        }
                                        rsx! {
                                            ChartTip {
                                                at,
                                                title: format!("ends {}", format::reset_label(&p.reset)),
                                                detail,
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Token usage & equivalent cost.
                    if let Some(report) = cost_opt {
                        div { class: "kimi-block",
                            div { class: "kimi-block-head",
                                span { class: "kimi-block-title", "{cost_title}" }
                            }
                            div { class: "kimi-cost-grid",
                                div { class: "kimi-cost-cell",
                                    span { class: "kimi-cost-value", "¥{report.today_cost():.2}" }
                                    span { class: "kimi-cost-label", "Today" }
                                }
                                div { class: "kimi-cost-cell",
                                    span { class: "kimi-cost-value", "{fmt_tokens(report.today_tokens().total())}" }
                                    span { class: "kimi-cost-label", "today tokens" }
                                }
                                div { class: "kimi-cost-cell",
                                    span { class: "kimi-cost-value", "¥{report.month_cost():.2}" }
                                    span { class: "kimi-cost-label", "30 days" }
                                }
                                div { class: "kimi-cost-cell",
                                    span { class: "kimi-cost-value", "{fmt_tokens(report.month_tokens().total())}" }
                                    span { class: "kimi-cost-label", "30d tokens" }
                                }
                            }
                            // Today's spend split by model (cost share bar).
                            if !report.today_by_model().is_empty() {
                                span { class: "kimi-block-title", "Today by model" }
                                for m in report.today_by_model() {
                                    {
                                        let tc = report.today_cost();
                                        let tt = report.today_tokens().total();
                                        let w = if tc > 0.0 {
                                            m.cost / tc * 100.0
                                        } else if tt > 0 {
                                            m.tokens.total() as f64 / tt as f64 * 100.0
                                        } else {
                                            0.0
                                        };
                                        let cache = m.tokens.cache_read + m.tokens.cache_write;
                                        rsx! {
                                            div { class: "zcode-dim-row", key: "{m.name}",
                                                span { class: "zcode-dim-name", title: "{m.name}", "{m.name}" }
                                                div { class: "zcode-dim-bar",
                                                    div { class: "zcode-dim-bar-fill kimi", style: "width: {w:.0}%;" }
                                                }
                                                span { class: "zcode-dim-meta",
                                                    "{m.requests} reqs · In {fmt_tokens(m.tokens.input)} · Out {fmt_tokens(m.tokens.output)} · Cache {fmt_tokens(cache)} · ¥{m.cost:.2}"
                                                }
                                            }
                                        }
                                    }
                                }
                                span { class: "kimi-cost-today", "{report.today_requests()} reqs today" }
                            }
                        }
                        // Daily tokens, stacked input/output/cache; the chips
                        // filter the whole chart down to a single model.
                        if !report.daily().is_empty() {
                            div { class: "kimi-block",
                                div { class: "kimi-block-head",
                                    span { class: "kimi-block-title", "Daily tokens" }
                                    if !report.model_names().is_empty() {
                                        div { class: "kimi-chips",
                                            button {
                                                class: if active_model.is_none() { "kimi-chip on" } else { "kimi-chip" },
                                                onclick: move |_| model_filter.set(None),
                                                "All"
                                            }
                                            for name in report.model_names() {
                                                {
                                                    let name = name.clone();
                                                    let name_set = name.clone();
                                                    let on = active_model.as_deref() == Some(name.as_str());
                                                    rsx! {
                                                        button {
                                                            key: "{name}",
                                                            class: if on { "kimi-chip on" } else { "kimi-chip" },
                                                            onclick: move |_| model_filter.set(Some(name_set.clone())),
                                                            "{name}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                div {
                                    class: "kimi-chart-stack hoverable",
                                    onmouseleave: move |_| {
                                        if !(*tok_tip.read()).map(|(_, p)| p).unwrap_or(false) {
                                            tok_tip.set(None);
                                        }
                                    },
                                    for (i, (day, t)) in chart_days.iter().enumerate() {
                                        {
                                            let cache = t.cache_read + t.cache_write;
                                            let hi = t.input as f64 / tok_max as f64 * 100.0;
                                            let ho = t.output as f64 / tok_max as f64 * 100.0;
                                            let hc = cache as f64 / tok_max as f64 * 100.0;
                                            let on = tok_tip_state.is_some_and(|(j, _)| j == i);
                                            rsx! {
                                                div {
                                                    class: if on { "kimi-chart-col active" } else { "kimi-chart-col" },
                                                    key: "{day}",
                                                    onmouseenter: move |_| tok_tip.set(Some((i, false))),
                                                    onclick: move |_| {
                                                        let pinned = *tok_tip.read() == Some((i, true));
                                                        tok_tip.set(if pinned { None } else { Some((i, true)) });
                                                    },
                                                    if t.input > 0 {
                                                        div { class: "kimi-chart-seg in", style: "height: {hi:.1}%;" }
                                                    }
                                                    if t.output > 0 {
                                                        div { class: "kimi-chart-seg out", style: "height: {ho:.1}%;" }
                                                    }
                                                    if cache > 0 {
                                                        div { class: "kimi-chart-seg cache", style: "height: {hc:.1}%;" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some((i, (day, t))) = tok_tip_state
                                        .and_then(|(i, _)| chart_days.get(i).map(|d| (i, d)))
                                    {
                                        {
                                            let cache = t.cache_read + t.cache_write;
                                            let at = (i as f64 + 0.5) / chart_days.len() as f64 * 100.0;
                                            let title = match active_model.as_deref() {
                                                Some(m) => format!("{day} · {m}"),
                                                None => day.clone(),
                                            };
                                            rsx! {
                                                ChartTip {
                                                    at,
                                                    title,
                                                    detail: format!(
                                                        "In {} · Out {} · Cache {} · Σ {}",
                                                        fmt_tokens(t.input),
                                                        fmt_tokens(t.output),
                                                        fmt_tokens(cache),
                                                        fmt_tokens(t.total()),
                                                    ),
                                                }
                                            }
                                        }
                                    }
                                }
                                div { class: "kimi-legend",
                                    span { class: "kimi-legend-item", span { class: "kimi-dot in" } "In" }
                                    span { class: "kimi-legend-item", span { class: "kimi-dot out" } "Out" }
                                    span { class: "kimi-legend-item", span { class: "kimi-dot cache" } "Cache" }
                                }
                            }
                        }
                        // Daily cost as a line chart over the same 30-day window.
                        if line_has_cost {
                            div { class: "kimi-block",
                                div { class: "kimi-block-head",
                                    span { class: "kimi-block-title", "Daily cost" }
                                    span { class: "kimi-line-peak", "peak ¥{cost_max:.2}" }
                                }
                                div {
                                    class: "kimi-line-chart hoverable",
                                    onmouseleave: move |_| {
                                        if !(*line_tip.read()).map(|(_, p)| p).unwrap_or(false) {
                                            line_tip.set(None);
                                        }
                                    },
                                    svg {
                                        view_box: "0 0 300 56",
                                        preserve_aspect_ratio: "none",
                                        polyline { points: "{line_points}" }
                                        if let Some((x, _, _, _)) = line_tip_state
                                            .and_then(|(i, _)| line_pts.get(i))
                                        {
                                            line {
                                                class: "kimi-line-guide",
                                                x1: "{x:.1}",
                                                x2: "{x:.1}",
                                                y1: "0",
                                                y2: "56",
                                            }
                                        }
                                        for (i, (x, y, day, _)) in line_pts.iter().enumerate() {
                                            circle {
                                                key: "{day}",
                                                cx: "{x:.1}",
                                                cy: "{y:.1}",
                                                r: "2.5",
                                                class: if line_tip_state.is_some_and(|(j, _)| j == i) {
                                                    "active"
                                                } else {
                                                    ""
                                                },
                                            }
                                        }
                                    }
                                    // Hit overlay above the svg: one full-height
                                    // div per day. The hover/pin interaction lives
                                    // on plain HTML divs (same as the other
                                    // charts) because mouse events on svg child
                                    // elements don't fire reliably in WebView2.
                                    div { class: "kimi-line-hits",
                                        for (i, (_, _, day, _)) in line_pts.iter().enumerate() {
                                            div {
                                                class: if line_tip_state.is_some_and(|(j, _)| j == i) {
                                                    "kimi-line-hit active"
                                                } else {
                                                    "kimi-line-hit"
                                                },
                                                key: "hit-{day}",
                                                onmouseenter: move |_| line_tip.set(Some((i, false))),
                                                onclick: move |_| {
                                                    let pinned = *line_tip.read() == Some((i, true));
                                                    line_tip.set(if pinned { None } else { Some((i, true)) });
                                                },
                                            }
                                        }
                                    }
                                    if let Some((_, (x, _, day, c))) = line_tip_state
                                        .and_then(|(i, _)| line_pts.get(i).map(|p| (i, p)))
                                    {
                                        {
                                            rsx! {
                                                ChartTip {
                                                    at: x / 300.0 * 100.0,
                                                    title: day.clone(),
                                                    detail: format!("¥{c:.2}"),
                                                }
                                            }
                                        }
                                    }
                                }
                                div { class: "kimi-line-scale",
                                    if let Some(f) = &line_first {
                                        span { "{f}" }
                                    }
                                    if let Some(l) = &line_last {
                                        span { "{l}" }
                                    }
                                }
                            }
                        }
                        // Request source distribution (ZCode only).
                        if !report.by_source().is_empty() {
                            div { class: "kimi-block",
                                div { class: "kimi-block-head",
                                    span { class: "kimi-block-title", "By source" }
                                }
                                for s in report.by_source() {
                                    {
                                        let pct = if total_source_reqs > 0 {
                                            s.requests as f64 / total_source_reqs as f64 * 100.0
                                        } else { 0.0 };
                                        rsx! {
                                            div { class: "zcode-dim-row", key: "{s.name}",
                                                span { class: "zcode-dim-name", "{s.name}" }
                                                div { class: "zcode-dim-bar",
                                                    div { class: "zcode-dim-bar-fill glm", style: "width: {pct:.0}%;" }
                                                }
                                                span { class: "zcode-dim-meta", "{s.requests} · {pct:.0}% · {fmt_tokens(s.tokens.total())}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // ---- DeepSeek platform usage (account token based) ----
                    if is_deepseek {
                        if let Some(ref e) = ds_err {
                            div { class: if ds_expired { "coding-card-error warn" } else { "coding-card-error" },
                                span { "⚠ {e}" }
                            }
                        }
                        // Balance grid: 余额 / 其中充值 / 其中赠送. For keyless
                        // instances this is the synthesized Balance entry from
                        // the usage summary wallets — same display path.
                        if let Some(ProviderResult::Balance(b)) = &result {
                            if let Some(breakdown) = &b.breakdown {
                                {
                                    let sym = format::currency_symbol(&b.currency);
                                    rsx! {
                                        div { class: "kimi-block",
                                            div { class: "kimi-block-head",
                                                span { class: "kimi-block-title", "Balance" }
                                            }
                                            div { class: "kimi-cost-grid",
                                                div { class: "kimi-cost-cell",
                                                    span { class: "kimi-cost-value", "{sym}{b.total:.2}" }
                                                    span { class: "kimi-cost-label", "Balance" }
                                                }
                                                div { class: "kimi-cost-cell",
                                                    span { class: "kimi-cost-value", "{sym}{breakdown.paid:.2}" }
                                                    span { class: "kimi-cost-label", "Top-up" }
                                                }
                                                div { class: "kimi-cost-cell",
                                                    span { class: "kimi-cost-value", "{sym}{breakdown.granted:.2}" }
                                                    span { class: "kimi-cost-label", "Granted" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(report) = &ds_usage {
                            {
                                let sym = format::currency_symbol(&report.currency);
                                let max_cost = report
                                    .days
                                    .iter()
                                    .map(|d| d.cost)
                                    .fold(0.0f64, f64::max)
                                    .max(1e-9);
                                let has_usage = report.days.iter().any(|d| d.cost > 0.0);
                                rsx! {
                                // Overview: today / 30d cost, tokens, requests.
                                div { class: "kimi-block",
                                    div { class: "kimi-block-head",
                                        span { class: "kimi-block-title", "Usage (platform) · 30d" }
                                    }
                                    div { class: "kimi-cost-grid",
                                        div { class: "kimi-cost-cell",
                                            span { class: "kimi-cost-value", "{sym}{report.today_cost:.2}" }
                                            span { class: "kimi-cost-label", "Today" }
                                        }
                                        div { class: "kimi-cost-cell",
                                            span { class: "kimi-cost-value", "{sym}{report.cost_30d:.2}" }
                                            span { class: "kimi-cost-label", "30 days" }
                                        }
                                        div { class: "kimi-cost-cell",
                                            span { class: "kimi-cost-value", "{fmt_tokens(report.tokens_30d)}" }
                                            span { class: "kimi-cost-label", "30d tokens" }
                                        }
                                        div { class: "kimi-cost-cell",
                                            span { class: "kimi-cost-value", "{report.requests_30d}" }
                                            span { class: "kimi-cost-label", "30d requests" }
                                        }
                                    }
                                    // Per-day cost bars.
                                    if has_usage {
                                        div { class: "kimi-chart cost",
                                            for d in &report.days {
                                                {
                                                    let h = (d.cost / max_cost * 100.0).round().max(2.0) as u64;
                                                    rsx! {
                                                        div {
                                                            class: "kimi-chart-bar cost",
                                                            key: "{d.date}",
                                                            style: "height: {h}%;",
                                                            title: "{d.date}: {sym}{d.cost:.2} · {fmt_tokens(d.tokens)} tokens · {d.requests} reqs",
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        span { class: "kimi-empty", "No usage in the last 30 days." }
                                    }
                                }
                                // Cost share by model, with cache hit rate.
                                if !report.models.is_empty() {
                                    div { class: "kimi-block",
                                        div { class: "kimi-block-head",
                                            span { class: "kimi-block-title", "By model" }
                                        }
                                        for m in &report.models {
                                            {
                                                let w = if report.cost_30d > 0.0 {
                                                    m.cost / report.cost_30d * 100.0
                                                } else {
                                                    0.0
                                                };
                                                let hit = if m.cache_hit_rate > 0.0 {
                                                    format!("hit {:.1}%", m.cache_hit_rate * 100.0)
                                                } else {
                                                    "hit --".to_string()
                                                };
                                                rsx! {
                                                    div { class: "zcode-dim-row", key: "{m.model}",
                                                        span { class: "zcode-dim-name", "{m.model}" }
                                                        div { class: "zcode-dim-bar",
                                                            div { class: "zcode-dim-bar-fill deepseek", style: "width: {w:.0}%;" }
                                                        }
                                                        span { class: "zcode-dim-meta", "{m.requests} reqs · {fmt_tokens(m.tokens)} tok · {hit} · {sym}{m.cost:.2}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // Cost share by API key; deleted keys greyed out.
                                if !report.keys.is_empty() {
                                    div { class: "kimi-block",
                                        div { class: "kimi-block-head",
                                            span { class: "kimi-block-title", "By API key" }
                                        }
                                        for k in &report.keys {
                                            {
                                                let w = if report.cost_30d > 0.0 {
                                                    k.cost / report.cost_30d * 100.0
                                                } else {
                                                    0.0
                                                };
                                                let label = if k.masked.is_empty() {
                                                    k.name.clone()
                                                } else {
                                                    format!("{} ({})", k.name, k.masked)
                                                };
                                                rsx! {
                                                    div { class: "zcode-dim-row", key: "{k.name}",
                                                        span {
                                                            class: if k.valid { "zcode-dim-name" } else { "zcode-dim-name invalid" },
                                                            "{label}"
                                                        }
                                                        div { class: "zcode-dim-bar",
                                                            div { class: "zcode-dim-bar-fill deepseek", style: "width: {w:.0}%;" }
                                                        }
                                                span { class: "zcode-dim-meta", "{k.requests} reqs · {fmt_tokens(k.tokens)} tok · {sym}{k.cost:.2}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                        }
                    // Inline key management for this instance. Cards only render for
                    // already-saved instances, so this is always the "configured" branch:
                    // masked key + Re-fetch + Remove. Adding a new instance (incl. a
                    // duplicate provider) happens via the Add row at the list bottom.
                    div { class: "card-key-row",
                        if has_key {
                            if let Some(m) = masked_key {
                                span { class: "card-key-masked", "{m}" }
                            }
                        }
                        button {
                            class: "card-key-btn",
                            title: "Re-fetch",
                            onclick: move |_| {
                                spawn(async move {
                                    balance.refresh().await;
                                    if is_deepseek {
                                        balance.refresh_deepseek().await;
                                    }
                                });
                            },
                            "↻"
                        }
                        button {
                            class: "card-key-btn danger",
                            title: "Remove",
                            onclick: { let id = id.clone(); move |_| {
                                remove_monitor_instance(&id, &pname, balance, saved_keys_version);
                            } },
                            "✕"
                        }
                    }
                    // DeepSeek account config (below the API key row).
                    if is_deepseek {
                        if account_user.is_none() {
                            div { class: "kimi-empty", "登录平台账号后可查看按天/按模型/按 key 用量" }
                        }
                        div { class: "card-key-row",
                            if let Some(user) = &account_user {
                                span { class: "card-key-masked", "{format::mask_account(user)}" }
                                span {
                                    class: "coding-card-key-dot {dot_class}",
                                    title: if ds_expired {
                                        "登录态过期，请重新登录或粘贴 token"
                                    } else if account_user.is_some() {
                                        "平台账号已配置"
                                    } else {
                                        "未配置平台账号"
                                    },
                                }
                                if account_pass.is_some() {
                                    button {
                                        class: "card-key-btn",
                                        title: "Clear the token and re-login with the password",
                                        onclick: { let id = id.clone(); move |_| {
                                            relogin_account(&id, balance, saved_keys_version);
                                        } },
                                        "重新登录"
                                    }
                                }
                                button {
                                    class: "card-key-btn danger",
                                    title: "清除账号凭据（保留 API key）",
                                    onclick: { let id = id.clone(); move |_| {
                                        clear_card_account(&id, balance, saved_keys_version);
                                    } },
                                    "清除账号"
                                }
                            } else {
                                input {
                                    class: "card-key-input",
                                    value: "{acct_user_value}",
                                    placeholder: "手机号或邮箱",
                                    oninput: move |evt| acct_user.set(evt.value()),
                                }
                                input {
                                    class: "card-key-input",
                                    r#type: "password",
                                    value: "{acct_secret_value}",
                                    placeholder: "密码，或粘贴的 token",
                                    oninput: move |evt| acct_secret.set(evt.value()),
                                    onkeydown: { let id = id.clone(); move |evt| {
                                        if evt.key() == Key::Enter {
                                            save_card_account(
                                                &id,
                                                &acct_user.read().clone(),
                                                &acct_secret.read().clone(),
                                                acct_busy,
                                                acct_error,
                                                saved_keys_version,
                                                balance,
                                            );
                                        }
                                    } },
                                }
                                button {
                                    class: "card-key-btn primary",
                                    onclick: { let id = id.clone(); move |_| {
                                        save_card_account(
                                            &id,
                                            &acct_user.read().clone(),
                                            &acct_secret.read().clone(),
                                            acct_busy,
                                            acct_error,
                                            saved_keys_version,
                                            balance,
                                        );
                                    } },
                                    if *acct_busy.read() { "登录中…" } else { "登录并保存" }
                                }
                            }
                        }
                        if !acct_error.read().is_empty() {
                            span { class: "add-hint error", "{acct_error.read()}" }
                        }
                    }
                }
            }
        }
    }
}

/// Floating value readout for the mini charts (usage history, daily tokens,
/// daily cost). Anchored at `at`% of the chart width and clamped near the
/// edges so the bubble never leaves the chart; `title` is the context line
/// (cycle end / date), `detail` the numbers. Rendered inside the chart's
/// `hoverable` container, which is position:relative.
#[component]
fn ChartTip(at: f64, title: String, detail: String) -> Element {
    let class = if at < 22.0 {
        "chart-tip tip-left"
    } else if at > 78.0 {
        "chart-tip tip-right"
    } else {
        "chart-tip"
    };
    rsx! {
        div {
            class: "{class}",
            style: "left: {at:.1}%;",
            if !title.is_empty() {
                span { class: "chart-tip-title", "{title}" }
            }
            span { class: "chart-tip-detail", "{detail}" }
        }
    }
}

/// Persist the add-row draft as a new monitor instance, bump the saved-keys
/// version, and kick off a fresh fetch so the instance appears as a card.
/// Shared by the Enter key and the Add button.
fn submit_monitor_key(
    add_provider: Signal<String>,
    mut add_key: Signal<String>,
    mut saved_keys_version: Signal<u32>,
    balance: BalanceState,
) {
    let k = add_key.read().trim().to_string();
    if k.is_empty() {
        return;
    }
    let prov = add_provider.read().clone();
    storage::save_monitor(&prov, &k);
    add_key.set(String::new());
    saved_keys_version.set(saved_keys_version() + 1);
    spawn(async move {
        balance.refresh().await;
    });
}

/// DeepSeek add-row submit: identify the secret (password or pasted token)
/// via the platform, then save the account monitor and kick off the usage
/// fetch immediately (not waiting for the 10-minute poller beat). The Add
/// button spins while identifying; failures show as red text and nothing is
/// persisted.
fn submit_deepseek_account(
    add_key: Signal<String>,
    add_secret: Signal<String>,
    mut add_busy: Signal<bool>,
    mut add_error: Signal<String>,
    saved_keys_version: Signal<u32>,
    balance: BalanceState,
) {
    let user = add_key.read().trim().to_string();
    let secret = add_secret.read().trim().to_string();
    if user.is_empty() || secret.is_empty() {
        return;
    }
    add_busy.set(true);
    add_error.set(String::new());
    let device_id = storage::get_or_create_device_id();
    spawn(async move {
        let mut add_key = add_key;
        let mut add_secret = add_secret;
        let mut add_busy = add_busy;
        let mut add_error = add_error;
        let mut saved_keys_version = saved_keys_version;
        let result = deepseek_usage::identify_credential(&user, &secret, &device_id).await;
        add_busy.set(false);
        match result {
            Ok(Credential::Password { token, .. }) => {
                storage::save_account_monitor("DeepSeek", &user, Some(&secret), &token);
            }
            Ok(Credential::Token) => {
                storage::save_account_monitor("DeepSeek", &user, None, &secret);
            }
            Err(e) => {
                add_error.set(e.to_string());
                return;
            }
        }
        add_key.set(String::new());
        add_secret.set(String::new());
        saved_keys_version.set(saved_keys_version() + 1);
        balance.refresh_deepseek().await;
    });
}

/// Card-level "登录并保存": identify the entered credential and attach it to
/// the existing instance (unlike the add row, which creates a new one).
fn save_card_account(
    id: &str,
    user: &str,
    secret: &str,
    mut acct_busy: Signal<bool>,
    mut acct_error: Signal<String>,
    saved_keys_version: Signal<u32>,
    balance: BalanceState,
) {
    if user.is_empty() || secret.is_empty() {
        return;
    }
    let id = id.to_string();
    let user = user.to_string();
    let secret = secret.to_string();
    acct_busy.set(true);
    acct_error.set(String::new());
    let device_id = storage::get_or_create_device_id();
    spawn(async move {
        let mut acct_busy = acct_busy;
        let mut acct_error = acct_error;
        let mut saved_keys_version = saved_keys_version;
        let result = deepseek_usage::identify_credential(&user, &secret, &device_id).await;
        acct_busy.set(false);
        match result {
            Ok(Credential::Password { token, .. }) => {
                storage::update_account(&id, &user, Some(&secret), Some(&token));
            }
            Ok(Credential::Token) => {
                storage::update_account(&id, &user, None, Some(&secret));
            }
            Err(e) => {
                acct_error.set(e.to_string());
                return;
            }
        }
        saved_keys_version.set(saved_keys_version() + 1);
        balance.refresh_deepseek().await;
    });
}

/// 重新登录: clear-then-re-login with the stored password, then refresh. A
/// failure leaves the yellow "token expired" state on the card.
fn relogin_account(id: &str, mut balance: BalanceState, mut saved_keys_version: Signal<u32>) {
    let id = id.to_string();
    spawn(async move {
        let device_id = storage::get_or_create_device_id();
        let Some(entry) = storage::load_monitors().into_iter().find(|m| m.id == id) else {
            return;
        };
        let (Some(user), Some(pass)) = (entry.account_user, entry.account_pass) else {
            return;
        };
        match deepseek_usage::login(&user, &pass, &device_id).await {
            Ok((token, _)) => {
                storage::update_usage_token(&id, &token);
                saved_keys_version.set(saved_keys_version() + 1);
                balance.refresh_deepseek().await;
            }
            Err(e) => {
                let mut errs = balance.deepseek_usage_err.read().clone();
                errs.insert(id.clone(), e.to_string());
                balance.deepseek_usage_err.set(errs);
            }
        }
    });
}

/// 清除账号: drop the account credentials (API key kept) and remove the
/// usage cache + in-memory usage state for this instance.
fn clear_card_account(id: &str, mut balance: BalanceState, mut saved_keys_version: Signal<u32>) {
    let id = id.to_string();
    storage::clear_account(&id);
    deepseek_usage::delete_cached(&id);
    let mut usage = balance.deepseek_usage.read().clone();
    usage.remove(&id);
    balance.deepseek_usage.set(usage);
    let mut errs = balance.deepseek_usage_err.read().clone();
    errs.remove(&id);
    balance.deepseek_usage_err.set(errs);
    // Keyless instances got their balance from the usage summary — drop the
    // synthesized entry too (the card stays, showing the account-config form).
    let keyless = storage::load_monitors()
        .iter()
        .find(|m| m.id == id)
        .is_none_or(|m| m.key.trim().is_empty());
    if keyless {
        let mut data = balance.data.read().clone();
        data.remove(&id);
        balance.data.set(data);
    }
    saved_keys_version.set(saved_keys_version() + 1);
}

/// Remove an instance entirely: providers.json, cache file, and all in-memory
/// maps so no stale card survives the next fetch.
fn remove_monitor_instance(
    id: &str,
    pname: &str,
    mut balance: BalanceState,
    mut saved_keys_version: Signal<u32>,
) {
    let id = id.to_string();
    storage::remove_monitor(&id);
    let mut data = balance.data.read().clone();
    data.remove(&id);
    balance.data.set(data);
    let mut errs = balance.errors.read().clone();
    errs.remove(&id);
    balance.errors.set(errs);
    let mut meta = balance.meta.read().clone();
    meta.remove(&id);
    balance.meta.set(meta);
    if pname == "DeepSeek" {
        deepseek_usage::delete_cached(&id);
        let mut usage = balance.deepseek_usage.read().clone();
        usage.remove(&id);
        balance.deepseek_usage.set(usage);
        let mut derr = balance.deepseek_usage_err.read().clone();
        derr.remove(&id);
        balance.deepseek_usage_err.set(derr);
    }
    saved_keys_version.set(saved_keys_version() + 1);
    spawn(async move {
        balance.refresh().await;
    });
}

/// One-line "Add monitor" row: [provider select] [key input] [Add] — or, for
/// DeepSeek, [account] [password or token] [Add] with a token-fetch hint.
/// Pinned at the bottom of the coding panel (outside the scrollable card
/// list, so it never scrolls away) and also shown inside the empty state.
/// Always visible — no toggle — so there's a permanent entry point for adding
/// the first, next, or a duplicate provider. On Add: `save_monitor` appends a
/// new instance (ids like glm-mon-1 / glm-mon-2, never dedupes), then a fresh
/// fetch makes it appear as its own card.
#[component]
fn AddMonitorRow(
    add_provider: Signal<String>,
    add_key: Signal<String>,
    add_secret: Signal<String>,
    add_busy: Signal<bool>,
    add_error: Signal<String>,
    saved_keys_version: Signal<u32>,
    balance: BalanceState,
) -> Element {
    let mut add_provider = add_provider;
    let mut add_key = add_key;
    let mut add_secret = add_secret;
    let add_busy = add_busy;
    let mut add_error = add_error;
    let cur_provider = add_provider.read().clone();
    let cur_key = add_key.read().clone();
    let cur_secret = add_secret.read().clone();
    let is_deepseek = cur_provider == "DeepSeek";
    let busy = *add_busy.read();
    let err = add_error.read().clone();
    rsx! {
        div {
            class: "card-key-row monitor-add-row",
            select {
                class: "card-key-select",
                value: "{cur_provider}",
                onchange: move |evt| {
                    add_provider.set(evt.value());
                    // Switching provider never carries draft input over.
                    add_key.set(String::new());
                    add_secret.set(String::new());
                    add_error.set(String::new());
                },
                option { value: "Kimi",    "Kimi" }
                option { value: "GLM",     "GLM" }
                option { value: "DeepSeek","DeepSeek" }
                option { value: "MiniMax", "MiniMax" }
            }
            if is_deepseek {
                input {
                    class: "card-key-input",
                    value: "{cur_key}",
                    placeholder: "手机号或邮箱",
                    oninput: move |evt| {
                        add_key.set(evt.value());
                        add_error.set(String::new());
                    },
                    onkeydown: move |evt| {
                        if evt.key() == Key::Enter {
                            submit_deepseek_account(add_key, add_secret, add_busy, add_error, saved_keys_version, balance);
                        }
                        if evt.key() == Key::Escape {
                            add_key.set(String::new());
                            add_secret.set(String::new());
                            evt.stop_propagation();
                        }
                    },
                }
                input {
                    class: "card-key-input",
                    r#type: "password",
                    value: "{cur_secret}",
                    placeholder: "密码，或粘贴的 token",
                    oninput: move |evt| {
                        add_secret.set(evt.value());
                        add_error.set(String::new());
                    },
                    onkeydown: move |evt| {
                        if evt.key() == Key::Enter {
                            submit_deepseek_account(add_key, add_secret, add_busy, add_error, saved_keys_version, balance);
                        }
                        if evt.key() == Key::Escape {
                            add_key.set(String::new());
                            add_secret.set(String::new());
                            evt.stop_propagation();
                        }
                    },
                }
                button {
                    class: "card-key-btn primary",
                    disabled: busy,
                    onclick: move |_| {
                        submit_deepseek_account(add_key, add_secret, add_busy, add_error, saved_keys_version, balance);
                    },
                    if busy { "登录中…" } else { "Add" }
                }
            } else {
                input {
                    class: "card-key-input",
                    r#type: "password",
                    value: "{cur_key}",
                    placeholder: "Paste API key...",
                    oninput: move |evt| {
                        add_key.set(evt.value());
                    },
                    onkeydown: move |evt| {
                        if evt.key() == Key::Enter {
                            submit_monitor_key(add_provider, add_key, saved_keys_version, balance);
                        }
                        if evt.key() == Key::Escape {
                            add_key.set(String::new());
                            evt.stop_propagation();
                        }
                    },
                }
                button {
                    class: "card-key-btn primary",
                    onclick: move |_| {
                        submit_monitor_key(add_provider, add_key, saved_keys_version, balance);
                    },
                    "Add"
                }
            }
        }
        if is_deepseek {
            div { class: "add-hint",
                "token 获取：浏览器登录 platform.deepseek.com → F12 控制台 → JSON.parse(localStorage.userToken).value"
            }
            if !err.is_empty() {
                div { class: "add-hint error", "{err}" }
            }
        }
    }
}
