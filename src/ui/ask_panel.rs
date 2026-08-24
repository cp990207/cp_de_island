//! Ask panel: the AI Q&A view (third island feature). Reuses the API keys
//! saved in the Coding panel (providers.json), keeps a multi-turn
//! conversation in memory, and clears with the app.

use crate::ask::{self, ChatMessage};
use dioxus::prelude::*;

/// How many recent bubbles are sent as context each turn. Bounds request
/// size; older turns simply drop out of the model's context.
const HISTORY_CAP: usize = 16;

#[derive(Clone, PartialEq)]
pub enum Bubble {
    User(String),
    Assistant(String),
}

impl Bubble {
    fn to_wire(&self) -> ChatMessage {
        match self {
            Bubble::User(t) => ChatMessage::user(t.clone()),
            Bubble::Assistant(t) => ChatMessage::assistant(t.clone()),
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

    // Keep the newest turn (or the typing dots) in view.
    use_effect(move || {
        let turns = messages.read().len();
        let waiting = *busy.read();
        if turns == 0 && !waiting {
            return;
        }
        let _ = desktop.webview.evaluate_script(
            "let el = document.getElementById('ask-msgs'); if (el) el.scrollTop = el.scrollHeight;",
        );
    });

    let bubbles: Vec<(bool, String)> = messages
        .read()
        .iter()
        .map(|b| match b {
            Bubble::User(t) => (true, t.clone()),
            Bubble::Assistant(t) => (false, t.clone()),
        })
        .collect();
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
                        disabled: bubbles.is_empty() && !waiting,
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
                    } else if bubbles.is_empty() && !waiting {
                        div {
                            class: "ask-empty",
                            "Ask anything · Enter to send · Shift+Enter for a new line"
                        }
                    } else {
                        for (i, (mine, text)) in bubbles.iter().enumerate() {
                            div {
                                class: if *mine { "ask-bubble user" } else { "ask-bubble ai" },
                                key: "{i}",
                                "{text}"
                            }
                        }
                        if waiting {
                            div {
                                class: "ask-bubble ai ask-typing",
                                span { class: "dot" }
                                span { class: "dot" }
                                span { class: "dot" }
                            }
                        }
                    }
                }
                if !error.read().is_empty() {
                    div { class: "ask-error", "{error.read()}" }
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

/// Push the user's turn and fetch the answer. The user message stays even on
/// failure so the question can simply be asked again; errors surface on the
/// error line below the message list.
fn send(
    mut messages: Signal<Vec<Bubble>>,
    mut input: Signal<String>,
    mut busy: Signal<bool>,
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
    busy.set(true);
    messages.write().push(Bubble::User(text));
    // Multi-turn context: the freshest HISTORY_CAP bubbles, including the
    // question just pushed.
    let start = messages.read().len().saturating_sub(HISTORY_CAP);
    let history: Vec<ChatMessage> = messages.read()[start..]
        .iter()
        .map(Bubble::to_wire)
        .collect();
    let provider = provider.to_string();
    spawn(async move {
        let outcome = ask::complete(&provider, &key, &history).await;
        busy.set(false);
        match outcome {
            Ok(answer) if answer.trim().is_empty() => {
                messages.write().push(Bubble::Assistant("(empty response)".into()));
            }
            Ok(answer) => messages.write().push(Bubble::Assistant(answer)),
            Err(e) => error.set(e.to_string()),
        }
    });
}
