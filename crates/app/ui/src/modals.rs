use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{
    build_custom_role, is_non_chat_pipeline, AgentMode, HfModelSummary, HfResolution, HfSearchPage, Skill, Target, ThemePref,
};
use serde_json::json;
use wasm_bindgen::JsCast;

use crate::api::{ComposioStatusDto, ComposioToolkitDto, ConnectLinkDto, ImportResult};
use crate::bridge::{self, call};
use crate::icons::*;
use crate::state::*;

#[component]
pub fn ModalHost() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    move || {
        let modal = ctx.modal.get();
        let inner: AnyView = match modal {
            Modal::None => return ().into_any(),
            Modal::Palette => view! { <PaletteModal/> }.into_any(),
            Modal::Models => view! { <ModelsModal/> }.into_any(),
            Modal::Import => view! { <ImportModal/> }.into_any(),
            Modal::Providers => view! { <crate::providers_modal::ProvidersModal/> }.into_any(),
            Modal::Settings => view! { <SettingsModal/> }.into_any(),
            Modal::Agent => view! { <AgentModal/> }.into_any(),
            Modal::Workforce => view! { <WorkforceModal/> }.into_any(),
            Modal::Skills => view! { <SkillsModal/> }.into_any(),
            Modal::Integrations => view! { <IntegrationsModal/> }.into_any(),
        };
        view! {
            // Close only on the backdrop itself. A button inside a modal that switches to another
            // modal removes its own modal from the page during the click; the click then reaches
            // the shared backdrop, whose target is that button, not the backdrop.
            <div class="modal-backdrop" on:click=move |ev| {
                let on_backdrop = ev
                    .target()
                    .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                    .and_then(|element| element.get_attribute("class"))
                    .map(|class| class.split_whitespace().any(|name| name == "modal-backdrop"))
                    .unwrap_or(false);
                if on_backdrop {
                    ctx.modal.set(Modal::None);
                }
            }>
                {inner}
            </div>
        }.into_any()
    }
}

fn close_modal(ctx: AppCtx) {
    ctx.modal.set(Modal::None);
    focus_composer_later(ctx);
}

// ---------------------------------------------------------------- Command palette

#[derive(Clone)]
struct PaletteItem {
    group: &'static str,
    label: String,
    hint: String,
    icon: &'static str,
    action: PaletteAction,
}

#[derive(Clone)]
enum PaletteAction {
    NewThread,
    Models,
    Import,
    Providers,
    Settings,
    Agent,
    Workforce,
    Skills,
    Integrations,
    Theme(ThemePref),
    Stop,
    Retry,
    LocalFallback,
    Target(Target),
    ImportedCloud { id: String, name: String },
    ImportedLocal { id: String, name: String },
}

fn palette_items(ctx: AppCtx, raw_query: &str) -> Vec<PaletteItem> {
    let query = raw_query.trim().to_ascii_lowercase();
    let streaming = ctx.streaming.get_untracked();
    let live = ctx.live.get_untracked();
    let settings = ctx.settings.get_untracked();
    let catalog = ctx.catalog.get_untracked();
    let locals = ctx.local_models.get_untracked();
    let routes = ctx.imported_routes.get_untracked();
    let mut items: Vec<PaletteItem> = Vec::new();

    if !streaming {
        items.push(PaletteItem {
            group: "Session",
            label: "New session".to_string(),
            hint: mod_key_hint(ctx, "N"),
            icon: "plus",
            action: PaletteAction::NewThread,
        });
    } else {
        items.push(PaletteItem {
            group: "Session",
            label: "Stop generation".to_string(),
            hint: "cancel the streaming reply".to_string(),
            icon: "stop",
            action: PaletteAction::Stop,
        });
    }
    if !streaming && (live.error.is_some() || live.phase == LivePhase::Failed) {
        items.push(PaletteItem {
            group: "Recovery",
            label: "Try last reply again".to_string(),
            hint: "resend the last prompt".to_string(),
            icon: "refresh",
            action: PaletteAction::Retry,
        });
        if live.error.as_ref().map(|e| e.can_run_local).unwrap_or(false) {
            items.push(PaletteItem {
                group: "Recovery",
                label: "Run on this machine (SmolLM2 135M)".to_string(),
                hint: "user-triggered local fallback".to_string(),
                icon: "chip",
                action: PaletteAction::LocalFallback,
            });
        }
    }
    items.push(PaletteItem {
        group: "Models",
        label: "Switch model…".to_string(),
        hint: format!("now: {}", ctx.target_label()),
        icon: "route",
        action: PaletteAction::Models,
    });
    if !streaming && ctx.platform.get_untracked() != "web" {
        items.push(PaletteItem {
            group: "Models",
            label: "Import a model…".to_string(),
            hint: "GGUF or safetensors".to_string(),
            icon: "import",
            action: PaletteAction::Import,
        });
    }
    items.push(PaletteItem {
        group: "Models",
        label: "Import providers…".to_string(),
        hint: "OpenRouter, Groq, Gemini, free Pollinations".to_string(),
        icon: "route",
        action: PaletteAction::Providers,
    });
    items.push(PaletteItem {
        group: "Agent",
        label: "Agent settings…".to_string(),
        hint: "always on · cloud model + local tools".to_string(),
        icon: "terminal",
        action: PaletteAction::Agent,
    });
    items.push(PaletteItem {
        group: "Agent",
        label: "Workforce roles…".to_string(),
        hint: format!(
            "{} · {} roles",
            if settings.agent_mode == AgentMode::Workforce { "workforce on" } else { "individual mode" },
            settings.workforce_roles.len()
        ),
        icon: "team",
        action: PaletteAction::Workforce,
    });
    items.push(PaletteItem {
        group: "Agent",
        label: "Skills…".to_string(),
        hint: format!("{} enabled", settings.enabled_skills.len()),
        icon: "book",
        action: PaletteAction::Skills,
    });
    items.push(PaletteItem {
        group: "Agent",
        label: "Integrations…".to_string(),
        hint: if settings.composio_enabled { "Composio on".to_string() } else { "Composio · bring your own key".to_string() },
        icon: "link",
        action: PaletteAction::Integrations,
    });
    items.push(PaletteItem {
        group: "App",
        label: "Open settings".to_string(),
        hint: "theme, data folder, shortcuts".to_string(),
        icon: "sliders",
        action: PaletteAction::Settings,
    });
    for (theme, label, icon) in [
        (ThemePref::System, "Theme: follow system", "monitor"),
        (ThemePref::Light, "Theme: light", "sun"),
        (ThemePref::Dark, "Theme: dark", "moon"),
    ] {
        items.push(PaletteItem {
            group: "Theme",
            label: label.to_string(),
            hint: if settings.theme == theme { "current".to_string() } else { String::new() },
            icon,
            action: PaletteAction::Theme(theme),
        });
    }
    if !streaming {
        items.push(PaletteItem {
            group: "Route",
            label: "Use Auto route".to_string(),
            hint: provider_order_label(ctx),
            icon: "route",
            action: PaletteAction::Target(Target::Auto),
        });
        for entry in &locals {
            if !entry.builtin {
                let route_ready = matches!(routes.get(&entry.id), Some(Some(_)));
                items.push(PaletteItem {
                    group: "Your models",
                    label: format!("Use {} in cloud", entry.name),
                    hint: if route_ready { "imported · cloud route ready" } else { "imported · cloud" }.to_string(),
                    icon: "cloud",
                    action: PaletteAction::ImportedCloud { id: entry.id.clone(), name: entry.name.clone() },
                });
                if entry.runnable {
                    items.push(PaletteItem {
                        group: "Your models",
                        label: format!("Use {} locally", entry.name),
                        hint: "imported · local".to_string(),
                        icon: "chip",
                        action: PaletteAction::ImportedLocal { id: entry.id.clone(), name: entry.name.clone() },
                    });
                }
                continue;
            }
            if !entry.runnable {
                continue;
            }
            items.push(PaletteItem {
                group: "Local",
                label: format!("Use local model: {}", entry.name),
                hint: format!("{} / {}", entry.format.to_uppercase(), format_bytes(entry.size_bytes)),
                icon: "chip",
                action: PaletteAction::Target(Target::Local { model: entry.id.clone() }),
            });
        }
    }
    // Cloud catalog entries only join the list once the user types, so the default palette stays short.
    if !query.is_empty() && !streaming {
        if let Some(cat) = &catalog {
            for model in &cat.models {
                items.push(PaletteItem {
                    group: "Cloud models",
                    label: format!("Use {} on {}", model.id, model.provider_name),
                    hint: "cloud".to_string(),
                    icon: "cloud",
                    action: PaletteAction::Target(Target::Cloud { provider: model.provider.clone(), model: model.id.clone() }),
                });
            }
        }
    }
    if !query.is_empty() {
        items.retain(|item| {
            item.label.to_ascii_lowercase().contains(&query)
                || item.hint.to_ascii_lowercase().contains(&query)
                || item.group.to_ascii_lowercase().contains(&query)
        });
    }
    // Never let an unfiltered cloud sweep grow without bound.
    items.truncate(80);
    items
}

fn provider_order_label(ctx: AppCtx) -> String {
    match ctx.catalog.get_untracked() {
        Some(cat) if !cat.providers.is_empty() => {
            cat.providers.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(" → ")
        }
        _ => "Nitrogen Cloud".to_string(),
    }
}

fn run_palette_action(ctx: AppCtx, action: PaletteAction) {
    match action {
        PaletteAction::NewThread => {
            ctx.modal.set(Modal::None);
            new_thread(ctx);
        }
        PaletteAction::Models => open_models(ctx, None),
        PaletteAction::Import => open_import(ctx, None, 0),
        PaletteAction::Providers => ctx.modal.set(Modal::Providers),
        PaletteAction::Settings => ctx.modal.set(Modal::Settings),
        PaletteAction::Agent => ctx.modal.set(Modal::Agent),
        PaletteAction::Workforce => ctx.modal.set(Modal::Workforce),
        PaletteAction::Skills => ctx.modal.set(Modal::Skills),
        PaletteAction::Integrations => ctx.modal.set(Modal::Integrations),
        PaletteAction::Theme(theme) => {
            ctx.modal.set(Modal::None);
            set_theme(ctx, theme);
            focus_composer_later(ctx);
        }
        PaletteAction::Stop => {
            ctx.modal.set(Modal::None);
            cancel_stream(ctx);
        }
        PaletteAction::Retry => {
            ctx.modal.set(Modal::None);
            retry_generation(ctx);
        }
        PaletteAction::LocalFallback => {
            ctx.modal.set(Modal::None);
            switch_to_local(ctx);
        }
        PaletteAction::Target(target) => set_target(ctx, target),
        PaletteAction::ImportedCloud { id, name } => {
            ctx.modal.set(Modal::None);
            pick_imported_cloud(ctx, id, name);
        }
        PaletteAction::ImportedLocal { id, name } => {
            ctx.modal.set(Modal::None);
            pick_imported_local(ctx, id, name);
        }
    }
}

