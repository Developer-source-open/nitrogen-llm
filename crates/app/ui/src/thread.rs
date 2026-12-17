use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{AgentMode, ChatError, ChatMessage, Role, Target};
use wasm_bindgen::JsCast;

use crate::bridge;
use crate::icons::*;
use crate::markdown::{parse_blocks, parse_inline, Block, Inline};
use crate::state::*;

#[component]
pub fn ThreadView() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();

    // Keep the reading column pinned to the newest token only when the reader is already at the bottom.
    Effect::new(move |_| {
        let chat = ctx.active_chat.get();
        let _streaming = ctx.streaming.get();
        let _total_chars: usize = chat.messages.iter().map(|m| m.content.len()).sum();
        if !chat.messages.is_empty() && bridge::is_near_bottom("reading") {
            bridge::scroll_to_bottom("reading");
        }
    });

    // Keep the composer height in sync with its content (reset after sending).
    Effect::new(move |_| {
        if ctx.input.get().is_empty() {
            if let Some(el) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("composer"))
                .and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
            {
                let _ = web_sys::HtmlElement::style(&el).set_property("height", "auto");
            }
        }
    });

    view! {
        <main class="center">
            <TopBar/>
            <div class="reading" id="reading">
                <div class="reading-col">
                    {move || {
                        let chat = ctx.active_chat.get();
                        if chat.messages.is_empty() {
                            return view! { <EmptyState/> }.into_any();
                        }
                        let streaming = ctx.streaming.get();
                        let live = ctx.live.get();
                        let live_here = live.chat_id.as_deref() == Some(chat.id.as_str());
                        let total = chat.messages.len();
                        let chat_id = chat.id.clone();
                        let turns = chat
                            .messages
                            .iter()
                            .enumerate()
                            .map(|(index, message)| {
                                let is_tail = index + 1 == total;
                                let live_tail = if is_tail && live_here && streaming && message.role == Role::Assistant {
                                    Some(live.clone())
                                } else {
                                    None
                                };
                                render_turn(ctx, &chat_id, index, total, message, live_tail.as_ref())
                            })
                            .collect_view();
                        let error_for_chat = if live_here && !streaming && live.error.is_some() {
                            live.error.clone()
                        } else {
                            None
                        };
                        view! {
                            <div class="turns">{turns}</div>
                            {error_for_chat.map(|err| render_error_banner(ctx, err))}
                        }.into_any()
                    }}
                </div>
            </div>
            <Composer/>
        </main>
    }
}

