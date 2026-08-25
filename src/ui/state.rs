//! Shared application state: plain `Copy` groups of Dioxus signals, one per
//! feature area. Grouping keeps component props narrow and avoids the
//! prop-drilling a flat list of ~40 signals would cause. Feature actions
//! (add/toggle/delete/edit, hover, collapse, balance fetch) live here as
//! methods so components stay pure view code.
//!
//! Field-like accessors (`expanded()`, `show_time()`, …) read the underlying
//! signal and subscribe the calling component, exactly like calling a bare
//! `Signal` — they exist so call sites read the same as before the grouping.

use crate::balance::deepseek_usage::{self, DeepSeekUsageReport, TOKEN_EXPIRED};
use crate::balance::quota_history::QuotaHistory;
use crate::balance::{self, ProviderResult, quota_history};
use crate::memo::{self, Memo, Priority};
use crate::storage;
use dioxus::prelude::*;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// The task list plus its UI adjuncts (search, undo toast, due-soon flash).
#[derive(Clone, Copy, PartialEq)]
pub struct MemoListState {
    pub list: Signal<Vec<Memo>>,
    pub search: Signal<String>,
    pub show_completed: Signal<bool>,
    /// Single-level undo: the last deleted memo and its original position.
    pub deleted: Signal<Option<(Memo, usize)>>,
    pub toast_gen: Signal<u64>,
    /// Due-soon alerts (in-memory): ids already alerted, ids flashing now.
    pub alerted: Signal<HashSet<String>>,
    pub flash: Signal<HashSet<String>>,
}

/// The in-progress edit of a single row (at most one row edits at a time).
#[derive(Clone, Copy, PartialEq)]
pub struct EditState {
    pub id: Signal<Option<String>>,
    pub text: Signal<String>,
    pub priority: Signal<Option<Priority>>,
    pub due: Signal<Option<i64>>,
}

/// The add-input draft and its staged attributes (TickTick-style icons
/// beside the input; optional, so typing + Enter still captures instantly).
#[derive(Clone, Copy, PartialEq)]
pub struct InputState {
    pub text: Signal<String>,
    pub priority: Signal<Option<Priority>>,
    pub due: Signal<Option<i64>>,
    pub show_due_strip: Signal<bool>,
}

/// Island chrome: panel open state, hover, idle face/clock, tip carousel.
#[derive(Clone, Copy, PartialEq)]
pub struct IslandState {
    /// Tasks panel open (mutually exclusive with the other two panels).
    pub expanded: Signal<bool>,
    /// Coding panel open (mutually exclusive with the other two panels).
    pub coding_expanded: Signal<bool>,
    /// Ask (AI Q&A) panel open (mutually exclusive with the other two).
    pub ask_expanded: Signal<bool>,
    pub hovered: Signal<bool>,
    /// Which side the cursor is over: 0 = none, 1 = left (tasks),
    /// 2 = right (coding), 3 = ask.
    pub hover_side: Signal<u8>,
    pub hover_gen: Signal<u64>,
    pub show_time: Signal<bool>,
    pub face_expr: Signal<u8>,
    pub clock_text: Signal<String>,
    /// Set by a Shift+drag so the trailing click does not toggle the panel.
    pub suppress_click: Signal<bool>,
    /// Which tip the island pill shows; cycled with the mouse wheel.
    pub tip_index: Signal<usize>,
    /// Wheel delta accumulator (px) so notched wheels and smooth touchpads
    /// both step one tip at a time.
    pub wheel_accum: Signal<f64>,
    /// Rolling-swap state for the wheel switch: the previous line keeps
    /// rendering as an overlay that rolls out while the new line rolls in.
    /// `dir`: 1 = wheel down (next, content rolls up), -1 = wheel up.
    /// `gen` guards the delayed overlay cleanup (same pattern as hover_gen).
    pub prev_tip_index: Signal<Option<usize>>,
    pub tip_swap_dir: Signal<i8>,
    pub tip_swap_gen: Signal<u64>,
    /// Coding-side counterpart of the tip carousel: which provider summary
    /// the right pill shows, cycled with the wheel (wrap-around). Kept
    /// separate from the task-side signals so switching sides never carries
    /// state (or stale accumulator) over.
    pub coding_tip_index: Signal<usize>,
    pub coding_wheel_accum: Signal<f64>,
    pub prev_coding_index: Signal<Option<usize>>,
    pub coding_swap_dir: Signal<i8>,
    pub coding_swap_gen: Signal<u64>,
    /// Last time each carousel fired a wheel step. Drives the gesture
    /// coalescing in `wheel_step_index`: steps closer than its
    /// `MIN_STEP_INTERVAL` are swallowed, not queued.
    pub tip_step_at: Signal<Instant>,
    pub coding_step_at: Signal<Instant>,
    /// Right-click context menu: Some((x, y)) = open at that viewport
    /// position (clamped on render), None = closed. The menu is an
    /// interactive overlay, so the click-through poller and the outside-click
    /// dismiss treat it like an open panel.
    pub context_menu: Signal<Option<(f64, f64)>>,
}