#[component]
fn PaletteModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let query = RwSignal::new(String::new());
    let selected = RwSignal::new(0usize);

    Effect::new(move |_| {
        spawn_local(async {
            bridge::sleep(30).await;
            bridge::focus_by_id("palette-input");
        });
    });
    Effect::new(move |_| {
        let index = selected.get();
        bridge::scroll_into_view(&format!("palette-row-{index}"));
    });

    view! {
        <div class="modal palette" role="dialog" aria-modal="true" aria-label="Command palette" on:click=|ev| ev.stop_propagation()>
            <div class="palette-input-wrap">
                <Icon name="search" size=17/>
                <input
                    id="palette-input"
                    class="palette-input"
                    type="text"
                    spellcheck="false"
                    autocomplete="off"
                    placeholder="Type a command or model name…"
                    aria-label="Command palette search"
                    prop:value=move || query.get()
                    on:input=move |ev| {
                        query.set(event_target_value(&ev));
                        selected.set(0);
                    }
                    on:keydown=move |ev| {
                        match ev.key().as_str() {
                            "ArrowDown" => {
                                ev.prevent_default();
                                let len = palette_items(ctx, &query.get_untracked()).len();
                                if len > 0 {
                                    selected.update(|s| *s = (*s + 1) % len);
                                }
                            }
                            "ArrowUp" => {
                                ev.prevent_default();
                                let len = palette_items(ctx, &query.get_untracked()).len();
                                if len > 0 {
                                    selected.update(|s| *s = if *s == 0 { len - 1 } else { *s - 1 });
                                }
                            }
                            "Enter" => {
                                ev.prevent_default();
                                let items = palette_items(ctx, &query.get_untracked());
                                if !items.is_empty() {
                                    let index = selected.get_untracked().min(items.len() - 1);
                                    let action = items[index].action.clone();
                                    run_palette_action(ctx, action);
                                }
                            }
                            _ => {}
                        }
                    }
                />
                <kbd class="kbd-hint">"Esc"</kbd>
            </div>
            <div class="palette-list" role="listbox" aria-label="Commands">
                {move || {
                    let q = query.get();
                    let items = palette_items(ctx, &q);
                    if items.is_empty() {
                        return view! {
                            <div class="palette-empty">"No command or model matches that. Try “model”, “theme”, “local” or “import”."</div>
                        }.into_any();
                    }
                    let sel = selected.get().min(items.len() - 1);
                    let mut out: Vec<AnyView> = Vec::new();
                    let mut last_group = "";
                    for (index, item) in items.iter().enumerate() {
                        if item.group != last_group {
                            last_group = item.group;
                            out.push(view! { <div class="palette-group">{item.group}</div> }.into_any());
                        }
                        let action = item.action.clone();
                        let selected_now = index == sel;
                        let row_id = format!("palette-row-{index}");
                        out.push(view! {
                            <button
                                id=row_id
                                class="palette-row"
                                role="option"
                                aria-selected=if selected_now { "true" } else { "false" }
                                on:mouseenter=move |_| selected.set(index)
                                on:click=move |_| run_palette_action(ctx, action.clone())
                            >
                                <Icon name=item.icon size=15/>
                                <span class="p-label">{item.label.clone()}</span>
                                <span class="p-hint">{item.hint.clone()}</span>
                            </button>
                        }.into_any());
                    }
                    out.collect_view().into_any()
                }}
            </div>
            <div class="palette-foot">
                <span>"↑ ↓ move"</span>
                <span>"Enter run"</span>
                <span>"Esc close"</span>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Model picker

/// Hosted cloud routes and local models shown at the top of the main models modal.
#[component]
fn PickGroups(query: RwSignal<String>) -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        {move || ctx.streaming.get().then(|| view! {
            <p class="modal-note">"A reply is streaming. Stop it before switching models."</p>
        })}
        <div class="pick-list">
            {move || {
                        let q = query.get().trim().to_ascii_lowercase();
                        let target = ctx.settings.get().target;
                        let streaming = ctx.streaming.get();
                        let locals = ctx.local_models.get();
                        let routes = ctx.imported_routes.get();
                        let catalog = ctx.catalog.get();
                        let loading = ctx.catalog_loading.get();
                        let catalog_error = ctx.catalog_error.get();
                        let mut out: Vec<AnyView> = Vec::new();

                        let matches = |haystack: &str| q.is_empty() || haystack.to_ascii_lowercase().contains(&q);

                        if matches("auto route nitrogen cloud hugging face pool") {
                            let active = target == Target::Auto;
                            out.push(view! {
                                <div class="pick-group">
                                    <div class="group-head"><span class="status-dot live"></span><span>"Route"</span></div>
                                    <button class="pick-row" disabled=streaming on:click=move |_| set_target(ctx, Target::Auto)>
                                        <span class="pick-main pick-name">"Auto route"</span>
                                        <span class="pick-sub">{provider_order_label(ctx)}</span>
                                        {active.then(|| view! { <span class="pick-check"><Icon name="check" size=14/></span> })}
                                    </button>
                                </div>
                            }.into_any());
                        }

                        let imported_rows: Vec<AnyView> = locals
                            .iter()
                            .filter(|m| !m.builtin)
                            .filter(|m| matches(&format!("{} {} imported cloud local", m.name, m.id)))
                            .map(|entry| {
                                let (local_active, cloud_active) = imported_mode_state(&target, &routes, &entry.id);
                                let row_active = local_active || cloud_active;
                                let checking = ctx.imported_checking.get();
                                let this_checking = checking.as_deref() == Some(entry.id.as_str());
                                let id = entry.id.clone();
                                let name = entry.name.clone();
                                let runnable = entry.runnable;
                                let mut sub = format!("imported / {} / {}", entry.format.to_uppercase(), format_bytes(entry.size_bytes));
                                if matches!(routes.get(&entry.id), Some(None)) {
                                    sub.push_str(" / no cloud route now");
                                }
                                if !runnable {
                                    sub.push_str(" / local not runnable");
                                }
                                let cloud_id = id.clone();
                                let cloud_name = name.clone();
                                let local_id = id.clone();
                                let local_name = name.clone();
                                let cloud_title = if this_checking { format!("Checking the cloud route for {name}…") } else { format!("Use {name} in cloud") };
                                let local_title = if runnable { format!("Use {name} locally") } else { "Cannot run locally on this machine".to_string() };
                                view! {
                                    <div class=if row_active { "pick-row pick-row-imported active" } else { "pick-row pick-row-imported" }>
                                        <span class="pick-main pick-name">{name.clone()}</span>
                                        <span class="pick-sub">{sub}</span>
                                        <span class="pick-modes">
                                            <button
                                                class=if cloud_active { "pick-mode-btn active" } else { "pick-mode-btn" }
                                                aria-pressed=if cloud_active { "true" } else { "false" }
                                                title=cloud_title
                                                disabled=streaming || this_checking
                                                on:click=move |_| pick_imported_cloud(ctx, cloud_id.clone(), cloud_name.clone())
                                            >
                                                <Icon name="cloud" size=12/><span>"Cloud"</span>
                                            </button>
                                            <button
                                                class=if local_active { "pick-mode-btn active" } else { "pick-mode-btn" }
                                                aria-pressed=if local_active { "true" } else { "false" }
                                                title=local_title
                                                disabled=streaming || !runnable
                                                on:click=move |_| pick_imported_local(ctx, local_id.clone(), local_name.clone())
                                            >
                                                <Icon name="chip" size=12/><span>"Local"</span>
                                            </button>
                                        </span>
                                    </div>
                                }.into_any()
                            })
                            .collect();
                        if !imported_rows.is_empty() {
                            out.push(view! {
                                <div class="pick-group">
                                    <div class="group-head"><Icon name="chip" size=12/><span>"Your models"</span><span class="group-count">"cloud or local"</span></div>
                                    <p class="group-note">"Your files stay on this computer. Cloud routes through Nitrogen Cloud to a pool host that shares the model, a hosted model with the same name, or the Hugging Face repo id. Local runs the file here with candle."</p>
                                    {imported_rows}
                                </div>
                            }.into_any());
                        }

                        let local_rows: Vec<AnyView> = locals
                            .iter()
                            .filter(|m| m.builtin)
                            .filter(|m| matches(&format!("{} {} builtin local", m.name, m.id)))
                            .map(|entry| {
                                let is_active = matches!(&target, Target::Local { model } if model == &entry.id);
                                let id = entry.id.clone();
                                let sub = format!("built-in · downloads 101 MB on first run / {} / {}", entry.format.to_uppercase(), format_bytes(entry.size_bytes));
                                let disabled = streaming || !entry.runnable;
                                view! {
                                    <button class=if is_active { "pick-row active" } else { "pick-row" } disabled=disabled on:click=move |_| set_target(ctx, Target::Local { model: id.clone() })>
                                        <span class="pick-main pick-name">{entry.name.clone()}</span>
                                        <span class="pick-sub">{if entry.runnable { sub } else { format!("{sub} / not runnable") }}</span>
                                        {is_active.then(|| view! { <span class="pick-check"><Icon name="check" size=14/></span> })}
                                    </button>
                                }.into_any()
                            })
                            .collect();
                        if !local_rows.is_empty() {
                            out.push(view! {
                                <div class="pick-group">
                                    <div class="group-head"><Icon name="chip" size=12/><span>"Local · in-process with candle"</span></div>
                                    {local_rows}
                                </div>
                            }.into_any());
                        }

                        if let Some(cat) = &catalog {
                            for provider in &cat.providers {
                                let provider_models: Vec<&nitrogen_types::ModelInfo> = cat
                                    .models
                                    .iter()
                                    .filter(|m| m.provider == provider.id)
                                    .filter(|m| matches(&format!("{} {} {}", m.id, m.provider_name, provider.name)))
                                    .collect();
                                if provider_models.is_empty() && !q.is_empty() {
                                    continue;
                                }
                                let ok = provider.ok;
                                let rows: Vec<AnyView> = provider_models
                                    .iter()
                                    .map(|model| {
                                        let is_active = matches!(&target, Target::Cloud { provider: p, model: m } if p == &model.provider && m == &model.id);
                                        let provider_id = model.provider.clone();
                                        let model_id = model.id.clone();
                                        let sub_parts: Vec<String> = {
                                            let mut parts = Vec::new();
                                            if let Some(hosted) = model
                                                .note
                                                .as_deref()
                                                .and_then(|note| note.strip_prefix("Via Nitrogen Cloud · "))
                                                .and_then(|rest| rest.split(':').next())
                                                .map(str::trim)
                                                .filter(|name| !name.is_empty())
                                            {
                                                parts.push(format!("via {hosted}"));
                                            }
                                            if let Some(ctx_len) = model.context_length {
                                                parts.push(format!("{ctx_len} ctx"));
                                            }
                                            if let Some(workers) = model.online_workers {
                                                parts.push(format!("{workers} workers"));
                                            }
                                            if let Some(queued) = model.queued {
                                                parts.push(format!("queue {queued}"));
                                            }
                                            parts
                                        };
                                        let sub = if sub_parts.is_empty() { "Nitrogen Cloud".to_string() } else { sub_parts.join(" / ") };
                                        view! {
                                            <button class=if is_active { "pick-row active" } else { "pick-row" } disabled=streaming on:click=move |_| set_target(ctx, Target::Cloud { provider: provider_id.clone(), model: model_id.clone() })>
                                                <span class="pick-main">{model.id.clone()}</span>
                                                <span class="pick-sub">{sub}</span>
                                                {is_active.then(|| view! { <span class="pick-check"><Icon name="check" size=14/></span> })}
                                            </button>
                                        }.into_any()
                                    })
                                    .collect();
                                let error_line = if ok {
                                    None
                                } else {
                                    Some(provider.error.clone().unwrap_or_else(|| "No response from the model catalog.".to_string()))
                                };
                                let note = provider.note.clone();
                                out.push(view! {
                                    <div class="pick-group">
                                        <div class="group-head">
                                            <span class=if ok { "status-dot live" } else { "status-dot off" }></span>
                                            <span>{provider.name.clone()}</span>
                                            <span class="group-count">{if ok { format!("{} models", provider.model_count) } else { "unreachable".to_string() }}</span>
                                        </div>
                                        {(!note.is_empty()).then(|| view! { <p class="group-note">{note}</p> })}
                                        {error_line.map(|err| view! { <p class="group-error">{err}</p> })}
                                        {rows}
                                    </div>
                                }.into_any());
                            }
                        } else if loading {
                            out.push(view! {
                                <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>"Checking live cloud catalogs…"</span></div>
                            }.into_any());
                        } else if let Some(err) = catalog_error.clone() {
                            out.push(view! {
                                <div class="pick-empty">
                                    <p class="form-error">{format!("Cloud catalogs could not be loaded: {err}")}</p>
                                    <button class="btn" on:click=move |_| refresh_catalog(ctx)>"Re-check cloud catalogs"</button>
                                </div>
                            }.into_any());
                        } else {
                            out.push(view! {
                                <div class="pick-empty">
                                    <p class="modal-note">"Cloud catalogs have not been loaded yet."</p>
                                    <button class="btn" on:click=move |_| refresh_catalog(ctx)>"Check cloud catalogs"</button>
                                </div>
                            }.into_any());
                        }

                        if out.is_empty() {
                            return view! {
                                <div class="pick-empty">"No hosted or local model matches that search. Hugging Face results are below."</div>
                            }.into_any();
                        }
                        out.collect_view().into_any()
            }}
        </div>
    }
}

