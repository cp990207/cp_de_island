//! Ask panel: the AI Q&A view (third island feature). Reuses the API keys
//! saved in the Coding panel (providers.json), keeps a multi-turn
//! conversation in memory, and clears with the app.
//!
//! Answers arrive as an SSE stream: an empty assistant bubble is pushed as a
//! placeholder the moment the question is sent, and every delta appends to it
//! in place. Reasoning models fill `reasoning` first (shown live in a details
//! block that collapses once the answer starts), then `content`, which is
//! rendered as markdown.

use crate::ask::{self, ChatMessage, DeltaKind};
use crate::ui::markdown;
use dioxus::prelude::*;

/// How many recent bubbles are sent as context each turn. Bounds request
/// size; older turns simply drop out of the model's context.
const HISTORY_CAP: usize = 16;

#[derive(Clone, PartialEq)]
pub enum Bubble {
    User(String),
    Assistant {
        content: String,
        reasoning: String,
    },
}

impl Bubble {
    fn to_wire(&self) -> ChatMessage {
        match self {
            Bubble::User(t) => ChatMessage::user(t.clone()),
            // Only finished answer text is sent back as context; the thinking
            // process stays client-side.
            Bubble::Assistant { content, .. } => ChatMessage::assistant(content.clone()),
        }
    }
}