/// Coding-side data from the periodic fetch: remote balances, local cost
/// reports, and per-provider quota histories.
#[derive(Clone, Copy, PartialEq)]
pub struct BalanceState {
    /// Cached balance data from the last fetch. Keyed by monitor instance id
    /// (e.g. "glm-mon-2"), NOT by provider name — that allows multiple
    /// instances of the same provider type to coexist as separate cards.
    pub data: Signal<HashMap<String, ProviderResult>>,
    /// Per-instance fetch errors. `data` only holds successes, so this map
    /// carries the failures — that way a single failed instance still shows
    /// up as a card with its error instead of vanishing silently.
    pub errors: Signal<HashMap<String, String>>,
    /// Instance id → provider type name (e.g. "glm-mon-2" → "GLM"). The card
    /// renderer needs the type to pick icons / cost views / history series,
    /// but the data maps are keyed by id, so this side table bridges them.
    pub meta: Signal<HashMap<String, String>>,
    /// Last fetch error message (empty when no error or no fetch attempted).
    pub last_error: Signal<String>,
    /// Kimi quota history (per-cycle peaks) and local token/cost report from
    /// the CLI session logs. Both refresh on the same 5-minute cadence.
    pub kimi_history: Signal<QuotaHistory>,
    pub kimi_cost: Signal<Option<balance::kimi_local::CostReport>>,
    /// GLM counterpart: per-cycle history (own file) + ZCode-local token/cost
    /// report mined from ~/.zcode/cli/db/db.sqlite.
    pub glm_history: Signal<QuotaHistory>,
    pub zcode_cost: Signal<Option<balance::zcode_local::ZcodeCostReport>>,
    /// DeepSeek platform usage reports, keyed by instance id (account-token
    /// based; see `deepseek_usage`). Kept separate from `data` because
    /// keyless DeepSeek instances never go through the balance fetch at all.
    pub deepseek_usage: Signal<HashMap<String, DeepSeekUsageReport>>,
    /// Per-instance DeepSeek usage fetch errors; `TOKEN_EXPIRED` entries mean
    /// "re-login / re-paste" (yellow state, old data kept).
    pub deepseek_usage_err: Signal<HashMap<String, String>>,
}

impl MemoListState {
    pub fn show_completed(&self) -> bool {
        *self.show_completed.read()
    }

    /// Quick capture: insert the draft as a new task at the top, then reset
    /// the input draft. List order is derived at render time.
    pub fn add(mut self, mut input: InputState) {
        let text = input.text.read().trim().to_string();
        if text.is_empty() {
            return;
        }
        let mut m = Memo::new(text);
        m.priority = *input.priority.read();
        m.due = *input.due.read();
        let mut list = self.list.read().clone();
        list.insert(0, m);
        self.list.set(list);
        input.text.set(String::new());
        input.priority.set(None);
        input.due.set(None);
        input.show_due_strip.set(false);
        // Make sure the fresh task is visible even if a search was active.
        self.search.set(String::new());
    }