// ---------------------------------------------------------------- Hugging Face catalog

#[derive(Clone, Copy)]
struct HfSearchState {
    results: RwSignal<Option<Vec<HfModelSummary>>>,
    next_cursor: RwSignal<Option<String>>,
    busy: RwSignal<bool>,
    loading_more: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    more_error: RwSignal<Option<String>>,
    searched: RwSignal<String>,
    searched_gguf: RwSignal<bool>,
    seq: RwSignal<u64>,
}

impl HfSearchState {
    fn run(self, query: String, gguf_only: bool) {
        let seq = self.seq.get_untracked().wrapping_add(1);
        self.seq.set(seq);
        self.searched.set(query.trim().to_string());
        self.searched_gguf.set(gguf_only);
        self.busy.set(true);
        self.loading_more.set(false);
        self.error.set(None);
        self.more_error.set(None);
        spawn_local(async move {
            let result = call::<HfSearchPage>(
                "hf_search",
                json!({ "query": query, "gguf_only": gguf_only, "limit": 100, "cursor": serde_json::Value::Null }),
            )
            .await;
            // A newer search may have started while this one was in flight.
            if self.seq.get_untracked() != seq {
                return;
            }
            match result {
                Ok(page) => {
                    self.results.set(Some(page.items));
                    self.next_cursor.set(page.next_cursor);
                    self.error.set(None);
                }
                Err(err) => {
                    self.results.set(Some(Vec::new()));
                    self.next_cursor.set(None);
                    self.error.set(Some(err));
                }
            }
            self.busy.set(false);
        });
    }

    fn load_more(self) {
        if self.busy.get_untracked() || self.loading_more.get_untracked() {
            return;
        }
        let Some(cursor) = self.next_cursor.get_untracked() else {
            return;
        };
        let seq = self.seq.get_untracked();
        let query = self.searched.get_untracked();
        let gguf_only = self.searched_gguf.get_untracked();
        self.loading_more.set(true);
        self.more_error.set(None);
        spawn_local(async move {
            let result = call::<HfSearchPage>(
                "hf_search",
                json!({ "query": query, "gguf_only": gguf_only, "limit": 100, "cursor": cursor }),
            )
            .await;
            if self.seq.get_untracked() != seq {
                self.loading_more.set(false);
                return;
            }
            match result {
                Ok(page) => {
                    let HfSearchPage { items: new_items, next_cursor: new_cursor } = page;
                    let mut items = self.results.get_untracked().unwrap_or_default();
                    let known: std::collections::HashSet<String> = items.iter().map(|item| item.id.clone()).collect();
                    items.extend(new_items.into_iter().filter(|item| !known.contains(&item.id)));
                    self.results.set(Some(items));
                    self.next_cursor.set(new_cursor);
                }
                Err(err) => self.more_error.set(Some(err)),
            }
            self.loading_more.set(false);
        });
    }
}

