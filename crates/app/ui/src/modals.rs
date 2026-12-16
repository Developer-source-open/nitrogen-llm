use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{HfModelSummary, HfResolution, Target, ThemePref};
use serde_json::json;

use crate::api::ImportResult;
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
            Modal::Hf => view! { <HfModal/> }.into_any(),
            Modal::Import => view! { <ImportModal/> }.into_any(),
            Modal::Settings => view! { <SettingsModal/> }.into_any(),
        };
        view! {
            <div class="modal-backdrop" on:click=move |_| ctx.modal.set(Modal::None)>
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
    Hf,
    Import,
    Settings,
    Theme(ThemePref),
    Stop,
    Retry,
    LocalFallback,
    Target(Target),
}

fn palette_items(ctx: AppCtx, raw_query: &str) -> Vec<PaletteItem> {
    let query = raw_query.trim().to_ascii_lowercase();
    let streaming = ctx.streaming.get_untracked();
    let live = ctx.live.get_untracked();
    let settings = ctx.settings.get_untracked();
    let catalog = ctx.catalog.get_untracked();
    let locals = ctx.local_models.get_untracked();
    let mut items: Vec<PaletteItem> = Vec::new();

    if !streaming {
        items.push(PaletteItem {
            group: "Thread",
            label: "New thread".to_string(),
            hint: mod_key_hint(ctx, "N"),
            icon: "plus",
            action: PaletteAction::NewThread,
        });
    } else {
        items.push(PaletteItem {
            group: "Thread",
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
    items.push(PaletteItem {
        group: "Models",
        label: "Browse Hugging Face Hub…".to_string(),
        hint: "public models, no token".to_string(),
        icon: "hub",
        action: PaletteAction::Hf,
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
        group: "App",
        label: "Open settings".to_string(),
        hint: "theme, data folder, shortcuts".to_string(),
        icon: "sliders",
        action: PaletteAction::Settings,
    });
    for (theme, label, icon) in [
        (ThemePref::System, "Theme: follow system", "monitor"),
        (ThemePref::Light, "Theme: warm paper", "sun"),
        (ThemePref::Dark, "Theme: near-black", "moon"),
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
        _ => "Kilo Gateway → OVHcloud AI Endpoints → AI Horde".to_string(),
    }
}

fn run_palette_action(ctx: AppCtx, action: PaletteAction) {
    match action {
        PaletteAction::NewThread => {
            ctx.modal.set(Modal::None);
            new_thread(ctx);
        }
        PaletteAction::Models => ctx.modal.set(Modal::Models),
        PaletteAction::Hf => ctx.modal.set(Modal::Hf),
        PaletteAction::Import => open_import(ctx, None, 0),
        PaletteAction::Settings => ctx.modal.set(Modal::Settings),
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

#[component]
fn ModelsModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let query = RwSignal::new(String::new());

    Effect::new(move |_| {
        spawn_local(async {
            bridge::sleep(30).await;
            bridge::focus_by_id("models-search");
        });
    });

    view! {
        <div class="modal wide" role="dialog" aria-modal="true" aria-label="Choose a model" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Choose a model"</h1>
                <button class="icon-btn" aria-label="Close model picker" on:click=move |_| close_modal(ctx)>
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                {move || ctx.streaming.get().then(|| view! {
                    <p class="modal-note">"A reply is streaming. Stop it before switching models."</p>
                })}
                <div class="search-row">
                    <Icon name="search" size=14/>
                    <input
                        id="models-search"
                        class="text-input"
                        type="search"
                        placeholder="Filter models, providers or “local”…"
                        aria-label="Filter models"
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                    />
                </div>
                <div class="pick-list">
                    {move || {
                        let q = query.get().trim().to_ascii_lowercase();
                        let target = ctx.settings.get().target;
                        let streaming = ctx.streaming.get();
                        let locals = ctx.local_models.get();
                        let catalog = ctx.catalog.get();
                        let loading = ctx.catalog_loading.get();
                        let catalog_error = ctx.catalog_error.get();
                        let mut out: Vec<AnyView> = Vec::new();

                        let matches = |haystack: &str| q.is_empty() || haystack.to_ascii_lowercase().contains(&q);

                        if matches("auto route free cloud pool") {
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

                        let local_rows: Vec<AnyView> = locals
                            .iter()
                            .filter(|m| matches(&format!("{} {} {}", m.name, m.id, if m.builtin { "builtin local" } else { "imported local" })))
                            .map(|entry| {
                                let is_active = matches!(&target, Target::Local { model } if model == &entry.id);
                                let id = entry.id.clone();
                                let origin = if entry.builtin { "built-in · downloads 101 MB on first run" } else { "imported" };
                                let sub = format!("{origin} / {} / {}", entry.format.to_uppercase(), format_bytes(entry.size_bytes));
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
                                        let sub = if sub_parts.is_empty() { "free".to_string() } else { format!("free / {}", sub_parts.join(" / ")) };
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
                                <div class="pick-empty">"No model matches that filter. Clear the filter or try a provider name."</div>
                            }.into_any();
                        }
                        out.collect_view().into_any()
                    }}
                </div>
            </div>
            <div class="modal-foot">
                <span class="modal-foot-note">"Cloud models are served by free public routes. Local models run on this machine with candle."</span>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------- Hugging Face Hub

fn hf_run_search(
    query: String,
    gguf_only: bool,
    results: RwSignal<Option<Vec<HfModelSummary>>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    searched: RwSignal<String>,
    searched_gguf: RwSignal<bool>,
) {
    busy.set(true);
    error.set(None);
    searched.set(query.trim().to_string());
    searched_gguf.set(gguf_only);
    spawn_local(async move {
        match call::<Vec<HfModelSummary>>(
            "hf_search",
            json!({ "query": query, "gguf_only": gguf_only, "limit": 24 }),
        )
        .await
        {
            Ok(items) => {
                results.set(Some(items));
                error.set(None);
            }
            Err(err) => {
                results.set(Some(Vec::new()));
                error.set(Some(err));
            }
        }
        busy.set(false);
    });
}

#[component]
fn HfModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let query = RwSignal::new(String::new());
    let gguf_only = RwSignal::new(true);
    let results: RwSignal<Option<Vec<HfModelSummary>>> = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    let searched = RwSignal::new(String::new());
    let searched_gguf = RwSignal::new(true);

    let detail: RwSignal<Option<HfResolution>> = RwSignal::new(None);
    let detail_repo: RwSignal<Option<String>> = RwSignal::new(None);
    let inspect_busy = RwSignal::new(false);
    let inspect_error: RwSignal<Option<String>> = RwSignal::new(None);
    let register_busy = RwSignal::new(false);
    let register_error: RwSignal<Option<String>> = RwSignal::new(None);
    let detail_view = RwSignal::new(false);

    Effect::new(move |_| {
        hf_run_search(String::new(), true, results, busy, error, searched, searched_gguf);
        spawn_local(async {
            bridge::sleep(30).await;
            bridge::focus_by_id("hf-query");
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
        <div class="modal wide" role="dialog" aria-modal="true" aria-label="Hugging Face Hub" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Hugging Face Hub"</h1>
                <button class="icon-btn" aria-label="Close Hugging Face browser" on:click=move |_| close_modal(ctx)>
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
                                            id="hf-query"
                                            class="text-input"
                                            type="search"
                                            placeholder="Search public models by name, owner or keyword…"
                                            aria-label="Search Hugging Face models"
                                            prop:value=move || query.get()
                                            on:input=move |ev| query.set(event_target_value(&ev))
                                            on:keydown=move |ev| {
                                                if ev.key() == "Enter" {
                                                    ev.prevent_default();
                                                    hf_run_search(query.get_untracked(), gguf_only.get_untracked(), results, busy, error, searched, searched_gguf);
                                                }
                                            }
                                        />
                                    </div>
                                    <div class="hf-controls">
                                        <label class="check">
                                            <input
                                                type="checkbox"
                                                prop:checked=move || gguf_only.get()
                                                on:change=move |ev| gguf_only.set(event_target_checked(&ev))
                                            />
                                            <span>"GGUF only"</span>
                                        </label>
                                        <button
                                            class="btn btn-primary"
                                            disabled=move || busy.get()
                                            on:click=move |_| hf_run_search(query.get_untracked(), gguf_only.get_untracked(), results, busy, error, searched, searched_gguf)
                                        >"Search"</button>
                                    </div>
                                    <p class="hf-hint">"Public Hub API, no token. Searches text-generation models; the GGUF filter finds repos that usually run in-process."</p>
                                </div>
                                <div class="hf-list">
                                    {move || {
                                        if busy.get() {
                                            return view! {
                                                <div class="pick-loading" role="status"><span class="pulse-dot"></span><span>"Searching the public Hugging Face Hub…"</span></div>
                                            }.into_any();
                                        }
                                        if let Some(err) = error.get() {
                                            return view! {
                                                <div class="pick-empty">
                                                    <p class="form-error">{format!("Search failed: {err}")}</p>
                                                    <button class="btn" on:click=move |_| hf_run_search(query.get_untracked(), gguf_only.get_untracked(), results, busy, error, searched, searched_gguf)>"Try again"</button>
                                                </div>
                                            }.into_any();
                                        }
                                        let Some(items) = results.get() else {
                                            return view! { <div class="pick-loading">"Search has not run yet."</div> }.into_any();
                                        };
                                        let head = if searched.get().is_empty() {
                                            format!("Popular public text-generation models{}", if searched_gguf.get() { " (GGUF)" } else { "" })
                                        } else {
                                            format!("Results for “{}”{}", searched.get(), if searched_gguf.get() { " (GGUF only)" } else { "" })
                                        };
                                        if items.is_empty() {
                                            return view! {
                                                <div class="pick-empty">
                                                    <p class="modal-note">{format!("No public models matched. Try a shorter name, the owner/name, or uncheck GGUF only.")}</p>
                                                </div>
                                            }.into_any();
                                        }
                                        let shown = items.len();
                                        let rows = items.into_iter().map(|item| {
                                            let repo = item.id.clone();
                                            let is_gguf = item.id.to_ascii_lowercase().contains("gguf") || item.tags.iter().any(|t| t.eq_ignore_ascii_case("gguf"));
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
                                                        {item.gated.then(|| view! { <span class="tag tag-gated">"gated"</span> })}
                                                    </div>
                                                    <div class="hf-meta">{meta}</div>
                                                </button>
                                            }
                                        }).collect_view();
                                        view! {
                                            <div class="hf-list-head">{format!("{head} · {shown} shown")}</div>
                                            {rows}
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
                                <p class="modal-note"><Icon name="warning" size=13/>" This repository is gated on Hugging Face. Local downloads are disabled and Nitrogen never asks for a token."</p>
                            })}
                            <div class="detail-section">
                                <h2 class="detail-label">"Cloud availability"</h2>
                                {match res.cloud_match.clone() {
                                    Some(m) => {
                                        let target = Target::Cloud { provider: m.provider.clone(), model: m.model.clone() };
                                        let provider = m.provider_name.clone();
                                        let model = m.model.clone();
                                        view! {
                                            <p class="detail-note">{format!("A live free cloud route hosts this model on {provider} as {model}. Cloud mode uses that hosted copy; nothing is uploaded.")}</p>
                                            <div class="detail-actions">
                                                <button class="btn btn-primary" disabled=move || ctx.streaming.get() on:click=move |_| set_target(ctx, target.clone())>
                                                    <Icon name="cloud" size=14/><span>{format!("Use on {provider}")}</span>
                                                </button>
                                            </div>
                                        }.into_any()
                                    }
                                    None => {
                                        let note = if ctx.platform.get_untracked() == "web" {
                                            "No live keyless cloud provider currently lists a matching hosted model. This hosted web build uses cloud routes only; local running is in the desktop app."
                                        } else {
                                            "No live keyless cloud provider currently lists a matching hosted model. Cloud providers only serve their own catalog and never receive local files; you can still run this model in-process on this machine if the format is supported."
                                        };
                                        view! { <p class="detail-note">{note}</p> }.into_any()
                                    },
                                }}
                            </div>
                            <div class="detail-section">
                                <h2 class="detail-label">"Local fallback · in-process"</h2>
                                <p class="detail-note">{if res.local_note.trim().is_empty() { "The local runner checks the files and tokenizer before running.".to_string() } else { res.local_note.clone() }}</p>
                                {res.can_run_local.then(|| {
                                    let repo_for_local = repo.clone();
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
                                                            let name = result.model.name.clone();
                                                            apply_import_result(ctx, result, format!("Registered “{name}” for local running. Weights download on the first local message."), true);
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
                                {(!res.can_run_local && !res.gated && ctx.platform.get_untracked() != "web").then(|| {
                                    let repo_for_import = repo.clone();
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
                            </div>
                        </div>
                    }.into_any()
                }}
            </div>
            <div class="modal-foot">
                <span class="modal-foot-note">"Hugging Face Hub is a public model index. Nitrogen reads it anonymously; no token is stored or requested."</span>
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
        let resolve_cloud = !matches!(ctx.settings.get_untracked().target, Target::Local { .. });
        spawn_local(async move {
            let tokenizer_value = if tokenizer.is_empty() { serde_json::Value::Null } else { json!(tokenizer) };
            match call::<ImportResult>(
                "import_model",
                json!({ "name": name, "source": source, "tokenizer": tokenizer_value, "resolve_cloud": resolve_cloud }),
            )
            .await
            {
                Ok(result) => {
                    ctx.import_busy.set(false);
                    let model_name = result.model.name.clone();
                    apply_import_result(ctx, result, format!("Added “{model_name}”. It will run locally on your next message."), false);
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
                <p class="modal-lede">"Register a GGUF or safetensors model from this machine or a public Hugging Face repo. Local mode runs it in-process with candle. Cloud mode routes to a matching hosted copy when a live provider has one; local files are never uploaded."</p>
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
                    "GGUF: single-file checkpoints with llama or qwen2 architecture (no split shards, no mmproj). Safetensors: Llama-architecture checkpoints with a config.json and tokenizer.json. Your local files never leave this machine; cloud mode only uses a provider's own hosted copy of a matching model."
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
                    <p class="form-help">"Follow system respects the OS light or dark setting as it changes. Both themes use one signal accent."</p>
                </section>

                <section class="settings-section">
                    <h2 class="detail-label">"Local data"</h2>
                    <p class="detail-note">{move || if ctx.platform.get() == "web" {
                        "Chats and settings stay in this browser on this device (IndexedDB). Only your prompts and conversation go to the free cloud provider that answers them."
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
                        <div class="shortcut-row"><kbd>{move || mod_key_hint(ctx, "N")}</kbd><span>"Start a new thread"</span></div>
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
                                "Nitrogen {} on the web. Cloud routes are free anonymous public services; their operators set rate limits, queues and context windows. Nitrogen adds no quota, no app-side output cap and no history truncation. Local inference, imports and the localhost endpoint run in the desktop app.",
                                ctx.version.get()
                            )
                        } else {
                            format!(
                                "Nitrogen {} on {}. Cloud routes are free anonymous public services; their operators set rate limits and queues. Nitrogen adds no quota, metering, account or telemetry. Local inference uses candle 0.11 in-process on {}.",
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