    /// Completion is the primary positive action — distinct from delete. The
    /// task strikes through and sinks into the Completed group; clicking the
    /// checkbox again restores it.
    pub fn toggle_done(mut self, id: String) {
        let mut list = self.list.read().clone();
        let Some(pos) = list.iter().position(|m| m.id == id) else {
            return;
        };
        let m = &mut list[pos];
        m.done = !m.done;
        m.completed_at = if m.done { Some(memo::unix_now()) } else { None };
        self.list.set(list);
    }

    /// Soft delete: stash the memo for a few seconds so it can be restored
    /// from the toast. Single-level undo — a new delete replaces the stash.
    pub fn delete(mut self, mut edit: EditState, id: String) {
        if edit.id.read().as_ref() == Some(&id) {
            edit.id.set(None);
        }
        let mut list = self.list.read().clone();
        let Some(pos) = list.iter().position(|m| m.id == id) else {
            return;
        };
        let removed = list.remove(pos);
        self.list.set(list);
        self.alerted.write().remove(&id);
        self.flash.write().remove(&id);
        self.deleted.set(Some((removed, pos)));
        *self.toast_gen.write() += 1;
        let generation = *self.toast_gen.read();
        spawn(async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            if *self.toast_gen.peek() != generation {
                return;
            }
            self.deleted.set(None);
        });
    }

    pub fn undo_delete(mut self) {
        if let Some((m, pos)) = self.deleted.read().clone() {
            let mut list = self.list.read().clone();
            list.insert(pos.min(list.len()), m);
            self.list.set(list);
        }
        // Cancel the auto-dismiss timer and close the toast.
        *self.toast_gen.write() += 1;
        self.deleted.set(None);
    }
}

impl EditState {
    /// Commit the in-progress edit (if any): a non-empty change is saved;
    /// list order is derived at render time, so nothing bubbles manually. An
    /// emptied edit is discarded, restoring the old content instead of
    /// failing silently.
    pub fn commit(mut self, mut memos: MemoListState) {
        let Some(id) = self.id.read().clone() else {
            return;
        };
        let text = self.text.read().trim().to_string();
        if !text.is_empty() {
            let new_priority = *self.priority.read();
            let new_due = *self.due.read();
            let mut list = memos.list.read().clone();
            if let Some(pos) = list.iter().position(|m| m.id == id) {
                let m = &mut list[pos];
                if m.content != text || m.priority != new_priority || m.due != new_due {
                    if m.due != new_due {
                        // New due time — re-arm the due-soon alert.
                        memos.alerted.write().remove(&id);
                    }
                    m.content = text;
                    m.priority = new_priority;
                    m.due = new_due;
                    m.updated_at = memo::unix_now();
                    memos.list.set(list);
                }
            }
        }
        self.id.set(None);
        memos.search.set(String::new());
    }

    /// Starting an edit commits the previous one first: switching targets
    /// must never silently throw away typed text.
    pub fn start(mut self, memos: MemoListState, id: String) {
        self.commit(memos);
        let Some(m) = memos.list.read().iter().find(|m| m.id == id).cloned() else {
            return;
        };
        self.id.set(Some(id));
        self.text.set(m.content);
        self.priority.set(m.priority);
        self.due.set(m.due);
    }

    pub fn cancel(mut self) {
        self.id.set(None);
    }
}

impl InputState {
    pub fn show_due_strip(&self) -> bool {
        *self.show_due_strip.read()
    }
}