#[component]
fn TopBar() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <header class="topbar">
            <div class="topbar-title" title=move || ctx.active_chat.get().title>
                {move || {
                    let title = ctx.active_chat.get().title;
                    if title.trim().is_empty() { "New thread".to_string() } else { title }
                }}
            </div>
            <div class="topbar-actions">
                <button
                    class="top-btn"
                    disabled=move || ctx.streaming.get()
                    title=move || if ctx.streaming.get() { "Stop the reply before switching models." } else { "Switch model" }
                    on:click=move |_| ctx.modal.set(Modal::Models)
                >
                    <span class="target-dot"></span>
                    <span class="target-text">{move || ctx.target_label()}</span>
                    <Icon name="chevron-down" size=13/>
                </button>
                <button
                    class=move || if ctx.settings.get().agent_enabled { "top-icon-btn agent-on" } else { "top-icon-btn" }
                    disabled=move || ctx.streaming.get()
                    title=move || if ctx.streaming.get() { "Stop the reply before changing agent settings." } else { "Agent settings: cloud model, workspace tools, file writes, Individual or Workforce mode" }
                    aria-label="Agent settings"
                    on:click=move |_| ctx.modal.set(Modal::Agent)
                >
                    <Icon name="terminal" size=15/>
                    <span class="top-action-label">"Agent"</span>
                </button>
                <button
                    class="top-icon-btn"
                    disabled=move || ctx.streaming.get()
                    title=move || if ctx.streaming.get() { "Stop the reply before changing skills." } else { "Skills: reusable instructions for the agent" }
                    aria-label="Skills"
                    on:click=move |_| ctx.modal.set(Modal::Skills)
                >
                    <Icon name="book" size=15/>
                    <span class="top-action-label">"Skills"</span>
                </button>
                <button
                    class="top-icon-btn"
                    disabled=move || ctx.streaming.get()
                    title=move || if ctx.streaming.get() { "Stop the reply before changing integrations." } else { "Integrations: Composio toolkits" }
                    aria-label="Integrations"
                    on:click=move |_| ctx.modal.set(Modal::Integrations)
                >
                    <Icon name="link" size=15/>
                    <span class="top-action-label">"Integrations"</span>
                </button>
                <button
                    class="top-icon-btn"
                    disabled=move || ctx.streaming.get()
                    title=move || if ctx.streaming.get() { "Stop the reply before switching models." } else { "Browse the public Hugging Face Hub" }
                    aria-label="Browse Hugging Face Hub"
                    on:click=move |_| ctx.modal.set(Modal::Hf)
                >
                    <Icon name="hub" size=15/>
                    <span class="top-action-label">"HF Hub"</span>
                </button>
                {(ctx.platform.get_untracked() != "web").then(|| view! {
                    <button
                        class="top-icon-btn"
                        disabled=move || ctx.streaming.get()
                        title=move || if ctx.streaming.get() { "Stop the reply before switching models." } else { "Import a GGUF or safetensors model" }
                        aria-label="Import a model"
                        on:click=move |_| open_import(ctx, None, 0)
                    >
                        <Icon name="import" size=15/>
                        <span class="top-action-label">"Import"</span>
                    </button>
                })}
            </div>
        </header>
    }
}

#[component]
fn EmptyState() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <section class="empty">
            <div class="empty-kicker">"New thread"</div>
            <h1 class="empty-title">"Ask anything. No key, no account."</h1>
            <p class="empty-copy">
                "Nitrogen sends your message to the first free, keyless route that answers. Nothing here is metered or paywalled, and no account or API key is involved. Turn on Agent to let a cloud model read or edit files in a workspace you choose and use Composio integrations; skills add reusable instructions."
            </p>
            <div class="route-panel">
                <div class="route-head">
                    <span class="route-title">"Live routes"</span>
                    <button
                        class="btn btn-quiet btn-small"
                        disabled=move || ctx.catalog_loading.get()
                        on:click=move |_| refresh_catalog(ctx)
                    >
                        <Icon name="refresh" size=13/>
                        <span>{move || if ctx.catalog_loading.get() { "Checking…" } else { "Re-check" }}</span>
                    </button>
                </div>
                {move || {
                    let loading = ctx.catalog_loading.get();
                    let catalog = ctx.catalog.get();
                    let error = ctx.catalog_error.get();
                    if let Some(err) = error {
                        return view! {
                            <div class="route-error">
                                <Icon name="warning" size=14/>
                                <span>{format!("Route status could not be loaded: {err}")}</span>
                            </div>
                        }.into_any();
                    }
                    let Some(cat) = catalog else {
                        if loading {
                            return view! {
                                <div class="route-loading" role="status">
                                    <span class="pulse-dot"></span>
                                    <span>"Checking Kilo Gateway, OVHcloud AI Endpoints and AI Horde…"</span>
                                </div>
                            }.into_any();
                        }
                        return view! {
                            <div class="route-loading">"Route status is not loaded yet. Use Re-check."</div>
                        }.into_any();
                    };
                    let rows = cat.providers.iter().map(|p| {
                        let ok = p.ok;
                        let sub = if ok {
                            format!("live · {} models · default {}", p.model_count, p.default_model)
                        } else {
                            format!("unreachable · {}", p.error.clone().unwrap_or_else(|| "no response".to_string()))
                        };
                        let title = p.note.clone();
                        view! {
                            <div class="route-row" title=title>
                                <span class=if ok { "status-dot live" } else { "status-dot off" }></span>
                                <div class="route-text">
                                    <div class="route-name">{p.name.clone()}</div>
                                    <div class=if ok { "route-sub" } else { "route-sub route-sub-error" }>{sub}</div>
                                </div>
                            </div>
                        }
                    }).collect_view();
                    view! {
                        <div class="route-list">{rows}</div>
                        <div class="route-meta">
                            {format!(
                                "Checked {}. Free routes share public capacity; limits are set by their operators, not by Nitrogen.",
                                short_datetime(&cat.fetched_at)
                            )}
                        </div>
                    }.into_any()
                }}
            </div>
            <p class="empty-note">
                "If every cloud route is busy, queued or down, Nitrogen stops and tells you. It offers to run a small built-in model on this machine instead, and it never switches silently. AI Horde has a public queue; its position is shown before a reply starts."
            </p>
            <div class="empty-shortcuts">
                <span><kbd>{move || mod_key_hint(ctx, "K")}</kbd>" command palette"</span>
                <span><kbd>"Enter"</kbd>" send"</span>
                <span><Icon name="import" size=13/>" drop a model file to import"</span>
            </div>
        </section>
    }
}