/// The main models modal: the live public Hugging Face catalog, hosted cloud and local
/// models in one searchable list, with repo details in the same panel.
#[component]
fn ModelsModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let query = ctx.models_query;
    let gguf_only = RwSignal::new(false);
    let results: RwSignal<Option<Vec<HfModelSummary>>> = RwSignal::new(None);
    let next_cursor: RwSignal<Option<String>> = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let loading_more = RwSignal::new(false);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    let more_error: RwSignal<Option<String>> = RwSignal::new(None);
    let searched = RwSignal::new(String::new());
    let searched_gguf = RwSignal::new(false);
    let seq = RwSignal::new(0u64);

    let search = HfSearchState {
        results,
        next_cursor,
        busy,
        loading_more,
        error,
        more_error,
        searched,
        searched_gguf,
        seq,
    };
    let run_search = move |query: String, gguf: bool| search.run(query, gguf);
    let load_more = move || search.load_more();

    let detail: RwSignal<Option<HfResolution>> = RwSignal::new(None);
    let detail_repo: RwSignal<Option<String>> = RwSignal::new(None);
    let inspect_busy = RwSignal::new(false);
    let inspect_error: RwSignal<Option<String>> = RwSignal::new(None);
    let register_busy = RwSignal::new(false);
    let register_error: RwSignal<Option<String>> = RwSignal::new(None);
    let detail_view = RwSignal::new(false);

    Effect::new(move |_| {
        spawn_local(async {
            bridge::sleep(30).await;
            bridge::focus_by_id("models-search");
        });
    });
    // The main search box filters hosted models at once and searches the public Hugging Face
    // catalog after a short pause. Enter or the Search button runs the search immediately.
    Effect::new(move |_| {
        let text = query.get();
        let immediate = text.trim().is_empty();
        spawn_local(async move {
            if !immediate {
                bridge::sleep(300).await;
            }
            if query.get_untracked() == text {
                search.run(text, gguf_only.get_untracked());
            }
        });
    });

    let start_inspect = move |repo: String| {
        detail_view.set(true);
        detail_repo.set(Some(repo.clone()));
        detail.set(None);
        inspect_error.set(None);
        register_error.set(None);
        inspect_busy.set(true);
        spawn_local(async move {
            match call::<HfResolution>("hf_inspect", json!({ "repo_id": repo })).await {
                Ok(resolution) => detail.set(Some(resolution)),
                Err(err) => inspect_error.set(Some(err)),
            }
            inspect_busy.set(false);
        });
    };

    view! {
        <div class="modal wide models-modal" role="dialog" aria-modal="true" aria-label="Choose a model" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">{move || if detail_view.get() { "Model details" } else { "Choose a model" }}</h1>
                <button class="icon-btn" aria-label="Close model picker" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                {move || {
                    if !detail_view.get() {
                        return view! {
                            <div class="hf-browse">
                                <div class="hf-search">
                                    <div class="search-row">
                                        <Icon name="search" size=14/>
                                        <input
                                            id="models-search"
                                            class="text-input"
                                            type="search"
                                            placeholder="Search cloud, local and Hugging Face models…"
                                            aria-label="Search models"
                                            prop:value=move || query.get()
                                            on:input=move |ev| query.set(event_target_value(&ev))
                                            on:keydown=move |ev| {
                                                if ev.key() == "Enter" {
                                                    ev.prevent_default();
                                                    run_search(query.get_untracked(), gguf_only.get_untracked());
                                                }
                                            }
                                        />
                                        <button
                                            class="icon-btn hf-refresh"
                                            type="button"
                                            aria-label="Refresh Hugging Face results"
                                            title="Refresh live Hugging Face results"
                                            disabled=move || busy.get() || loading_more.get()
                                            on:click=move |_| run_search(query.get_untracked(), gguf_only.get_untracked())
                                        >
                                            <Icon name="refresh" size=14/>
                                        </button>
                                    </div>
                                    <p class="hf-hint">"The public Hugging Face catalog is searched as you type; search needs no token. Cloud and local models are in the same list; typing filters both. Non-chat models are marked and cannot be selected for chat. Hugging Face Inference Providers needs a Hugging Face token from HF_TOKEN or your Hugging Face login. The free Spaces route, imported providers, and local models use their own route or key."</p>
                                </div>
                                <div class="hf-order-pick" style:order=move || if query.get().trim().is_empty() { "2" } else { "1" }>
                                    <PickGroups query=query/>
                                </div>
                                <div class="hf-list" style:order=move || if query.get().trim().is_empty() { "1" } else { "2" }>
                                    <div class="group-head hf-head">
                                        <span>"Hugging Face · all public models"</span>
                                        <span class="group-count">{move || results.get().map(|items| format!("{} shown", items.len())).unwrap_or_default()}</span>
                                    </div>
                                    <div class="hf-controls-inline">
                                        <label class="check">
                                            <input
                                                type="checkbox"
                                                prop:checked=move || gguf_only.get()
                                                on:change=move |ev| {
                                                    gguf_only.set(event_target_checked(&ev));
                                                    run_search(query.get_untracked(), gguf_only.get_untracked());
                                                }
                                            />
                                            <span>"GGUF only"</span>
                                        </label>
                                        <button
                                            class="btn"
                                            disabled=move || busy.get() || loading_more.get()
                                            on:click=move |_| run_search(query.get_untracked(), gguf_only.get_untracked())
                                        >"Search Hugging Face"</button>
                                    </div>
                                    {move || {
                                        if busy.get() {
                                            return view! {
                                                <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>"Searching the live Hugging Face catalog…"</span></div>
                                            }.into_any();
                                        }
                                        if let Some(err) = error.get() {
                                            return view! {
                                                <div class="pick-empty">
                                                    <p class="form-error">{format!("Search failed: {err}")}</p>
                                                    <button class="btn" on:click=move |_| run_search(query.get_untracked(), gguf_only.get_untracked())>"Try again"</button>
                                                </div>
                                            }.into_any();
                                        }
                                        let Some(items) = results.get() else {
                                            return view! { <div class="pick-loading">"Search has not run yet."</div> }.into_any();
                                        };
                                        let head = if searched.get().is_empty() {
                                            format!("Popular live Hugging Face models{}", if searched_gguf.get() { " (GGUF)" } else { "" })
                                        } else {
                                            format!("Results for “{}”{}", searched.get(), if searched_gguf.get() { " (GGUF only)" } else { "" })
                                        };
                                        if items.is_empty() {
                                            return view! {
                                                <div class="pick-empty">
                                                    <p class="modal-note">"No public models matched. Try a shorter name, the owner/name, or uncheck GGUF only."</p>
                                                </div>
                                            }.into_any();
                                        }
                                        let shown = items.len();
                                        let has_more = next_cursor.get().is_some();
                                        let rows = items.into_iter().map(|item| {
                                            let repo = item.id.clone();
                                            let is_gguf = item.id.to_ascii_lowercase().contains("gguf") || item.tags.iter().any(|t| t.eq_ignore_ascii_case("gguf"));
                                            let is_not_chat = item.pipeline_tag.as_deref().map(is_non_chat_pipeline).unwrap_or(false);
                                            let meta = format!(
                                                "{} downloads / {} likes{}",
                                                format_count(item.downloads),
                                                format_count(item.likes),
                                                item.pipeline_tag.as_ref().map(|p| format!(" / {p}")).unwrap_or_default()
                                            );
                                            view! {
                                                <button class="hf-item" on:click=move |_| start_inspect(repo.clone())>
                                                    <div class="hf-item-top">
                                                        <span class="hf-id">{item.id.clone()}</span>
                                                        {is_gguf.then(|| view! { <span class="tag">"GGUF"</span> })}
                                                        {is_not_chat.then(|| view! { <span class="tag tag-gated">"not chat"</span> })}
                                                        {item.gated.then(|| view! { <span class="tag tag-gated">"gated"</span> })}
                                                    </div>
                                                    <div class="hf-meta">{meta}</div>
                                                </button>
                                            }
                                        }).collect_view();
                                        view! {
                                            <div class="hf-list-head">{format!("{head} · {shown} shown{}", if has_more { " · more available" } else { "" })}</div>
                                            {rows}
                                            {has_more.then(|| view! {
                                                <div class="hf-more">
                                                    {move || more_error.get().map(|err| view! {
                                                        <p class="form-error">{format!("Could not load more: {err}")}</p>
                                                    })}
                                                    <button class="btn" disabled=move || loading_more.get() || busy.get() on:click=move |_| load_more()>
                                                        {move || if loading_more.get() { "Loading more…" } else { "Load more" }}
                                                    </button>
                                                </div>
                                            })}
                                        }.into_any()
                                    }}
                                </div>
                            </div>
                        }.into_any();
                    }

                    // Detail view
                    let repo = detail_repo.get().unwrap_or_default();
                    if inspect_busy.get() {
                        return view! {
                            <div class="hf-detail">
                                <button class="btn btn-quiet btn-small" on:click=move |_| { detail_view.set(false); detail.set(None); inspect_error.set(None); register_error.set(None); }>
                                    <Icon name="arrow-left" size=13/><span>"Back to results"</span>
                                </button>
                                <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>{format!("Inspecting {repo}…")}</span></div>
                            </div>
                        }.into_any();
                    }
                    if let Some(err) = inspect_error.get() {
                        let retry_repo = repo.clone();
                        return view! {
                            <div class="hf-detail">
                                <button class="btn btn-quiet btn-small" on:click=move |_| { detail_view.set(false); detail.set(None); inspect_error.set(None); }>
                                    <Icon name="arrow-left" size=13/><span>"Back to results"</span>
                                </button>
                                <p class="form-error">{format!("Could not inspect {repo}: {err}")}</p>
                                <div class="modal-actions">
                                    <button class="btn" on:click=move |_| start_inspect(retry_repo.clone())>"Try again"</button>
                                </div>
                            </div>
                        }.into_any();
                    }
                    let Some(res) = detail.get() else {
                        return view! { <div class="pick-loading">"No repository selected."</div> }.into_any();
                    };
                    // Cloud and Auto stay cloud: Local actions are offered only in Local mode.
                    let local_mode = ctx.settings.get().target.is_local();
                    let web = ctx.platform.get_untracked() == "web";
                    let chat_capable = res.chat_capable;
                    let pipeline_tag = res.pipeline_tag.clone().unwrap_or_default();
                    let non_chat_note: Option<String> = if chat_capable {
                        None
                    } else {
                        let kind = if res.embedding_model { "an embedding model" } else { "not a chat model" };
                        let detail = if pipeline_tag.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" (pipeline: {pipeline_tag})")
                        };
                        Some(format!(
                            "This repository is {kind}{detail}. It cannot write chat replies. Nitrogen Cloud and Local mode only hold chat conversations, so it cannot be used here. Choose a text-generation model instead."
                        ))
                    };
                    let local_actions: AnyView = if !chat_capable {
                        ().into_any()
                    } else if local_mode {
                        let repo_for_local = repo.clone();
                        let repo_for_import = repo.clone();
                        let can_run_local = res.can_run_local;
                        let gated = res.gated;
                        view! {
                            {can_run_local.then(|| {
                                let repo_for_local = repo_for_local.clone();
                                view! {
                                <div class="detail-actions">
                                    <button
                                        class="btn btn-primary"
                                        disabled=move || register_busy.get() || ctx.streaming.get()
                                        on:click=move |_| {
                                            if ctx.streaming.get_untracked() {
                                                show_notice(ctx, "Stop the reply before switching models.");
                                                return;
                                            }
                                            register_busy.set(true);
                                            register_error.set(None);
                                            let repo_id = repo_for_local.clone();
                                            spawn_local(async move {
                                                match call::<ImportResult>("hf_run_local", json!({ "repo_id": repo_id })).await {
                                                    Ok(result) => {
                                                        register_busy.set(false);
                                                        apply_import_result(ctx, result, true);
                                                    }
                                                    Err(err) => {
                                                        register_busy.set(false);
                                                        register_error.set(Some(err));
                                                    }
                                                }
                                            });
                                        }
                                    >
                                        <Icon name="chip" size=14/>
                                        <span>{move || if register_busy.get() { "Registering…" } else { "Run locally in-process" }}</span>
                                    </button>
                                </div>
                                }
                            })}
                            {(!can_run_local && !gated && !web).then(|| {
                                let repo_for_import = repo_for_import.clone();
                                view! {
                                    <div class="detail-actions">
                                        <button class="btn" disabled=move || ctx.streaming.get() on:click=move |_| open_import_with_repo(ctx, &repo_for_import)>
                                            <Icon name="import" size=14/><span>"Import with a tokenizer…"</span>
                                        </button>
                                    </div>
                                }
                            })}
                            {move || register_busy.get().then(|| view! {
                                <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>"Validating repository headers and tokenizer…"</span></div>
                            })}
                            {move || register_error.get().map(|err| view! {
                                <p class="form-error">{format!("Could not register this model: {err}")}</p>
                            })}
                            <p class="inst-note">"Local runs download weights on the first message and cache them in your app data folder. No weights are downloaded by inspecting a repo."</p>
                        }.into_any()
                    } else {
                        view! {
                            <p class="detail-note">"Local runs happen in Local mode only. Cloud mode never uploads local files. To run a supported repository on this machine, choose a local model and switch to Local mode."</p>
                            {(!web).then(|| view! {
                                <div class="detail-actions">
                                    <button class="btn" on:click=move |_| { detail_view.set(false); detail.set(None); inspect_error.set(None); register_error.set(None); }>
                                        <Icon name="arrow-left" size=14/><span>"Back to models"</span>
                                    </button>
                                </div>
                            })}
                        }.into_any()
                    };
                    view! {
                        <div class="hf-detail">
                            <button class="btn btn-quiet btn-small" on:click=move |_| { detail_view.set(false); detail.set(None); inspect_error.set(None); register_error.set(None); }>
                                <Icon name="arrow-left" size=13/><span>"Back to results"</span>
                            </button>
                            <div class="detail-head">
                                <div class="detail-repo">{res.repo_id.clone()}</div>
                                <div class="hf-meta">
                                    {format!(
                                        "{} downloads / {} likes / {} GGUF files / {} safetensors files",
                                        format_count(res.downloads),
                                        format_count(res.likes),
                                        res.gguf_files.len(),
                                        res.safetensors_files.len()
                                    )}
                                </div>
                            </div>
                            {(!res.tags.is_empty()).then(|| {
                                let tags = res.tags.iter().take(8).map(|t| view! { <span class="tag">{t.clone()}</span> }).collect_view();
                                view! { <div class="tag-row">{tags}</div> }
                            })}
                            {res.gated.then(|| view! {
                                <p class="modal-note"><Icon name="warning" size=13/>" This repository is gated on Hugging Face. Local mode downloads are disabled and Nitrogen never asks for a token."</p>
                            })}
                            {non_chat_note.clone().map(|note| view! {
                                <p class="modal-note"><Icon name="warning" size=13/>" " {note}</p>
                            })}
                            <div class="detail-section">
                                <h2 class="detail-label">"Cloud mode"</h2>
                                {if !chat_capable {
                                    view! { <p class="detail-note">"Not available for chat. This repository cannot write chat replies, so no cloud chat route can use it."</p> }.into_any()
                                } else { match res.cloud_match.clone() {
                                    Some(m) => {
                                        let target = Target::Cloud { provider: m.provider.clone(), model: m.model.clone() };
                                        let provider = m.provider_name.clone();
                                        let model = m.model.clone();
                                        let note = if m.provider == "nitrogen-cloud" {
                                            format!("Cloud mode sends this repository name to Nitrogen Cloud as {model}. The gateway asks Hugging Face Inference Providers to run it. Hugging Face needs a token: set HF_TOKEN on this computer or log in with `hf auth login`. If Hugging Face does not serve this repository, Nitrogen shows the gateway's error.")
                                        } else {
                                            format!("Cloud mode uses {provider} as {model}; nothing from this machine is uploaded.")
                                        };
                                        view! {
                                            <p class="detail-note">{note}</p>
                                            <div class="detail-actions">
                                                <button class=if local_mode { "btn" } else { "btn btn-primary" } disabled=move || ctx.streaming.get() on:click=move |_| set_target(ctx, target.clone())>
                                                    <Icon name="cloud" size=14/><span>{format!("Use on {provider}")}</span>
                                                </button>
                                            </div>
                                        }.into_any()
                                    }
                                    None => {
                                        let note = if ctx.platform.get_untracked() == "web" {
                                            "No cloud gateway is available to check this repository. This hosted web build uses cloud routes only; local running is in the desktop app."
                                        } else if local_mode {
                                            "No cloud gateway is available to check this repository. You can run this model in Local mode below if its format is supported."
                                        } else {
                                            "No cloud gateway is available to check this repository. Choose a local model below to switch to Local mode and run it on this machine if its format is supported."
                                        };
                                        view! { <p class="detail-note">{note}</p> }.into_any()
                                    },
                                }}}
                            </div>
                            <div class="detail-section">
                                <h2 class="detail-label">"Local mode · in-process"</h2>
                                <p class="detail-note">{if res.local_note.trim().is_empty() { "The local runner checks the files and tokenizer before running.".to_string() } else { res.local_note.clone() }}</p>
                                {local_actions}
                            </div>
                        </div>
                    }.into_any()
                }}
            </div>
            <div class="modal-foot">
                <span class="modal-foot-note">"Hugging Face is a public model index. Nitrogen browses it without a token and stores none. Cloud mode sends chat-capable repo ids through Nitrogen Cloud to Hugging Face Inference Providers using HF_TOKEN or your Hugging Face login. Local mode runs supported weights in-process."</span>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Import