/// Wheel math shared by both pill carousels. Notched wheels fire one event
/// per click with a large delta; smooth devices (touchpads, smooth-scroll
/// drivers) stream many small ones. A notch-sized event steps exactly once
/// and clears the accumulator; small deltas accumulate until a full step.
/// Either way, two steps never land closer than `MIN_STEP_INTERVAL`: while
/// the previous roll is still settling, the extra events are swallowed (and
/// their banked delta dropped) instead of queueing jumps — one physical
/// scroll gesture = one step. Returns `None` when the index is unchanged.
fn wheel_step_index(
    accum: &mut f64,
    last: &mut Instant,
    dy: f64,
    old_idx: usize,
    len: usize,
) -> Option<usize> {
    /// Accumulated pixels per step for smooth devices.
    const STEP: f64 = 32.0;
    /// A single event at least this large counts as one wheel notch.
    const NOTCH: f64 = 16.0;
    /// Minimum gap between two steps: the roll animation (~550 ms) plus a
    /// beat, so consecutive rolls never visually overlap.
    const MIN_STEP_INTERVAL: Duration = Duration::from_millis(700);
    *accum += dy;
    if accum.signum() != dy.signum() {
        // Direction change: drop the stale remainder.
        *accum = dy;
    }
    let mut idx = old_idx;
    if dy.abs() >= NOTCH {
        idx = if dy > 0.0 {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        *accum = 0.0;
    } else {
        while *accum >= STEP {
            idx = (idx + 1) % len;
            *accum -= STEP;
        }
        while *accum <= -STEP {
            idx = (idx + len - 1) % len;
            *accum += STEP;
        }
    }
    if idx == old_idx {
        return None;
    }
    let now = Instant::now();
    if now.duration_since(*last) < MIN_STEP_INTERVAL {
        // The previous roll is still settling: swallow this step and drop
        // the banked delta so bursts can never queue up jumps.
        *accum = 0.0;
        return None;
    }
    *last = now;
    Some(idx)
}

impl IslandState {
    pub fn expanded(&self) -> bool {
        *self.expanded.read()
    }

    pub fn coding_expanded(&self) -> bool {
        *self.coding_expanded.read()
    }

    pub fn ask_expanded(&self) -> bool {
        *self.ask_expanded.read()
    }

    pub fn hover_side(&self) -> u8 {
        *self.hover_side.read()
    }

    pub fn show_time(&self) -> bool {
        *self.show_time.read()
    }

    pub fn face_expr(&self) -> u8 {
        *self.face_expr.read()
    }

    /// Debounced hover-in: 100 ms grace so a passing cursor doesn't pop the
    /// island open.
    pub fn enter_side(mut self, side: u8) {
        *self.hover_gen.write() += 1;
        let generation = *self.hover_gen.read();
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if *self.hover_gen.peek() != generation {
                return;
            }
            self.hovered.set(true);
            self.hover_side.set(side);
        });
    }

    /// Debounced hover-out: 1 s grace; suppressed while a panel is open.
    pub fn leave_side(mut self) {
        if *self.expanded.peek() || *self.coding_expanded.peek() || *self.ask_expanded.peek() {
            return;
        }
        *self.hover_gen.write() += 1;
        let generation = *self.hover_gen.read();
        spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if *self.hover_gen.peek() != generation {
                return;
            }
            self.hovered.set(false);
            self.hover_side.set(0);
        });
    }

    /// Collapse whichever panel is open: commit any pending edit and close
    /// the panels. The island then stays wide for the same 1 s grace as a
    /// hover-out before shrinking back to the circle — an island-click close
    /// behaves this way because the cursor rests on the island, and margin /
    /// outside / Esc closes mirror it. The generation guard cancels the
    /// shrink if the user re-hovers or re-opens meanwhile.
    pub fn collapse(mut self, memos: MemoListState, edit: EditState) {
        // The context menu rides along: any dismiss path (margin click, Esc,
        // outside press) closes it too, even when no panel was open.
        self.context_menu.set(None);
        if !*self.expanded.peek() && !*self.coding_expanded.peek() && !*self.ask_expanded.peek() {
            return;
        }
        edit.commit(memos);
        self.expanded.set(false);
        self.coding_expanded.set(false);
        self.ask_expanded.set(false);
        *self.hover_gen.write() += 1;
        let generation = *self.hover_gen.read();
        spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if *self.hover_gen.peek() != generation {
                return;
            }
            self.hovered.set(false);
            self.hover_side.set(0);
        });
    }

    /// Wheel-step the tip carousel: one notch = one tip, smooth deltas
    /// accumulate (`wheel_step_index`). A full wrap lands back on the same
    /// tip — no swap. Otherwise the outgoing line survives one roll cycle;
    /// the generation guard drops it after the animation.
    pub fn scroll_tips(mut self, dy: f64, tips_len: usize) {
        if tips_len < 2 {
            return;
        }
        let mut accum = *self.wheel_accum.read();
        let mut last = *self.tip_step_at.read();
        let old_idx = *self.tip_index.read();
        let idx = wheel_step_index(&mut accum, &mut last, dy, old_idx, tips_len);
        self.wheel_accum.set(accum);
        let Some(idx) = idx else {
            return;
        };
        self.tip_step_at.set(last);
        // Keep the outgoing line for one roll cycle; the generation guard
        // drops it after the animation.
        self.prev_tip_index.set(Some(old_idx));
        self.tip_swap_dir.set(if dy > 0.0 { 1 } else { -1 });
        *self.tip_swap_gen.write() += 1;
        let generation = *self.tip_swap_gen.read();
        self.tip_index.set(idx);
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if *self.tip_swap_gen.peek() == generation {
                self.prev_tip_index.set(None);
            }
        });
    }

    /// Wheel-step the coding pill's provider carousel. Same mechanics as
    /// `scroll_tips`: one notch = one provider, wraps around both ends, the
    /// outgoing line survives one roll cycle, and the generation guard drops
    /// it after the animation.
    pub fn scroll_coding(mut self, dy: f64, provider_len: usize) {
        if provider_len < 2 {
            return;
        }
        let mut accum = *self.coding_wheel_accum.read();
        let mut last = *self.coding_step_at.read();
        let old_idx = *self.coding_tip_index.read();
        let idx = wheel_step_index(&mut accum, &mut last, dy, old_idx, provider_len);
        self.coding_wheel_accum.set(accum);
        let Some(idx) = idx else {
            return;
        };
        self.coding_step_at.set(last);
        self.prev_coding_index.set(Some(old_idx));
        self.coding_swap_dir.set(if dy > 0.0 { 1 } else { -1 });
        *self.coding_swap_gen.write() += 1;
        let generation = *self.coding_swap_gen.read();
        self.coding_tip_index.set(idx);
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if *self.coding_swap_gen.peek() == generation {
                self.prev_coding_index.set(None);
            }
        });
    }
}