fn render_turn(
    ctx: AppCtx,
    chat_id: &str,
    index: usize,
    total: usize,
    message: &ChatMessage,
    live_tail: Option<&Live>,
) -> AnyView {
    let is_last = index + 1 == total;
    if message.role == Role::User {
        return view! {
            <article class="turn turn-user">
                <div class="turn-head">
                    <span class="turn-marker user"></span>
                    <span class="role-mark">"You"</span>
                </div>
                <div class="user-text">{message.content.clone()}</div>
            </article>
        }.into_any();
    }

    let streaming = ctx.streaming.get_untracked();
    let live = ctx.live.get_untracked();
    let live_here = live.chat_id.as_deref() == Some(chat_id);
    let is_live_tail = is_last && streaming && live_here && live_tail.is_some();

    let header: AnyView = if let Some(meta) = message.meta.clone() {
        let provider = if meta.provider_name.trim().is_empty() { meta.provider.clone() } else { meta.provider_name.clone() };
        let mut metrics: Vec<String> = Vec::new();
        if let Some(tokens) = meta.tokens {
            metrics.push(format!("{tokens}{} tokens", if meta.tokens_estimated { " est." } else { "" }));
        }
        if let Some(tps) = meta.tokens_per_sec {
            metrics.push(format_tps(tps));
        }
        if let Some(first) = meta.first_token_ms {
            metrics.push(format!("first token {}", format_ms(first)));
        }
        let finish_tag = meta.finish_reason.as_deref().and_then(|reason| match reason {
            "stopped" => Some("stopped"),
            "incomplete" => Some("incomplete"),
            "length" => Some("length limit"),
            _ => None,
        });
        view! {
            <div class="turn-head">
                <span class="turn-marker"></span>
                <span class="assistant-title">{provider}</span>
                <span class="assistant-model">{meta.model.clone()}</span>
                {finish_tag.map(|tag| view! { <span class="finish-tag">{tag}</span> })}
                <span class="assistant-metrics">{metrics.join(" / ")}</span>
            </div>
        }.into_any()
    } else if is_live_tail {
        let provider = if live.provider_name.trim().is_empty() { "Routing".to_string() } else { live.provider_name.clone() };
        view! {
            <div class="turn-head">
                <span class="turn-marker live"></span>
                <span class="assistant-title">{provider}</span>
                <span class="assistant-model">{live.model.clone()}</span>
                <span class="assistant-metrics"><span class="live-tag">"live"</span></span>
            </div>
        }.into_any()
    } else {
        view! {
            <div class="turn-head">
                <span class="turn-marker"></span>
                <span class="assistant-title">"Assistant"</span>
            </div>
        }.into_any()
    };

    let content = message.content.clone();
    let body: AnyView = if !content.is_empty() {
        let blocks = parse_blocks(&content);
        let blocks_view = blocks
            .into_iter()
            .map(|block| match block {
                Block::Prose(text) => render_prose(text),
                Block::Code { lang, code } => view! { <CodeBlock lang code/> }.into_any(),
            })
            .collect_view();
        let show_caret = is_live_tail;
        view! {
            <div class="prose">
                {blocks_view}
                {show_caret.then(|| view! { <span class="stream-caret" aria-hidden="true"></span> })}
            </div>
        }.into_any()
    } else if is_live_tail {
        render_live_placeholder(ctx, live_tail.unwrap_or(&live))
    } else {
        ().into_any()
    };

    let saved_steps = message.meta.as_ref().map(|meta| meta.tool_steps.clone()).unwrap_or_default();
    view! {
        <article class=if is_live_tail { "turn turn-assistant is-live" } else { "turn turn-assistant" }>
            {header}
            {(!saved_steps.is_empty()).then(|| render_saved_tool_steps(saved_steps))}
            {body}
        </article>
    }.into_any()
}