#[component]
fn ImportModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();

    let submit = move || {
        if ctx.import_busy.get_untracked() {
            return;
        }
        let name = ctx.import_name.get_untracked().trim().to_string();
        let source = ctx.import_source.get_untracked().trim().to_string();
        let tokenizer = ctx.import_tokenizer.get_untracked().trim().to_string();
        if name.is_empty() || source.is_empty() {
            ctx.import_error.set(Some("Enter a name and a source (local path or Hugging Face repo id).".to_string()));
            return;
        }
        ctx.import_busy.set(true);
        ctx.import_error.set(None);
        spawn_local(async move {
            let tokenizer_value = if tokenizer.is_empty() { serde_json::Value::Null } else { json!(tokenizer) };
            // The model joins the models list; its row has Cloud and Local buttons. No catalog lookup here.
            match call::<ImportResult>(
                "import_model",
                json!({ "name": name, "source": source, "tokenizer": tokenizer_value }),
            )
            .await
            {
                Ok(result) => {
                    ctx.import_busy.set(false);
                    apply_import_result(ctx, result, false);
                }
                Err(err) => {
                    ctx.import_busy.set(false);
                    ctx.import_error.set(Some(err));
                }
            }
        });
    };

    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Import a model" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Import a model"</h1>
                <button class="icon-btn" aria-label="Close import dialog" disabled=move || ctx.import_busy.get() on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">"Register a GGUF or safetensors model from this machine or a public Hugging Face repo. It joins the models list like any other model, with Cloud and Local buttons on its row. Cloud sends chat to Nitrogen Cloud: a pool host that shares the model runs the shared file (your own file when this app is the host), a hosted model with the same name runs the hosted copy, or a Hugging Face repo id goes to Hugging Face Inference Providers. Local runs the file here in-process with candle (plain chat, no agent tools). Local files are never uploaded."</p>
                {move || (ctx.import_dropped_count.get() > 1).then(|| view! {
                    <p class="modal-note">{format!("{} files were dropped. Only the first supported file is used.", ctx.import_dropped_count.get())}</p>
                })}
                <div class="form-field">
                    <label class="form-label" for="import-name">"Name"</label>
                    <input
                        id="import-name"
                        class="text-input"
                        type="text"
                        placeholder="e.g. SmolLM2 135M Instruct"
                        prop:value=move || ctx.import_name.get()
                        disabled=move || ctx.import_busy.get()
                        on:input=move |ev| ctx.import_name.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); submit(); }
                    />
                </div>
                <div class="form-field">
                    <label class="form-label" for="import-source">"Source"</label>
                    <input
                        id="import-source"
                        class="text-input"
                        type="text"
                        spellcheck="false"
                        placeholder="Local path (/path/model.gguf) or Hugging Face repo id (owner/name)"
                        prop:value=move || ctx.import_source.get()
                        disabled=move || ctx.import_busy.get()
                        on:input=move |ev| ctx.import_source.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); submit(); }
                    />
                    <p class="form-help">"For a Hugging Face repo, Nitrogen picks one single-file GGUF or the Llama safetensors files; weights download on the first local message."</p>
                </div>
                <div class="form-field">
                    <label class="form-label" for="import-tokenizer">"Tokenizer (optional)"</label>
                    <input
                        id="import-tokenizer"
                        class="text-input"
                        type="text"
                        spellcheck="false"
                        placeholder="tokenizer.json path or Hugging Face repo id (owner/name)"
                        prop:value=move || ctx.import_tokenizer.get()
                        disabled=move || ctx.import_busy.get()
                        on:input=move |ev| ctx.import_tokenizer.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); submit(); }
                    />
                    <p class="form-help">"Only needed when the model has no tokenizer.json beside it (local file) or in its HF repo. Example: HuggingFaceTB/SmolLM2-135M-Instruct"</p>
                </div>
                {move || ctx.import_error.get().map(|err| view! {
                    <p class="form-error" role="alert">{err}</p>
                })}
                {move || ctx.import_busy.get().then(|| view! {
                    <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>"Validating file headers, architecture and tokenizer…"</span></div>
                })}
                <div class="info-note">
                    "GGUF: single-file checkpoints with llama or qwen2 architecture (no split shards, no mmproj). Safetensors: Llama-architecture checkpoints with a config.json and tokenizer.json. Your local files never leave this machine. In the cloud, Nitrogen Cloud routes the Hugging Face repo id you imported, a pool host that shares this model (the host runs the file it shares), or a hosted model with the same name; Nitrogen Cloud never uploads a local file."
                </div>
                <div class="modal-actions">
                    <button class="btn btn-quiet" disabled=move || ctx.import_busy.get() on:click=move |_| close_modal(ctx)>"Cancel"</button>
                    <button class="btn btn-primary" disabled=move || ctx.import_busy.get() on:click=move |_| submit()>
                        <Icon name="check" size=14/>
                        <span>{move || if ctx.import_busy.get() { "Validating…" } else { "Validate and register" }}</span>
                    </button>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Agent

#[component]
fn AgentModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let workspace = RwSignal::new(ctx.settings.get_untracked().agent_workspace.unwrap_or_default());
    let update_workspace = move |ev| {
        let raw = event_target_value(&ev);
        workspace.set(raw.clone());
        let value = raw.trim().to_string();
        ctx.settings.update(|s| s.agent_workspace = if value.is_empty() { None } else { Some(value) });
        persist_settings(ctx);
    };
    let save_workspace = move |_| {
        let value = workspace.get_untracked().trim().to_string();
        workspace.set(value.clone());
        ctx.settings.update(|s| s.agent_workspace = if value.is_empty() { None } else { Some(value) });
        save_settings_now(ctx);
    };
    let toggle_writes = move |_| {
        if ctx.streaming.get_untracked() {
            return;
        }
        let next = !ctx.settings.get_untracked().agent_allow_writes;
        ctx.settings.update(|s| s.agent_allow_writes = next);
        save_settings_now(ctx);
    };
    let toggle_external = move |_| {
        if ctx.streaming.get_untracked() {
            return;
        }
        let next = !ctx.settings.get_untracked().agent_allow_external_actions;
        ctx.settings.update(|s| s.agent_allow_external_actions = next);
        save_settings_now(ctx);
    };
    let choose_individual = move |_| {
        if ctx.streaming.get_untracked() {
            return;
        }
        ctx.settings.update(|s| s.agent_mode = AgentMode::Individual);
        save_settings_now(ctx);
    };
    let choose_workforce = move |_| {
        if ctx.streaming.get_untracked() {
            return;
        }
        ctx.settings.update(|s| s.agent_mode = AgentMode::Workforce);
        save_settings_now(ctx);
    };
    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Agent settings" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Agent"</h1>
                <button class="icon-btn" aria-label="Close agent settings" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">"Agent mode is always on. A cloud model can use tools on this computer inside a workspace you choose, plus skills and Composio integrations. Individual mode uses one agent; Workforce mode lets the same selected model act as a lead and delegate to role subagents. It never downloads a model; local models run plain chat without tools."
                </p>
                <p class="form-help">"Cloud model, local tools. The model host receives your prompt and the tool results it needs; file tools only reach inside the workspace folder below."</p>

                <section class="settings-section">
                    <h2 class="detail-label">"Agent mode"</h2>
                    <div style="display:flex;gap:8px;flex-wrap:wrap">
                        <button
                            class=move || if ctx.settings.get().agent_mode == AgentMode::Individual { "btn btn-primary" } else { "btn" }
                            disabled=move || ctx.streaming.get()
                            on:click=choose_individual
                        >"Individual"</button>
                        <button
                            class=move || if ctx.settings.get().agent_mode == AgentMode::Workforce { "btn btn-primary" } else { "btn" }
                            disabled=move || ctx.streaming.get()
                            on:click=choose_workforce
                        >"Workforce"</button>
                    </div>
                    <p class="form-help">"Individual uses one agent. Workforce uses the same selected cloud model as a lead plus role subagents. Roles only add instructions; they never add tools or permissions. Subagents can ask the lead model questions and report back; the lead model writes the final answer."</p>
                    <div style="margin-top:10px">
                        <button class="btn" disabled=move || ctx.streaming.get() on:click=move |_| ctx.modal.set(Modal::Workforce)>
                            {move || format!("Manage workforce roles ({})…", ctx.settings.get().workforce_roles.len())}
                        </button>
                    </div>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Workspace folder"</h2>
                    <div class="field">
                        <label class="field-label" for="agent-workspace">"Folder path on this computer"</label>
                        <input
                            id="agent-workspace"
                            class="text-input"
                            type="text"
                            spellcheck="false"
                            autocomplete="off"
                            placeholder="/path/to/your/project"
                            prop:value=move || workspace.get()
                            on:input=update_workspace
                            on:change=save_workspace
                        />
                    </div>
                    <p class="form-help">"Leave empty to run the agent without file tools. Paths are relative to this folder; absolute paths, .. escapes and symlinks that leave the folder are refused. Nitrogen's own app data folder is always blocked. The folder must already exist."</p>
                    <div class="switch-row" style="margin-top:12px">
                        <span class="switch-label">"Allow file writes"</span>
                        <button
                            class="switch"
                            role="switch"
                            aria-label="Allow the agent to write files in the workspace"
                            aria-checked=move || if ctx.settings.get().agent_allow_writes { "true" } else { "false" }
                            disabled=move || ctx.streaming.get()
                            on:click=toggle_writes
                        >
                            <span class="knob"></span>
                        </button>
                    </div>
                    <p class="form-help">"Off by default. When off, the agent can list and read files but cannot create or overwrite them. When on, writes stay inside the workspace and overwrite existing files."
                    </p>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Integrations"</h2>
                    <div class="switch-row">
                        <span class="switch-label">"Allow external actions"</span>
                        <button
                            class="switch"
                            role="switch"
                            aria-label="Allow the agent to run Composio tools that change external data"
                            aria-checked=move || if ctx.settings.get().agent_allow_external_actions { "true" } else { "false" }
                            disabled=move || ctx.streaming.get()
                            on:click=toggle_external
                        >
                            <span class="knob"></span>
                        </button>
                    </div>
                    <p class="form-help">"Off by default. When off, only Composio tools that look read-only (get, list, search, fetch) can run. When on, the agent can send, create, update or delete data in connected accounts. This does not change local file writes."
                    </p>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"What the agent can use"</h2>
                    {move || {
                        let settings = ctx.settings.get();
                        let has_ws = settings.agent_workspace.as_deref().map(|w| !w.trim().is_empty()).unwrap_or(false);
                        let mut tools: Vec<&str> = Vec::new();
                        if has_ws {
                            tools.push("list_files");
                            tools.push("read_file");
                            if settings.agent_allow_writes {
                                tools.push("write_file");
                            }
                        }
                        if settings.composio_enabled && !settings.composio_toolkits.is_empty() {
                            tools.push("composio_search_tools");
                            tools.push("composio_execute_tool");
                        }
                        if settings.agent_mode == AgentMode::Workforce && !settings.workforce_roles.is_empty() {
                            tools.push("delegate_task");
                        }
                        let tool_line = if tools.is_empty() {
                            "No tools are available yet. Set a workspace folder for file tools, or enable Composio integrations.".to_string()
                        } else {
                            format!("Tools offered to the model: {}.", tools.join(", "))
                        };
                        let mode_line = match settings.agent_mode {
                            AgentMode::Individual => "Mode: Individual (one agent).".to_string(),
                            AgentMode::Workforce => format!("Mode: Workforce (lead + {} roles, all on the same selected model).", settings.workforce_roles.len()),
                        };
                        view! {
                            <p class="detail-note">{tool_line}</p>
                            <p class="form-help">{mode_line}</p>
                            <p class="form-help">{format!("Enabled skills: {}. Enabled Composio toolkits: {}. External actions: {}.", settings.enabled_skills.len(), settings.composio_toolkits.len(), if settings.agent_allow_external_actions { "on" } else { "off (read-only tools only)" })}</p>
                        }
                    }}
                    <p class="form-help" style="margin-top:8px">"The model tracks its own progress and decides when it has enough; repeated identical calls get a self-check reminder. There is no fixed round limit. You can stop it at any time. Tool results are sent back to the cloud model. Tool steps are saved with the reply; intermediate tool messages are not kept in chat history. In Workforce mode, subagent steps and token use are included."
                    </p>
                </section>

                <div class="modal-actions">
                    <button class="btn btn-primary" on:click=move |_| close_modal(ctx)>"Done"</button>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Workforce