/// One successful 5h/weekly quota window, queued for history sampling.
pub struct QuotaSample {
    pub provider: String,
    pub series: quota_history::Series,
    pub reset_at: Option<String>,
    pub used: u64,
    pub limit: u64,
}

/// Everything a fetch round produced, folded once and shared by the periodic
/// poller and the manual Add / Remove / Re-fetch paths.
pub struct FetchOutcome {
    pub data: HashMap<String, ProviderResult>,
    pub errors: HashMap<String, String>,
    pub meta: HashMap<String, String>,
    pub first_error: String,
    pub quota_samples: Vec<QuotaSample>,
}

/// Re-fetch every saved monitor instance and fold the results into per-id
/// maps. Centralised so Add / Remove / Re-fetch / poller all share one
/// source of truth. `data` is keyed by instance id, `meta` always records
/// the instance → type mapping (even on fetch error, so the card renderer
/// can still pick icons/cost views).
pub async fn fetch_monitors() -> FetchOutcome {
    let monitors = storage::load_monitors();
    // Keyless DeepSeek instances must not hit the balance endpoint (an empty
    // key is always 401): their balance comes from the usage summary wallets
    // instead (see `apply_deepseek`).
    let keys: Vec<balance::MonitorKey> = monitors
        .iter()
        .filter(|m| !(m.provider == "DeepSeek" && m.key.trim().is_empty()))
        .map(|m| balance::MonitorKey {
            id: m.id.clone(),
            provider: m.provider.clone(),
            key: m.key.clone(),
        })
        .collect();
    let results = balance::fetch_all(&keys).await;
    let mut outcome = FetchOutcome {
        data: HashMap::new(),
        errors: HashMap::new(),
        meta: HashMap::new(),
        first_error: String::new(),
        quota_samples: Vec::new(),
    };
    for (id, provider, result) in results {
        outcome.meta.insert(id.clone(), provider.clone());
        match result {
            Ok(data) => {
                // Queue 5h/weekly windows for per-cycle history sampling.
                if let ProviderResult::Quota(qs) = &data {
                    for q in &qs.quotas {
                        let series = match q.window.as_str() {
                            "weekly" => Some(quota_history::Series::Weekly),
                            "5h" => Some(quota_history::Series::Session),
                            _ => None,
                        };
                        if let Some(series) = series {
                            outcome.quota_samples.push(QuotaSample {
                                provider: provider.clone(),
                                series,
                                reset_at: q.reset_at.clone(),
                                used: q.used,
                                limit: q.limit,
                            });
                        }
                    }
                }
                outcome.data.insert(id, data);
            }
            Err(e) => {
                if outcome.first_error.is_empty() {
                    outcome.first_error = format!("{provider}: {e}");
                }
                outcome.errors.insert(id, e.to_string());
            }
        }
    }
    outcome
}