fn render_saved_tool_steps(steps: Vec<String>) -> AnyView {
    view! {
        <div class="tool-trace" aria-label="Tool steps">
            <div class="tool-trace-head">"Tool steps"</div>
            {steps.into_iter().map(|step| view! {
                <div class="tool-step">
                    <span class="tool-step-dot"></span>
                    <span class="tool-step-output">{step}</span>
                </div>
            }).collect_view()}
        </div>
    }.into_any()
}

fn render_live_tool_steps(steps: &[LiveToolStep]) -> AnyView {
    if steps.is_empty() {
        return ().into_any();
    }
    view! {
        <div class="tool-trace live-trace" aria-label="Tool steps">
            {steps.iter().map(|step| view! {
                <div class=if step.ok { "tool-step" } else { "tool-step failed" }>
                    <span class="tool-step-dot"></span>
                    <span class="tool-step-name">{step.name.clone()}</span>
                    <span class="tool-step-output">{step.output.clone()}</span>
                </div>
            }).collect_view()}
        </div>
    }.into_any()
}

fn render_prose(text: String) -> AnyView {
    let parts = parse_inline(&text)
        .into_iter()
        .map(|part| match part {
            Inline::Text(value) => view! { <span>{value}</span> }.into_any(),
            Inline::Code(value) => view! { <code class="inline-code">{value}</code> }.into_any(),
        })
        .collect_view();
    view! { <p>{parts}</p> }.into_any()
}

#[component]
fn CodeBlock(lang: String, code: String) -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let copied = RwSignal::new(false);
    let code_for_copy = code.clone();
    let label = if lang.trim().is_empty() { "code".to_string() } else { lang.trim().to_string() };
    let has_newline = code.ends_with('\n');
    let _ = has_newline;
    view! {
        <div class="code-block">
            <div class="code-head">
                <span class="code-lang">{label}</span>
                <button
                    class="copy-btn"
                    aria-label="Copy code block"
                    on:click=move |_| {
                        let text = code_for_copy.clone();
                        spawn_local(async move {
                            if bridge::copy_text(&text).await {
                                copied.set(true);
                                bridge::sleep(1700).await;
                                copied.set(false);
                            } else {
                                show_notice(ctx, "Could not copy to the clipboard.");
                            }
                        });
                    }
                >
                    {move || if copied.get() {
                        view! { <Icon name="check" size=12/> }.into_any()
                    } else {
                        view! { <Icon name="copy" size=12/> }.into_any()
                    }}
                    <span>{move || if copied.get() { "Copied" } else { "Copy" }}</span>
                </button>
            </div>
            <pre><code>{code.clone()}</code></pre>
        </div>
    }
}