#[component]
fn WorkforceModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let error = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let instructions = RwSignal::new(String::new());
    let deleting = RwSignal::new(None::<String>);

    let create_role = move |_| {
        if ctx.streaming.get_untracked() {
            error.set(Some("Stop the current reply before changing workforce roles.".to_string()));
            return;
        }
        let n = name.get_untracked().trim().to_string();
        let d = description.get_untracked().trim().to_string();
        let ins = instructions.get_untracked().trim().to_string();
        if n.is_empty() || ins.is_empty() {
            error.set(Some("A role needs a name and instructions.".to_string()));
            return;
        }
        let existing = ctx.settings.get_untracked().workforce_roles;
        let role = match build_custom_role(&existing, &n, &d, &ins) {
            Ok(role) => role,
            Err(message) => {
                error.set(Some(message));
                return;
            }
        };
        ctx.settings.update(|settings| settings.workforce_roles.push(role));
        save_settings_now(ctx);
        name.set(String::new());
        description.set(String::new());
        instructions.set(String::new());
        error.set(None);
        show_notice(ctx, "Workforce role saved. Turn on Workforce mode to let the lead agent delegate to it.");
    };
    let delete_role = move |id: String| {
        if ctx.streaming.get_untracked() {
            error.set(Some("Stop the current reply before changing workforce roles.".to_string()));
            deleting.set(None);
            return;
        }
        ctx.settings.update(|settings| settings.workforce_roles.retain(|role| role.builtin || role.id != id));
        save_settings_now(ctx);
        deleting.set(None);
        error.set(None);
        show_notice(ctx, "Workforce role removed.");
    };

    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Workforce roles" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Workforce roles"</h1>
                <button class="icon-btn" aria-label="Close workforce roles" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">"Workforce mode lets the same chosen cloud model act in different roles. The lead agent can delegate a focused task to a role with the delegate_task tool. Each role subagent starts fresh, uses the same model and the same workspace and integration permissions, can ask the lead model a question with ask_lead, and reports back to the lead model. Roles only change instructions; they do not add tools, permissions or models."
                </p>
                <p class="modal-note">
                    <Icon name="warning" size=13/>
                    <span>"Role names and focus are shown to the lead model; role instructions go into the subagent prompt. Only add roles you trust. Built-in roles can be used or ignored but not deleted; custom roles can be deleted."</span>
                </p>
                {move || error.get().map(|err| view! { <p class="form-error">{err}</p> })}
                <div class="pick-list">
                    {move || {
                        let roles = ctx.settings.get().workforce_roles;
                        roles
                            .into_iter()
                            .map(|role| {
                                let confirming = deleting.get().as_deref() == Some(role.id.as_str());
                                let builtin = role.builtin;
                                let id_delete = role.id.clone();
                                let id_confirm = role.id.clone();
                                view! {
                                    <div class="pick-row skill-row">
                                        <div class="skill-text">
                                            <div class="pick-main pick-name">{role.name.clone()}</div>
                                            <div class="skill-desc">{role.description.clone()}</div>
                                            <div class="skill-meta">{format!("{} · {}", role.id, if builtin { "built-in" } else { "custom" })}</div>
                                            <details>
                                                <summary class="form-help">"Role instructions"</summary>
                                                <div class="skill-desc" style="white-space:pre-wrap">{role.instructions.clone()}</div>
                                            </details>
                                        </div>
                                        <div class="skill-actions">
                                            {(!builtin).then(|| {
                                                if confirming {
                                                    view! {
                                                        <span class="confirm-btns">
                                                            <button class="link-danger" on:click=move |_| delete_role(id_delete.clone())>"Delete"</button>
                                                            <button class="link-quiet" on:click=move |_| deleting.set(None)>"Keep"</button>
                                                        </span>
                                                    }.into_any()
                                                } else {
                                                    view! {
                                                        <button class="row-action" aria-label=format!("Delete role {}", role.name) title="Delete role" on:click=move |_| deleting.set(Some(id_confirm.clone()))>
                                                            <Icon name="trash" size=14/>
                                                        </button>
                                                    }.into_any()
                                                }
                                            })}
                                        </div>
                                    </div>
                                }.into_any()
                            })
                            .collect_view()
                    }}
                </div>
                <p class="form-help" style="margin-top:10px">"All roles use the currently selected cloud model. Switching the model switches every role with it."
                </p>

                <section class="settings-section" style="margin-top:16px">
                    <h2 class="detail-label">"New role"</h2>
                    <div class="field">
                        <label class="field-label" for="role-name">"Name"</label>
                        <input id="role-name" class="text-input" type="text" placeholder="Security auditor" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                    </div>
                    <div class="field">
                        <label class="field-label" for="role-description">"Focus (shown to the lead agent)"</label>
                        <input id="role-description" class="text-input" type="text" placeholder="Checks access rules and reports security risks." prop:value=move || description.get() on:input=move |ev| description.set(event_target_value(&ev))/>
                    </div>
                    <div class="field">
                        <label class="field-label" for="role-instructions">"Instructions (given to the subagent)"</label>
                        <textarea id="role-instructions" class="textarea-input" rows="6" placeholder="What this role should do, what to check, and what to report to the lead model…" prop:value=move || instructions.get() on:input=move |ev| instructions.set(event_target_value(&ev))></textarea>
                    </div>
                    <p class="form-help">"Saved in your settings on this computer. Every role works in the same workspace and gets the same tool permissions as the lead agent."</p>
                    <div class="modal-actions">
                        <button class="btn btn-primary" disabled=move || ctx.streaming.get() on:click=create_role>"Save role"</button>
                    </div>
                </section>

                <div class="modal-actions">
                    <button class="btn" on:click=move |_| close_modal(ctx)>"Done"</button>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Skills

#[component]
fn SkillsModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let skills = RwSignal::new(Vec::<Skill>::new());
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let instructions = RwSignal::new(String::new());
    let saving = RwSignal::new(false);
    let deleting = RwSignal::new(None::<String>);

    let reload = move || {
        loading.set(true);
        error.set(None);
        spawn_local(async move {
            match call::<Vec<Skill>>("list_skills", json!({})).await {
                Ok(list) => skills.set(list),
                Err(err) => error.set(Some(err)),
            }
            loading.set(false);
        });
    };
    Effect::new(move |_| reload());

    let toggle_skill = move |id: String, on: bool| {
        ctx.settings.update(|s| {
            if on {
                if !s.enabled_skills.contains(&id) {
                    s.enabled_skills.push(id.clone());
                }
            } else {
                s.enabled_skills.retain(|skill| skill != &id);
            }
        });
        save_settings_now(ctx);
    };
    let create_skill = move |_| {
        if saving.get_untracked() {
            return;
        }
        let n = name.get_untracked().trim().to_string();
        let d = description.get_untracked().trim().to_string();
        let ins = instructions.get_untracked().trim().to_string();
        if n.is_empty() || ins.is_empty() {
            error.set(Some("A skill needs a name and instructions.".to_string()));
            return;
        }
        saving.set(true);
        error.set(None);
        spawn_local(async move {
            match call::<Vec<Skill>>("save_skill", json!({ "name": n, "description": d, "instructions": ins })).await {
                Ok(list) => {
                    skills.set(list);
                    name.set(String::new());
                    description.set(String::new());
                    instructions.set(String::new());
                    saving.set(false);
                    show_notice(ctx, "Skill saved. Turn it on to add it to agent prompts.");
                }
                Err(err) => {
                    error.set(Some(err));
                    saving.set(false);
                }
            }
        });
    };
    let delete_skill = move |id: String| {
        error.set(None);
        spawn_local(async move {
            match call::<Vec<Skill>>("delete_skill", json!({ "id": id })).await {
                Ok(list) => {
                    skills.set(list);
                    ctx.settings.update(|s| s.enabled_skills.retain(|skill| skill != &id));
                    save_settings_now(ctx);
                    deleting.set(None);
                    show_notice(ctx, "Skill deleted.");
                }
                Err(err) => {
                    deleting.set(None);
                    error.set(Some(err));
                }
            }
        });
    };

    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Skills" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Skills"</h1>
                <button class="icon-btn" aria-label="Close skills" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">"Skills are SKILL.md-compatible instruction sets stored in your app data folder. Enabled skills are added to the agent system prompt when Agent mode is on. They do not run code or download models."
                </p>
                <p class="modal-note">
                    <Icon name="warning" size=13/>
                    <span>"Only enable skills you trust: their text becomes part of the model's instructions. Bundled starter skills can be turned off but not deleted."</span>
                </p>
                {move || error.get().map(|err| view! { <p class="form-error">{err}</p> })}
                {move || {
                    if loading.get() {
                        return view! { <div class="pick-loading"><span class="pulse-dot"></span>"Loading skills…"</div> }.into_any();
                    }
                    let list = skills.get();
                    if list.is_empty() {
                        return view! { <p class="form-help">"No skills found. Create one below."</p> }.into_any();
                    }
                    let enabled = ctx.settings.get().enabled_skills;
                    let rows = list.into_iter().map(|skill| {
                        let on = enabled.contains(&skill.id);
                        let id_toggle = skill.id.clone();
                        let id_delete = skill.id.clone();
                        let id_confirm = skill.id.clone();
                        let confirming = deleting.get().as_deref() == Some(skill.id.as_str());
                        let builtin = skill.builtin;
                        view! {
                            <div class="pick-row skill-row">
                                <div class="skill-text">
                                    <div class="pick-main pick-name">{skill.name.clone()}</div>
                                    <div class="skill-desc">{skill.description.clone()}</div>
                                    <div class="skill-meta">{format!("{} · {}", skill.id, if builtin { "bundled" } else { "custom" })}</div>
                                </div>
                                <div class="skill-actions">
                                    {(!builtin).then(|| {
                                        if confirming {
                                            view! {
                                                <span class="confirm-btns">
                                                    <button class="link-danger" on:click=move |_| delete_skill(id_delete.clone())>"Delete"</button>
                                                    <button class="link-quiet" on:click=move |_| deleting.set(None)>"Keep"</button>
                                                </span>
                                            }.into_any()
                                        } else {
                                            view! {
                                                <button class="row-action" aria-label=format!("Delete skill {}", skill.name) title="Delete skill" on:click=move |_| deleting.set(Some(id_confirm.clone()))>
                                                    <Icon name="trash" size=14/>
                                                </button>
                                            }.into_any()
                                        }
                                    })}
                                    <button
                                        class="switch"
                                        role="switch"
                                        aria-label=format!("Enable skill {}", skill.name)
                                        aria-checked=if on { "true" } else { "false" }
                                        on:click=move |_| toggle_skill(id_toggle.clone(), !on)
                                    >
                                        <span class="knob"></span>
                                    </button>
                                </div>
                            </div>
                        }.into_any()
                    }).collect_view();
                    view! { <div class="pick-list">{rows}</div> }.into_any()
                }}

                <section class="settings-section" style="margin-top:16px">
                    <h2 class="detail-label">"New skill"</h2>
                    <div class="field">
                        <label class="field-label" for="skill-name">"Name"</label>
                        <input id="skill-name" class="text-input" type="text" placeholder="Release checklist" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                    </div>
                    <div class="field">
                        <label class="field-label" for="skill-description">"Description (when to use it)"</label>
                        <input id="skill-description" class="text-input" type="text" placeholder="Use when preparing a release or changelog." prop:value=move || description.get() on:input=move |ev| description.set(event_target_value(&ev))/>
                    </div>
                    <div class="field">
                        <label class="field-label" for="skill-instructions">"Instructions"</label>
                        <textarea id="skill-instructions" class="textarea-input" rows="6" placeholder="Step-by-step guidance the agent should follow…" prop:value=move || instructions.get() on:input=move |ev| instructions.set(event_target_value(&ev))></textarea>
                    </div>
                    <p class="form-help">"Saved as SKILL.md in your app data folder with name, description and instructions."</p>
                    <div class="modal-actions">
                        <button class="btn btn-primary" disabled=move || saving.get() on:click=create_skill>{move || if saving.get() { "Saving…" } else { "Save skill" }}</button>
                    </div>
                </section>

                <div class="modal-actions">
                    <button class="btn" on:click=move |_| close_modal(ctx)>"Done"</button>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Integrations