/// Fold a fetch round's quota samples into the per-provider histories.
/// History is sampled per provider TYPE (not per instance): Kimi type →
/// `kimi`, GLM type → `glm`. Returns `(kimi_dirty, glm_dirty)`.
pub fn record_quota_samples(
    samples: &[QuotaSample],
    kimi: &mut QuotaHistory,
    glm: &mut QuotaHistory,
) -> (bool, bool) {
    let mut kimi_dirty = false;
    let mut glm_dirty = false;
    for s in samples {
        match s.provider.as_str() {
            "Kimi" => kimi_dirty |= kimi.record(s.series, s.reset_at.as_deref(), s.used, s.limit),
            "GLM" => glm_dirty |= glm.record(s.series, s.reset_at.as_deref(), s.used, s.limit),
            _ => {}
        }
    }
    (kimi_dirty, glm_dirty)
}

impl BalanceState {
    /// Push a fetch outcome into the signals.
    pub fn apply(mut self, outcome: FetchOutcome) {
        self.data.set(outcome.data);
        self.errors.set(outcome.errors);
        self.meta.set(outcome.meta);
        self.last_error.set(outcome.first_error);
    }

    /// Manual refresh shared by Add / Remove / Re-fetch: re-fetch all saved
    /// monitor instances and update the data/error/meta signals. Does not
    /// sample history — that is the poller's job.
    pub async fn refresh(self) {
        let outcome = fetch_monitors().await;
        self.apply(outcome);
    }

    /// Fold one DeepSeek usage round into the signals. Keyless instances get
    /// a synthesized balance card from their summary wallets; failed
    /// instances keep their old data (stale cache stays visible) but still
    /// register a card so the error / re-login state is visible.
    pub fn apply_deepseek(mut self, outcome: DeepSeekOutcome) {
        let keyless: HashSet<String> = storage::load_monitors()
            .into_iter()
            .filter(|m| m.provider == "DeepSeek" && m.key.trim().is_empty())
            .map(|m| m.id)
            .collect();
        let mut data = self.data.read().clone();
        let mut meta = self.meta.read().clone();
        for (id, report) in &outcome.usage {
            meta.insert(id.clone(), "DeepSeek".into());
            if keyless.contains(id) {
                data.insert(
                    id.clone(),
                    ProviderResult::Balance(deepseek_usage::balance_from_report(report)),
                );
            }
        }
        for id in outcome.errors.keys() {
            // Ensure the card exists even when the fetch failed and there is
            // no cached report yet.
            meta.insert(id.clone(), "DeepSeek".into());
        }
        self.data.set(data);
        self.meta.set(meta);
        self.deepseek_usage.set(outcome.usage);
        self.deepseek_usage_err.set(outcome.errors);
    }