fn render_live_placeholder(ctx: AppCtx, live: &Live) -> AnyView {
    if let Some(position) = live.queue_position.filter(|p| *p > 0) {
        let eta = match live.queue_eta {
            Some(seconds) => format!("Estimated wait: about {seconds} s. Public queue; the position updates when a worker picks it up."),
            None => "Estimated wait is not known yet. Public queue; the position updates when a worker picks it up.".to_string(),
        };
        return view! {
            <div class="queue-banner" role="status" aria-live="polite">
                <p class="queue-line">{format!("Cloud queue: {position} ahead, switch to local?")}</p>
                <div class="queue-actions">
                    <button class="btn btn-primary" on:click=move |_| switch_to_local(ctx)>
                        <Icon name="chip" size=14/>
                        <span>"Switch to local"</span>
                    </button>
                    <span class="queue-eta">{eta}</span>
                </div>
            </div>
        }.into_any();
    }

    match live.phase {
        LivePhase::Downloading => {
            let progress = live.progress.unwrap_or(0.0).clamp(0.0, 1.0);
            let percent = progress * 100.0;
            let message = live
                .status_message
                .clone()
                .unwrap_or_else(|| "Downloading model weights…".to_string());
            view! {
                <div class="live-placeholder" role="status" aria-live="polite">
                    <div class="live-status-line">
                        <span class="pulse-dot"></span>
                        <span>{format!("Downloading model weights · {percent:.0}%")}</span>
                    </div>
                    <div class="progress-track" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow=format!("{percent:.0}")>
                        <div class="progress-fill" style:width=format!("{percent:.1}%")></div>
                    </div>
                    <div class="live-note">{format!("{message}. This happens once; weights are cached in your local data folder.")}</div>
                </div>
            }.into_any()
        }
        _ => {
            let label = if let Some(msg) = live.status_message.clone().filter(|m| !m.trim().is_empty()) {
                msg
            } else {
                match live.phase {
                    LivePhase::Preparing => "Preparing the local runner…".to_string(),
                    LivePhase::LoadingModel => "Loading the model into memory…".to_string(),
                    LivePhase::Queued => "Waiting in the public queue…".to_string(),
                    LivePhase::Waiting => {
                        if live.provider_name.trim().is_empty() {
                            "Waiting for a free route…".to_string()
                        } else {
                            format!("Waiting for {}…", live.provider_name)
                        }
                    }
                    LivePhase::Connecting => "Connecting to the free cloud pool…".to_string(),
                    LivePhase::Streaming => String::new(),
                    other => other.label().to_string(),
                }
            };
            let steps = render_live_tool_steps(&live.tool_steps);
            view! {
                <div class="live-placeholder" role="status" aria-live="polite">
                    <div class="live-status-line">
                        <span class="pulse-dot"></span>
                        <span>{label}</span>
                    </div>
                    {steps}
                </div>
            }.into_any()
        }
    }
}