#[component]
fn IntegrationsModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let status = RwSignal::new(None::<ComposioStatusDto>);
    let loading = RwSignal::new(true);
    let key_input = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let toolkits = RwSignal::new(Vec::<ComposioToolkitDto>::new());
    let toolkit_query = RwSignal::new(String::new());
    let toolkits_loading = RwSignal::new(false);
    let toolkits_error = RwSignal::new(None::<String>);
    let connect_link = RwSignal::new(None::<ConnectLinkDto>);
    let connect_busy = RwSignal::new(None::<String>);
    let connect_error = RwSignal::new(None::<String>);

    let load_toolkits = move |q: String| {
        toolkits_loading.set(true);
        toolkits_error.set(None);
        let query = if q.trim().is_empty() { None } else { Some(q.trim().to_string()) };
        spawn_local(async move {
            match call::<Vec<ComposioToolkitDto>>("composio_toolkits", json!({ "query": query })).await {
                Ok(list) => toolkits.set(list),
                Err(err) => toolkits_error.set(Some(err)),
            }
            toolkits_loading.set(false);
        });
    };
    let refresh_status = move |load_list: bool| {
        loading.set(true);
        spawn_local(async move {
            match call::<ComposioStatusDto>("composio_status", json!({})).await {
                Ok(st) => {
                    let has_key = st.has_key;
                    status.set(Some(st));
                    loading.set(false);
                    if has_key && load_list {
                        load_toolkits(String::new());
                    }
                }
                Err(err) => {
                    error.set(Some(err));
                    loading.set(false);
                }
            }
        });
    };
    Effect::new(move |_| refresh_status(true));

    let save_key = move |_| {
        if busy.get_untracked() {
            return;
        }
        let key = key_input.get_untracked().trim().to_string();
        if key.is_empty() {
            error.set(Some("Paste your Composio API key first.".to_string()));
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match call::<ComposioStatusDto>("save_composio_key", json!({ "key": key })).await {
                Ok(st) => {
                    key_input.set(String::new());
                    let has_key = st.has_key;
                    status.set(Some(st));
                    busy.set(false);
                    ctx.settings.update(|s| s.composio_enabled = true);
                    save_settings_now(ctx);
                    if has_key {
                        load_toolkits(String::new());
                    }
                    show_notice(ctx, "Composio key verified and saved on this computer.");
                }
                Err(err) => {
                    error.set(Some(err));
                    busy.set(false);
                }
            }
        });
    };
    let clear_key = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match call::<ComposioStatusDto>("clear_composio_key", json!({})).await {
                Ok(st) => {
                    status.set(Some(st));
                    toolkits.set(Vec::new());
                    connect_link.set(None);
                    connect_error.set(None);
                    busy.set(false);
                    ctx.settings.update(|s| s.composio_enabled = false);
                    save_settings_now(ctx);
                    show_notice(ctx, "Composio key removed from this computer.");
                }
                Err(err) => {
                    error.set(Some(err));
                    busy.set(false);
                }
            }
        });
    };
    let toggle_enabled = move |_| {
        if ctx.streaming.get_untracked() {
            return;
        }
        let next = !ctx.settings.get_untracked().composio_enabled;
        ctx.settings.update(|s| s.composio_enabled = next);
        save_settings_now(ctx);
    };
    let toggle_toolkit = move |slug: String, on: bool| {
        ctx.settings.update(|s| {
            if on {
                if !s.composio_toolkits.iter().any(|t| t.eq_ignore_ascii_case(&slug)) {
                    s.composio_toolkits.push(slug.clone());
                }
            } else {
                s.composio_toolkits.retain(|t| !t.eq_ignore_ascii_case(&slug));
            }
        });
        save_settings_now(ctx);
    };
    let connect = move |slug: String| {
        if connect_busy.get_untracked().is_some() {
            return;
        }
        connect_error.set(None);
        connect_link.set(None);
        connect_busy.set(Some(slug.clone()));
        spawn_local(async move {
            match call::<ConnectLinkDto>("composio_connect", json!({ "toolkit": slug })).await {
                Ok(link) => {
                    connect_link.set(Some(link));
                    connect_busy.set(None);
                }
                Err(err) => {
                    connect_error.set(Some(err));
                    connect_busy.set(None);
                }
            }
        });
    };
    let open_link = move |url: String| {
        spawn_local(async move {
            if let Err(err) = call::<()>("open_connect_link", json!({ "url": url })).await {
                show_notice(ctx, format!("Could not open the connect page: {err}"));
            }
        });
    };

    view! {
        <div class="modal wide" role="dialog" aria-modal="true" aria-label="Integrations" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Integrations"</h1>
                <button class="icon-btn" aria-label="Close integrations" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">"Connect third-party apps through Composio so the agent can search and run their tools. Nitrogen does not include a Composio key: use your own Composio account and connect each app you want."
                </p>
                <p class="modal-note">
                    <Icon name="warning" size=13/>
                    <span>"Composio is a third-party service with its own account, pricing and limits. Your key is stored only on this computer; tool calls and connected accounts go through Composio. Only toolkits you enable are offered to the agent."</span>
                </p>

                <section class="settings-section">
                    <h2 class="detail-label">"Composio API key"</h2>
                    <p class="detail-note">"Create a project API key in the Composio dashboard, then paste it here. Nitrogen checks it with Composio before saving. The key is stored in your app data folder and is never shown again."
                    </p>
                    {move || {
                        if loading.get() {
                            return view! { <div class="pick-loading"><span class="pulse-dot"></span>"Checking Composio…"</div> }.into_any();
                        }
                        let has_key = status.get().map(|s| s.has_key).unwrap_or(false);
                        if has_key {
                            view! {
                                <div class="integration-key-row">
                                    <span class="endpoint-status">"Key saved on this computer."</span>
                                    <button class="btn btn-small" disabled=move || busy.get() on:click=move |_| clear_key(())>"Remove key"</button>
                                </div>
                            }.into_any()
                        } else {
                            view! {
                                <div class="integration-key-row">
                                    <input
                                        class="text-input"
                                        type="password"
                                        autocomplete="off"
                                        spellcheck="false"
                                        placeholder="Composio API key"
                                        aria-label="Composio API key"
                                        prop:value=move || key_input.get()
                                        on:input=move |ev| key_input.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Enter" {
                                                ev.prevent_default();
                                                save_key(());
                                            }
                                        }
                                    />
                                    <button class="btn btn-primary btn-small" disabled=move || busy.get() on:click=move |_| save_key(())>
                                        {move || if busy.get() { "Checking…" } else { "Save key" }}
                                    </button>
                                </div>
                            }.into_any()
                        }
                    }}
                    {move || error.get().map(|err| view! { <p class="form-error">{err}</p> })}
                </section>

                <section class="settings-section">
                    <div class="switch-row">
                        <span class="switch-label">"Use Composio in agent mode"</span>
                        <button
                            class="switch"
                            role="switch"
                            aria-label="Enable Composio integrations for the agent"
                            aria-checked=move || if ctx.settings.get().composio_enabled { "true" } else { "false" }
                            disabled=move || ctx.streaming.get() || !status.get().map(|s| s.has_key).unwrap_or(false)
                            on:click=toggle_enabled
                        >
                            <span class="knob"></span>
                        </button>
                    </div>
                    <p class="form-help">"When on, the agent can search and run tools from the toolkits you enable below, using your connected accounts. Agent mode must also be on for chat to use them."
                    </p>
                </section>

                <section class="settings-section">
                    <div class="inst-label-row">
                        <h2 class="detail-label">"Connected accounts"</h2>
                        <button class="link-quiet" disabled=move || loading.get() on:click=move |_| refresh_status(true)>"Refresh"</button>
                    </div>
                    {move || {
                        let Some(st) = status.get() else {
                            return ().into_any();
                        };
                        if let Some(err) = st.error {
                            return view! { <p class="form-error">{err}</p> }.into_any();
                        }
                        if st.accounts.is_empty() {
                            return view! { <p class="form-help">"No connected accounts yet. Connect a toolkit below."</p> }.into_any();
                        }
                        let rows = st.accounts.into_iter().map(|account| {
                            let active = account.status.eq_ignore_ascii_case("ACTIVE");
                            view! {
                                <div class="account-row">
                                    <span class=if active { "status-dot live" } else { "status-dot off" }></span>
                                    <span class="account-toolkit">{account.toolkit}</span>
                                    <span class="account-status">{account.status}</span>
                                    {account.alias.map(|alias| view! { <span class="account-alias">{alias}</span> })}
                                </div>
                            }
                        }).collect_view();
                        view! { <div class="account-list">{rows}</div> }.into_any()
                    }}
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Toolkits"</h2>
                    <p class="form-help">"Search Composio's toolkit catalog, enable the ones the agent may use, and connect your account. Only enabled toolkits are offered to the model."
                    </p>
                    <div class="search-row" style="margin-top:10px">
                        <Icon name="search" size=14/>
                        <input
                            class="text-input"
                            type="search"
                            placeholder="Search toolkits, e.g. Gmail, GitHub, Slack…"
                            aria-label="Search Composio toolkits"
                            prop:value=move || toolkit_query.get()
                            on:input=move |ev| toolkit_query.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    ev.prevent_default();
                                    load_toolkits(toolkit_query.get_untracked());
                                }
                            }
                        />
                        <button class="btn btn-small" disabled=move || toolkits_loading.get() on:click=move |_| load_toolkits(toolkit_query.get_untracked())>"Search"</button>
                    </div>
                    {move || {
                        let has_key = status.get().map(|s| s.has_key).unwrap_or(false);
                        if !has_key {
                            return view! { <p class="form-help" style="margin-top:10px">"Save a Composio API key to browse toolkits."</p> }.into_any();
                        }
                        if toolkits_loading.get() {
                            return view! { <div class="pick-loading"><span class="pulse-dot"></span>"Loading toolkits…"</div> }.into_any();
                        }
                        if let Some(err) = toolkits_error.get() {
                            return view! { <p class="form-error">{err}</p> }.into_any();
                        }
                        let list = toolkits.get();
                        if list.is_empty() {
                            return view! { <p class="form-help" style="margin-top:10px">"No toolkits loaded. Try a search."</p> }.into_any();
                        }
                        let enabled = ctx.settings.get().composio_toolkits;
                        let busy_slug = connect_busy.get();
                        let any_connecting = busy_slug.is_some();
                        let rows = list.into_iter().map(|toolkit| {
                            let slug = toolkit.slug.clone();
                            let on = enabled.iter().any(|t| t.eq_ignore_ascii_case(&slug));
                            let slug_toggle = slug.clone();
                            let slug_connect = slug.clone();
                            let connecting = busy_slug.as_deref() == Some(slug.as_str());
                            let desc: String = if toolkit.description.chars().count() > 180 {
                                let mut short: String = toolkit.description.chars().take(179).collect();
                                short.push('…');
                                short
                            } else {
                                toolkit.description.clone()
                            };
                            let meta = format!("{} tools{}", toolkit.tools_count, if toolkit.no_auth { " · no account needed" } else { "" });
                            let name = toolkit.name.clone();
                            view! {
                                <div class="pick-row toolkit-row">
                                    <div class="skill-text">
                                        <div class="pick-main pick-name">{name.clone()} <span class="toolkit-slug">{slug.clone()}</span></div>
                                        <div class="skill-desc">{desc}</div>
                                        <div class="skill-meta">{meta}</div>
                                    </div>
                                    <div class="skill-actions">
                                        {(!toolkit.no_auth).then(|| view! {
                                            <button class="btn btn-small" disabled=connecting || any_connecting on:click=move |_| connect(slug_connect.clone())>
                                                {if connecting { "Opening…" } else { "Connect" }}
                                            </button>
                                        })}
                                        <button
                                            class="switch"
                                            role="switch"
                                            aria-label=format!("Enable {name} for the agent")
                                            aria-checked=if on { "true" } else { "false" }
                                            on:click=move |_| toggle_toolkit(slug_toggle.clone(), !on)
                                        >
                                            <span class="knob"></span>
                                        </button>
                                    </div>
                                </div>
                            }.into_any()
                        }).collect_view();
                        view! { <div class="pick-list">{rows}</div> }.into_any()
                    }}
                    {move || connect_error.get().map(|err| view! { <p class="form-error">{err}</p> })}
                    {move || connect_link.get().map(|link| {
                        let url = link.redirect_url.clone();
                        let url_copy = url.clone();
                        let url_open = url.clone();
                        view! {
                            <div class="connect-box">
                                <div class="connect-title">{format!("Connect {} in your browser", link.toolkit)}</div>
                                <p class="form-help">"Finish the Composio sign-in page, then refresh connected accounts. The link expires at " {link.expires_at.clone()} "."</p>
                                <div class="endpoint-url-row">
                                    <code class="endpoint-url">{url.clone()}</code>
                                    <button
                                        class="copy-btn"
                                        on:click=move |_| {
                                            let text = url_copy.clone();
                                            spawn_local(async move {
                                                if bridge::copy_text(&text).await {
                                                    show_notice(ctx, "Connect link copied.");
                                                } else {
                                                    show_notice(ctx, "Could not copy the connect link.");
                                                }
                                            });
                                        }
                                    >
                                        <Icon name="copy" size=12/><span>"Copy"</span>
                                    </button>
                                </div>
                                <div class="modal-actions">
                                    <button class="btn btn-primary btn-small" on:click=move |_| open_link(url_open.clone())>
                                        <Icon name="link" size=13/><span>"Open connect page"</span>
                                    </button>
                                </div>
                            </div>
                        }
                    })}
                </section>

                <div class="modal-actions">
                    <button class="btn" on:click=move |_| close_modal(ctx)>"Done"</button>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Settings