    /// Manual DeepSeek usage refresh (Add / account save / Re-fetch).
    pub async fn refresh_deepseek(self) {
        let outcome = refresh_deepseek_usage().await;
        self.apply_deepseek(outcome);
    }
}

/// Everything one DeepSeek usage round produced.
pub struct DeepSeekOutcome {
    pub usage: HashMap<String, DeepSeekUsageReport>,
    pub errors: HashMap<String, String>,
}

/// Fetch platform usage for every DeepSeek instance that has credentials
/// (token and/or password), logging in when a token is missing. Successful
/// reports are cached to disk; failures go to the errors map so callers can
/// keep showing stale data.
pub async fn refresh_deepseek_usage() -> DeepSeekOutcome {
    let monitors = storage::load_monitors();
    let mut usage = HashMap::new();
    let mut errors = HashMap::new();
    for m in monitors.iter().filter(|m| m.provider == "DeepSeek") {
        let has_token = m
            .usage_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
        let has_password = m
            .account_user
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
            && m.account_pass
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty());
        if !has_token && !has_password {
            // Pure API-key legacy instance: balance-only, no usage to fetch.
            continue;
        }
        match fetch_deepseek_instance(m).await {
            Ok(report) => {
                deepseek_usage::save_cached(&m.id, &report);
                usage.insert(m.id.clone(), report);
            }
            Err(e) => {
                errors.insert(m.id.clone(), e);
            }
        }
    }
    DeepSeekOutcome { usage, errors }
}

/// One instance's usage fetch: obtain a token (cached, or login) → fetch →
/// on 401 with a password on file, re-login once and retry. The retry path
/// is the only place a fresh token is minted mid-flight; a manual token that
/// expired stays an error ("token expired") with old data intact.
async fn fetch_deepseek_instance(m: &storage::MonitorEntry) -> Result<DeepSeekUsageReport, String> {
    let device_id = storage::get_or_create_device_id();
    // Obtain a token: reuse the stored one, or log in with the password
    // (minting + persisting a fresh token) when none is stored.
    let (token, token_from_pass) = if let Some(t) = m
        .usage_token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        (t.to_string(), false)
    } else if let (Some(user), Some(pass)) = (m.account_user.as_deref(), m.account_pass.as_deref())
    {
        match deepseek_usage::login(user, pass, &device_id).await {
            Ok((t, _)) => {
                storage::update_usage_token(&m.id, &t);
                (t, true)
            }
            Err(e) => return Err(e.to_string()),
        }
    } else {
        return Err("no credentials".into());
    };

    let tz = deepseek_usage::local_tz_secs();
    match deepseek_usage::fetch_usage(&token, tz).await {
        Ok(report) => Ok(report),
        Err(balance::ProviderError::Auth(msg)) if msg == TOKEN_EXPIRED && token_from_pass => {
            // Token expired mid-flight and a password is on file: re-login
            // once and retry, writing the fresh token back.
            if let (Some(user), Some(pass)) = (m.account_user.as_deref(), m.account_pass.as_deref())
            {
                match deepseek_usage::login(user, pass, &device_id).await {
                    Ok((t, _)) => {
                        storage::update_usage_token(&m.id, &t);
                        deepseek_usage::fetch_usage(&t, tz)
                            .await
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
                }
            } else {
                Err(TOKEN_EXPIRED.to_string())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}