#[component]
pub fn AskPanel() -> Element {
    let mut messages = use_signal(Vec::<Bubble>::new);
    let mut input = use_signal(String::new);
    let busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut provider = use_signal(|| "GLM".to_string());
    let desktop = dioxus::desktop::window();

    // Providers with a saved key, in PROVIDERS order. providers.json is tiny
    // and renders are event-driven, so re-reading it here keeps the tabs in
    // sync with the Coding panel without a version signal.
    let keyed: Vec<&'static str> = ask::PROVIDERS
        .iter()
        .map(|s| s.name)
        .filter(|n| ask::find_key(n).is_some())
        .collect();
    // The selection can go stale (key removed in the Coding panel): fall
    // back to the first available without writing the signal mid-render.
    let selected = keyed
        .iter()
        .find(|n| **n == provider.read().as_str())
        .copied()
        .or_else(|| keyed.first().copied())
        .unwrap_or("GLM");
    let selected_str = selected;

    // Follow the newest output, but only while the reader is already near the
    // bottom: the 160px slack covers one streaming frame's growth, so pinned
    // readers stay pinned, while anyone scrolled up to re-read is never
    // yanked back down.
    use_effect(move || {
        let turns = messages.read().len();
        let waiting = *busy.read();
        if turns == 0 && !waiting {
            return;
        }
        let _ = desktop.webview.evaluate_script(
            "let el = document.getElementById('ask-msgs');\
             if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 160) el.scrollTop = el.scrollHeight;",
        );
    });

    let list: Vec<Bubble> = messages.read().clone();
    let last_index = list.len().saturating_sub(1);
    let waiting = *busy.read();
    let can_send = !keyed.is_empty() && !waiting && !input.read().trim().is_empty();

    rsx! {
        div {
            class: "ask-panel-shell",
            div {
                class: "ask-panel",
                onclick: move |evt: MouseEvent| evt.stop_propagation(),
                div {
                    class: "ask-header",
                    span { class: "ask-title", "Ask" }
                    if keyed.len() > 1 {
                        div {
                            class: "ask-providers",
                            for p in keyed.iter().copied() {
                                button {
                                    class: if p == selected_str { "ask-provider active" } else { "ask-provider" },
                                    onclick: move |_| provider.set(p.to_string()),
                                    "{p}"
                                }
                            }
                        }
                    }
                    button {
                        class: "ask-clear",
                        title: "Clear conversation",
                        disabled: list.is_empty() && !waiting,
                        onclick: move |_| {
                            messages.set(Vec::new());
                            error.set(String::new());
                        },
                        "Clear"
                    }
                }
                div {
                    class: "ask-msgs",
                    id: "ask-msgs",
                    if keyed.is_empty() {
                        div {
                            class: "ask-empty",
                            "No API key yet — add one in the Coding panel and it works here too."
                        }
                    } else if list.is_empty() && !waiting {
                        div {
                            class: "ask-empty",
                            "Ask anything · Enter to send · Shift+Enter for a new line"
                        }
                    } else {
                        for (i, bubble) in list.iter().enumerate() {
                            if let Bubble::User(text) = bubble {
                                div {
                                    class: "ask-bubble user",
                                    key: "{i}",
                                    "{text}"
                                }
                            } else if let Bubble::Assistant { content, reasoning } = bubble {
                                // Last bubble while streaming gets the
                                // blinking caret via CSS on the inner
                                // markdown/reasoning blocks.
                                div {
                                    class: if waiting && i == last_index { "ask-bubble ai streaming" } else { "ask-bubble ai" },
                                    key: "{i}",
                                    if !reasoning.is_empty() {
                                        details {
                                            class: "ask-reasoning",
                                            open: waiting && i == last_index,
                                            summary { "Thinking" },
                                            div {
                                                class: "ask-reasoning-body",
                                                "{reasoning}"
                                            }
                                        }
                                    }
                                    if content.is_empty() {
                                        if reasoning.is_empty() {
                                            // Nothing arrived yet — typing dots.
                                            div {
                                                class: "ask-typing",
                                                span { class: "dot" }
                                                span { class: "dot" }
                                                span { class: "dot" }
                                            }
                                        }
                                    } else {
                                        div {
                                            class: "ask-md",
                                            dangerous_inner_html: markdown::md_html(content),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !error.read().is_empty() {
                    div {
                        class: "ask-error-row",
                        span { class: "ask-error", "{error.read()}" }
                        button {
                            class: "ask-retry",
                            disabled: waiting,
                            onclick: move |_| retry(messages, busy, error, selected_str),
                            "Retry"
                        }
                    }
                }
                div {
                    class: "ask-input-row",
                    textarea {
                        id: "ask-input",
                        class: "ask-input",
                        placeholder: if keyed.is_empty() { "No API key configured…" } else { "Ask anything…" },
                        value: "{input.read()}",
                        oninput: move |evt| input.set(evt.value()),
                        onkeydown: move |evt| {
                            if evt.key() == Key::Enter
                                && !evt.modifiers().shift()
                                && !evt.is_composing()
                            {
                                evt.prevent_default();
                                send(messages, input, busy, error, selected_str);
                            }
                        },
                    }
                    button {
                        class: "ask-send",
                        title: "Send",
                        disabled: !can_send,
                        onclick: move |_| send(messages, input, busy, error, selected_str),
                        span { class: "ask-send-arrow" }
                    }
                }
            }
        }
    }
}

/// Push the user's turn and stream the answer. The user message stays even
/// on failure so the question can simply be asked again; errors surface on
/// the error line below the message list, and any partial answer already
/// streamed is kept.
fn send(
    mut messages: Signal<Vec<Bubble>>,
    mut input: Signal<String>,
    busy: Signal<bool>,
    mut error: Signal<String>,
    provider: &str,
) {
    let text = input.read().trim().to_string();
    if text.is_empty() || *busy.peek() {
        return;
    }
    let Some(key) = ask::find_key(provider) else {
        error.set("No API key saved for this provider.".into());
        return;
    };
    input.set(String::new());
    error.set(String::new());
    messages.write().push(Bubble::User(text));
    dispatch(messages, busy, error, provider, &key);
}

/// Re-send the last question — the usual flow after a failure or after
/// switching providers. A leftover partial answer is dropped so the retried
/// turn starts clean; the question bubble itself stays put.
fn retry(
    mut messages: Signal<Vec<Bubble>>,
    busy: Signal<bool>,
    mut error: Signal<String>,
    provider: &str,
) {
    if *busy.peek() {
        return;
    }
    {
        let mut list = messages.write();
        if matches!(list.last(), Some(Bubble::Assistant { .. })) {
            list.pop();
        }
    }
    if !matches!(messages.read().last(), Some(Bubble::User(_))) {
        return;
    }
    let Some(key) = ask::find_key(provider) else {
        error.set("No API key saved for this provider.".into());
        return;
    };
    error.set(String::new());
    dispatch(messages, busy, error, provider, &key);
}

/// Shared send path — the question is already the last bubble in `messages`.
/// Snapshots the conversation context, adds the streaming placeholder and
/// spawns the request; every delta appends to the placeholder in place.
fn dispatch(
    mut messages: Signal<Vec<Bubble>>,
    mut busy: Signal<bool>,
    mut error: Signal<String>,
    provider: &str,
    key: &str,
) {
    // Multi-turn context: the freshest HISTORY_CAP bubbles, including the
    // question just pushed. Snapshot before the placeholder goes in so the
    // empty bubble never reaches the server.
    let start = messages.read().len().saturating_sub(HISTORY_CAP);
    let history: Vec<ChatMessage> = messages.read()[start..]
        .iter()
        .map(Bubble::to_wire)
        .collect();
    messages.write().push(Bubble::Assistant {
        content: String::new(),
        reasoning: String::new(),
    });
    busy.set(true);
    let provider = provider.to_string();
    let key = key.to_string();
    spawn(async move {
        let outcome = ask::complete_stream(&provider, &key, &history, |kind, chunk| {
            // Clear pressed mid-stream (or a bubble was swapped): the write
            // simply misses and the delta is dropped.
            if let Some(Bubble::Assistant { content, reasoning }) = messages.write().last_mut() {
                match kind {
                    DeltaKind::Answer => content.push_str(chunk),
                    DeltaKind::Reasoning => reasoning.push_str(chunk),
                }
            }
        })
        .await;
        busy.set(false);
        match outcome {
            Ok(()) => {
                // Ok guarantees some text arrived; a reasoning-only turn
                // still deserves an explicit answer placeholder.
                if let Some(Bubble::Assistant { content, .. }) = messages.write().last_mut() {
                    if content.is_empty() {
                        *content = "(no answer text)".into();
                    }
                }
            }
            Err(e) => {
                error.set(e.to_string());
                // Remove the placeholder only if nothing ever arrived;
                // partial answers stay visible next to the error line.
                let mut list = messages.write();
                if let Some(Bubble::Assistant { content, reasoning }) = list.last_mut() {
                    if content.is_empty() && reasoning.is_empty() {
                        list.pop();
                    }
                }
            }
        }
    });
}