#[component]
fn SettingsModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let copied = RwSignal::new(false);
    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Settings" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Settings"</h1>
                <button class="icon-btn" aria-label="Close settings" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <section class="settings-section">
                    <h2 class="detail-label">"Appearance"</h2>
                    <div class="seg" role="group" aria-label="Theme">
                        {[
                            (ThemePref::System, "System", "monitor"),
                            (ThemePref::Light, "Light", "sun"),
                            (ThemePref::Dark, "Dark", "moon"),
                        ].into_iter().map(|(theme, label, icon)| {
                            let active = move || ctx.settings.get().theme == theme;
                            view! {
                                <button
                                    class="seg-btn"
                                    aria-pressed=move || if active() { "true" } else { "false" }
                                    on:click=move |_| set_theme(ctx, theme)
                                >
                                    <Icon name=icon size=14/>
                                    <span>{label}</span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                    <p class="form-help">"Follow system respects the OS light or dark setting as it changes. Colours and fonts follow OpenCode."</p>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Agent"</h2>
                    <p class="form-help">"Agent mode is always on for cloud models. It lets the model use workspace tools, skills and Composio integrations."</p>
                    <div style="margin-top:10px">
                        <button class="btn" disabled=move || ctx.streaming.get() on:click=move |_| ctx.modal.set(Modal::Agent)>"Agent settings…"</button>
                    </div>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Providers"</h2>
                    <p class="form-help">"Import OpenRouter, Groq, Google Gemini, Together, DeepSeek, Mistral, xAI, OpenAI, Fireworks, or the free Pollinations tier. Imported models then appear in the model list and route through Nitrogen Cloud."</p>
                    <div style="margin-top:10px">
                        <button class="btn" on:click=move |_| ctx.modal.set(Modal::Providers)>"Import providers…"</button>
                    </div>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Local data"</h2>
                    <p class="detail-note">{move || if ctx.platform.get() == "web" {
                        "Chats and settings stay in this browser on this device (IndexedDB). Only your prompts and conversation go to the model host that answers them."
                    } else {
                        "Chats, settings, the model registry and downloaded weights are plain files in your OS app data folder:"
                    }}</p>
                    <div class="endpoint-url-row">
                        <code class="endpoint-url">{move || ctx.data_dir.get()}</code>
                        {(ctx.platform.get_untracked() != "web").then(|| view! {
                        <button
                            class="copy-btn"
                            aria-label="Copy data folder path"
                            on:click=move |_| {
                                let path = ctx.data_dir.get_untracked();
                                spawn_local(async move {
                                    if bridge::copy_text(&path).await {
                                        copied.set(true);
                                        bridge::sleep(1500).await;
                                        copied.set(false);
                                    } else {
                                        show_notice(ctx, "Could not copy the data folder path.");
                                    }
                                });
                            }
                        >
                            {move || if copied.get() {
                                view! { <Icon name="check" size=12/> }.into_any()
                            } else {
                                view! { <Icon name="copy" size=12/> }.into_any()
                            }}
                            <span>{move || if copied.get() { "Copied" } else { "Copy path" }}</span>
                        </button>
                        })}
                    </div>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Keyboard"</h2>
                    <div class="shortcut-list">
                        <div class="shortcut-row"><kbd>{move || mod_key_hint(ctx, "K")}</kbd><span>"Open the command palette"</span></div>
                        <div class="shortcut-row"><kbd>{move || mod_key_hint(ctx, "N")}</kbd><span>"Start a new session"</span></div>
                        <div class="shortcut-row"><kbd>"Enter"</kbd><span>"Send the message"</span></div>
                        <div class="shortcut-row"><kbd>"Shift+Enter"</kbd><span>"New line in the message"</span></div>
                        <div class="shortcut-row"><kbd>"Esc"</kbd><span>"Close a dialog"</span></div>
                        {(ctx.platform.get_untracked() != "web").then(|| view! {
                            <div class="shortcut-row"><kbd>"Drop file"</kbd><span>"Open the import dialog with that path"</span></div>
                        })}
                    </div>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"About and limits"</h2>
                    <p class="detail-note">
                        {move || if ctx.platform.get() == "web" {
                            format!(
                                "Nitrogen {} on the web. Nitrogen Cloud serves Hugging Face models through Hugging Face Inference Providers with your Hugging Face token, a free Hugging Face Spaces quota, providers you import, and self-imported models shared in the Nitrogen pool. Each provider sets its own limits. Nitrogen adds no quota, no app-side output cap and no history truncation. Local inference, imports and the localhost endpoint run in the desktop app.",
                                ctx.version.get()
                            )
                        } else {
                            format!(
                                "Nitrogen {} on {}. Nitrogen Cloud serves Hugging Face models through Hugging Face Inference Providers with your Hugging Face token, a free Hugging Face Spaces quota, providers you import, and self-imported models shared in the Nitrogen pool. Each provider sets its limits. Nitrogen adds no quota, metering or telemetry. Local inference uses candle 0.11 in-process on {}.",
                                ctx.version.get(),
                                ctx.platform.get(),
                                ctx.device_name.get()
                            )
                        }}
                    </p>
                    <p class="form-help">"Local model support is deliberately narrow: single-file GGUF (llama, qwen2) and Llama-architecture safetensors. Split shards, multimodal projectors and other architectures are rejected with a message instead of being loaded partially."</p>
                </section>

                <div class="modal-actions">
                    <button class="btn btn-primary" on:click=move |_| close_modal(ctx)>"Done"</button>
                </div>
            </div>
        </div>
    }
}