fn render_error_banner(ctx: AppCtx, error: ChatError) -> AnyView {
    let can_local = error.can_run_local;
    let attempts = error.attempts.clone();
    let show_attempts = attempts.len() > 1;
    view! {
        <div class="error-banner" role="alert">
            <div class="error-title">
                <Icon name="warning" size=14/>
                <span>"Reply failed"</span>
            </div>
            <p class="error-message">{error.message.clone()}</p>
            {show_attempts.then(|| view! {
                <ul class="attempt-list">
                    {attempts.iter().map(|attempt| {
                        let retry = attempt.retry_after_secs.map(|s| format!(" (retry after {s} s)")).unwrap_or_default();
                        view! {
                            <li>
                                <span class="attempt-provider">{attempt.provider_name.clone()}</span>
                                <span>{format!("{}{retry}", attempt.message)}</span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            })}
            <div class="error-actions">
                {can_local.then(|| view! {
                    <button class="btn btn-primary" on:click=move |_| switch_to_local(ctx)>
                        <Icon name="chip" size=14/>
                        <span>"Run on this machine"</span>
                    </button>
                })}
                <button class="btn" on:click=move |_| retry_generation(ctx)>"Try again"</button>
                <button class="btn btn-quiet" on:click=move |_| dismiss_error(ctx)>"Dismiss"</button>
            </div>
        </div>
    }.into_any()
}

#[component]
fn Composer() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <div class="composer-wrap">
            <div class="composer">
                <div class="composer-box">
                    <textarea
                        id="composer"
                        class="composer-input"
                        rows="1"
                        spellcheck="true"
                        aria-label="Message"
                        prop:value=move || ctx.input.get()
                        placeholder=move || composer_placeholder(ctx)
                        on:input=move |ev| {
                            let value = event_target_value(&ev);
                            ctx.input.set(value);
                            if let Some(target) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlTextAreaElement>().ok()) {
                                let style = web_sys::HtmlElement::style(&target);
                                let _ = style.set_property("height", "auto");
                                let height = target.scroll_height().clamp(26, 180);
                                let _ = style.set_property("height", &format!("{height}px"));
                            }
                        }
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" && !ev.shift_key() && !ev.is_composing() {
                                ev.prevent_default();
                                if !ctx.streaming.get_untracked() {
                                    send_message(ctx);
                                }
                            }
                        }
                    ></textarea>
                    {move || {
                        if ctx.streaming.get() {
                            let cancelling = ctx.cancel_requested.get();
                            view! {
                                <button
                                    class="send-btn stop-btn"
                                    aria-label="Stop generating"
                                    title="Stop generating"
                                    disabled=cancelling
                                    on:click=move |_| cancel_stream(ctx)
                                >
                                    <Icon name="stop" size=15/>
                                </button>
                            }.into_any()
                        } else {
                            let empty = ctx.input.get().trim().is_empty();
                            view! {
                                <button
                                    class="send-btn"
                                    aria-label="Send message"
                                    title="Send message"
                                    disabled=empty
                                    on:click=move |_| send_message(ctx)
                                >
                                    <Icon name="arrow-up" size=16/>
                                </button>
                            }.into_any()
                        }
                    }}
                </div>
                <div class="composer-hint">
                    {move || {
                        if ctx.streaming.get() {
                            view! {
                                <span class="hint-live"><span class="pulse-dot"></span>"Streaming. Stop to cancel; you can draft the next message."</span>
                            }.into_any()
                        } else {
                            view! {
                                <span>"Enter to send / Shift+Enter for a new line"</span>
                            }.into_any()
                        }
                    }}
                    <span class="composer-hint-right">
                        {move || {
                            let settings = ctx.settings.get();
                            if settings.agent_enabled && settings.agent_mode == AgentMode::Workforce {
                                "workforce · same model + role subagents".to_string()
                            } else if settings.agent_enabled {
                                "agent · cloud model + local tools".to_string()
                            } else if settings.target.is_local() {
                                format!("runs in-process on {}", ctx.device_name.get())
                            } else {
                                format!("{} commands", mod_key_hint(ctx, "K"))
                            }
                        }}
                    </span>
                </div>
            </div>
        </div>
    }
}

fn composer_placeholder(ctx: AppCtx) -> String {
    if ctx.streaming.get_untracked() {
        return "Reply is streaming. Draft the next message here…".to_string();
    }
    let settings = ctx.settings.get_untracked();
    if settings.agent_enabled && settings.agent_mode == AgentMode::Workforce {
        return "Ask the workforce to research, build or review…".to_string();
    }
    if settings.agent_enabled {
        return "Ask the agent to read, edit or use integrations…".to_string();
    }
    match &settings.target {
        Target::Auto => "Message the free cloud pool…".to_string(),
        Target::Cloud { .. } => format!("Message {}…", ctx.target_label()),
        Target::Local { .. } => format!("Message {}…", ctx.target_label()),
    }
}
