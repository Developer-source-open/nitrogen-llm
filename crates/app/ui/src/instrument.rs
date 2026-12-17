use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{Sampling, Target};
use wasm_bindgen::JsCast;

use crate::bridge;
use crate::icons::*;
use crate::state::*;

#[component]
pub fn Instrument() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <aside class="instrument" aria-label="Instrument panel">
            <div class="inst-head">
                <span class="inst-title">"Instrument"</span>
                {move || {
                    let live = active_live(ctx);
                    let streaming = ctx.streaming.get();
                    let phase = if streaming {
                        live.as_ref().map(|l| l.phase).unwrap_or(LivePhase::Connecting)
                    } else {
                        live.as_ref().map(|l| l.phase).unwrap_or(LivePhase::Idle)
                    };
                    let dot_class = if streaming { "status-dot busy" } else if phase == LivePhase::Done { "status-dot live" } else { "status-dot off" };
                    view! {
                        <span class="live-badge">
                            <span class=dot_class></span>
                            <span>{phase.label()}</span>
                        </span>
                    }
                }}
            </div>

            <section class="inst-section">
                <h2 class="inst-label">"Route"</h2>
                <div class="inst-primary">{move || ctx.target_label()}</div>
                <p class="inst-model">
                    {move || {
                        let live = active_live(ctx);
                        let streaming = ctx.streaming.get();
                        if streaming {
                            if let Some(live) = live {
                                let provider = if live.provider_name.trim().is_empty() { "Routing".to_string() } else { live.provider_name.clone() };
                                return format!("Trying {provider} / {}", live.model);
                            }
                        }
                        let settings = ctx.settings.get();
                        match &settings.target {
                            Target::Auto => match ctx.catalog.get() {
                                Some(cat) if !cat.providers.is_empty() => format!(
                                    "Tries {} in order. Fails over before any visible text.",
                                    cat.providers.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(" → ")
                                ),
                                _ => "Kilo Gateway → OVHcloud AI Endpoints → AI Horde, in order.".to_string(),
                            },
                            Target::Cloud { provider, model } => {
                                let catalog = ctx.catalog.get();
                                let name = catalog.as_ref().and_then(|c| c.providers.iter().find(|p| &p.id == provider)).map(|p| p.name.clone()).unwrap_or_else(|| provider.clone());
                                let note = catalog.as_ref().and_then(|c| c.providers.iter().find(|p| &p.id == provider)).map(|p| p.note.clone()).unwrap_or_default();
                                if note.is_empty() { format!("{name} · pinned model {model}. No failover.") } else { format!("{name}: {note}") }
                            }
                            Target::Local { .. } => "Runs in-process with candle. Imported and local models never leave this machine.".to_string(),
                        }
                    }}
                </p>
                <div class="inst-kv">
                    <span>"Agent"</span>
                    <span>{move || {
                        let settings = ctx.settings.get();
                        if settings.agent_enabled && settings.agent_mode == nitrogen_types::AgentMode::Workforce {
                            format!("on · workforce · {} roles · same model", settings.workforce_roles.len())
                        } else if settings.agent_enabled {
                            "on · individual · cloud model + local tools".to_string()
                        } else {
                            "off · plain chat".to_string()
                        }
                    }}</span>
                </div>
                <div class="inst-kv">
                    <span>"Local engine"</span>
                    <span>{move || format!("candle · {}", ctx.device_name.get())}</span>
                </div>
            </section>

            <section class="inst-section">
                <h2 class="inst-label">"Live"</h2>
                {move || {
                    let _tick = ctx.tick.get();
                    let now = ctx.now_ms.get();
                    let live = active_live(ctx);
                    let streaming = ctx.streaming.get();
                    let phase = if streaming {
                        live.as_ref().map(|l| l.phase).unwrap_or(LivePhase::Connecting)
                    } else {
                        live.as_ref().map(|l| l.phase).unwrap_or(LivePhase::Idle)
                    };
                    let state_class = if phase == LivePhase::Failed {
                        "readout-value error-val"
                    } else if phase.is_active() {
                        "readout-value live-val"
                    } else {
                        "readout-value"
                    };
                    let first = live.as_ref().and_then(|l| l.first_token_ms).map(format_ms).unwrap_or_else(|| "—".to_string());
                    let tps = live.as_ref().and_then(|l| l.live_tps(now)).map(format_tps).unwrap_or_else(|| "—".to_string());
                    let (tokens, estimated) = match live.as_ref().and_then(|l| l.token_count()) {
                        Some(count) => (if live.as_ref().map(|l| l.tokens_are_estimated()).unwrap_or(false) {
                            format!("~{count} est.")
                        } else {
                            count.to_string()
                        }, live.as_ref().map(|l| l.tokens_are_estimated()).unwrap_or(false)),
                        None => ("—".to_string(), false),
                    };
                    let latency = live.as_ref().and_then(|l| l.elapsed_ms(now)).map(format_ms).unwrap_or_else(|| "—".to_string());
                    let queue = live
                        .as_ref()
                        .and_then(|l| l.queue_position.filter(|p| *p > 0))
                        .map(|p| match live.as_ref().and_then(|l| l.queue_eta) {
                            Some(eta) => format!("#{p} ahead / about {eta} s"),
                            None => format!("#{p} ahead"),
                        })
                        .unwrap_or_else(|| "—".to_string());
                    let note = if estimated && phase.is_active() {
                        "Tokens marked ~ are estimated from characters until the provider reports usage."
                    } else if phase == LivePhase::Done {
                        "Final numbers come from the provider or the local tokenizer."
                    } else if phase == LivePhase::Idle {
                        "Readouts update while a reply streams."
                    } else {
                        "Timings are measured on this machine."
                    };
                    view! {
                        <dl class="readout-grid">
                            <div class="readout readout-wide">
                                <dt>"State"</dt>
                                <dd class=state_class>{phase.label()}</dd>
                            </div>
                            <div class="readout">
                                <dt>"First token"</dt>
                                <dd>{first}</dd>
                            </div>
                            <div class="readout">
                                <dt>"Speed"</dt>
                                <dd>{tps}</dd>
                            </div>
                            <div class="readout">
                                <dt>"Tokens"</dt>
                                <dd>{tokens}</dd>
                            </div>
                            <div class="readout">
                                <dt>"Latency"</dt>
                                <dd>{latency}</dd>
                            </div>
                            <div class="readout readout-wide">
                                <dt>"Queue"</dt>
                                <dd>{queue}</dd>
                            </div>
                        </dl>
                        <div class="readout-note">{note}</div>
                    }
                }}
            </section>

            <section class="inst-section">
                <div class="inst-label-row">
                    <h2 class="inst-label">"Sampling"</h2>
                    <button
                        class="link-quiet"
                        disabled=move || ctx.streaming.get()
                        title="Reset to 0.70 / 0.90 / model default"
                        on:click=move |_| {
                            ctx.settings.update(|s| s.sampling = Sampling::default());
                            persist_settings(ctx);
                        }
                    >"Reset"</button>
                </div>
                {move || {
                    let sampling = ctx.settings.get().sampling;
                    let disabled = ctx.streaming.get();
                    view! {
                        <div class="field">
                            <div class="field-head">
                                <label for="sampling-temp">"Temperature"</label>
                                <span class="field-val">{format!("{:.2}", sampling.temperature)}</span>
                            </div>
                            <input
                                id="sampling-temp"
                                type="range"
                                min="0"
                                max="2"
                                step="0.05"
                                prop:value=sampling.temperature.to_string()
                                disabled=disabled
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f32>() {
                                        let value = value.clamp(0.0, 2.0);
                                        ctx.settings.update(|s| s.sampling.temperature = value);
                                        persist_settings(ctx);
                                    }
                                }
                            />
                        </div>
                        <div class="field">
                            <div class="field-head">
                                <label for="sampling-top-p">"Top-p"</label>
                                <span class="field-val">{format!("{:.2}", sampling.top_p)}</span>
                            </div>
                            <input
                                id="sampling-top-p"
                                type="range"
                                min="0.05"
                                max="1"
                                step="0.05"
                                prop:value=sampling.top_p.to_string()
                                disabled=disabled
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse::<f32>() {
                                        let value = value.clamp(0.05, 1.0);
                                        ctx.settings.update(|s| s.sampling.top_p = value);
                                        persist_settings(ctx);
                                    }
                                }
                            />
                        </div>
                        <div class="field field-inline">
                            <label class="field-label" for="sampling-max">"Max tokens"</label>
                            <input
                                id="sampling-max"
                                class="num-input"
                                type="number"
                                min="0"
                                step="1"
                                prop:value=sampling.max_tokens.to_string()
                                disabled=disabled
                                on:change=move |ev| {
                                    let raw = event_target_value(&ev);
                                    match raw.trim().parse::<u32>() {
                                        Ok(value) => {
                                            ctx.settings.update(|s| s.sampling.max_tokens = value);
                                            persist_settings(ctx);
                                        }
                                        _ => {
                                            show_notice(ctx, "Max tokens must be 0 (model default) or a positive whole number.");
                                            let current = ctx.settings.get_untracked().sampling.max_tokens;
                                            if let Some(input) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                                let _ = input.set_value(&current.to_string());
                                            }
                                        }
                                    }
                                }
                            />
                        </div>
                        <p class="inst-note">"0 means no cap from Nitrogen: cloud models use their own output limit. Applied to the next message; changes save locally as you go."</p>
                    }
                }}
            </section>

            <section class="inst-section">
                <h2 class="inst-label">"Local OpenAI endpoint"</h2>
                {move || {
                    if ctx.platform.get() == "web" {
                        return view! {
                            <p class="inst-note">"The localhost OpenAI endpoint, in-process candle models and model import run in the desktop app only. This hosted build uses the free cloud routes."</p>
                        }.into_any();
                    }
                    let endpoint = ctx.endpoint.get();
                    let enabled_pref = ctx.settings.get().endpoint_enabled;
                    let running = endpoint.enabled && endpoint.running;
                    let has_error = endpoint.error.is_some();
                    let status_line = if running {
                        format!("Listening on 127.0.0.1:{} · loopback only, no key.", endpoint.port)
                    } else if let Some(err) = endpoint.error.clone() {
                        err
                    } else if enabled_pref {
                        "Starting the endpoint…".to_string()
                    } else {
                        "Off. Enable it to accept OpenAI-compatible requests from tools on this machine.".to_string()
                    };
                    let url = endpoint.url.clone().unwrap_or_default();
                    view! {
                        <div class="switch-row">
                            <span class="switch-label">"Enable endpoint"</span>
                            <button
                                class="switch"
                                role="switch"
                                aria-label="Enable the local OpenAI-compatible endpoint"
                                aria-checked=if enabled_pref { "true" } else { "false" }
                                on:click=move |_| {
                                    let next = !ctx.settings.get_untracked().endpoint_enabled;
                                    set_endpoint_enabled(ctx, next);
                                }
                            >
                                <span class="knob"></span>
                            </button>
                        </div>
                        <div class="field field-inline endpoint-port">
                            <label class="field-label" for="endpoint-port">"Port"</label>
                            <input
                                id="endpoint-port"
                                class="num-input"
                                type="number"
                                min="1024"
                                max="65535"
                                prop:value=ctx.settings.get().endpoint_port.to_string()
                                on:change=move |ev| {
                                    let raw = event_target_value(&ev);
                                    match raw.trim().parse::<u16>() {
                                        Ok(port) if port >= 1024 => set_endpoint_port(ctx, port),
                                        _ => {
                                            show_notice(ctx, "Choose a port between 1024 and 65535.");
                                            let current = ctx.settings.get_untracked().endpoint_port;
                                            if let Some(input) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                                let _ = input.set_value(&current.to_string());
                                            }
                                        }
                                    }
                                }
                            />
                        </div>
                        <div class=if has_error { "endpoint-status endpoint-error" } else { "endpoint-status" }>{status_line}</div>
                        {running.then(|| {
                            let url_copy = url.clone();
                            view! {
                                <div class="endpoint-url-row">
                                    <code class="endpoint-url">{url.clone()}</code>
                                    <button
                                        class="copy-btn"
                                        aria-label="Copy endpoint URL"
                                        on:click=move |_| {
                                            let text = url_copy.clone();
                                            spawn_local(async move {
                                                if !bridge::copy_text(&text).await {
                                                    show_notice(ctx, "Could not copy the endpoint URL.");
                                                }
                                            });
                                        }
                                    >
                                        <Icon name="copy" size=12/><span>"Copy"</span>
                                    </button>
                                </div>
                            }
                        })}
                        <p class="inst-note">"OpenAI-compatible /v1/models and /v1/chat/completions. Request models: nitrogen-auto, local, local:<id>, or an exact catalog id."</p>
                    }.into_any()
                }}
            </section>

            <p class="inst-footnote">
                "Free cloud routes share public capacity. Their operators set the rate limits and queues; Nitrogen adds none of its own: no quota, no metering, no account, no telemetry."
            </p>
        </aside>
    }
}
