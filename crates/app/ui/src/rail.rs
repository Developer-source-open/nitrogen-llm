use leptos::prelude::*;
use nitrogen_types::{Target, ThemePref};

use crate::icons::*;
use crate::state::*;

#[component]
pub fn Rail() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <aside class="rail" aria-label="Threads and models">
            <div class="rail-head">
                <div class="brand-row">
                    <BrandMark/>
                    <div class="brand-text">
                        <div class="wordmark">"Nitrogen"</div>
                        <div class="brand-sub">"keyless LLM runner"</div>
                    </div>
                </div>
            </div>

            <button
                class="btn-new"
                disabled=move || ctx.streaming.get()
                title=move || if ctx.streaming.get() { "Stop the reply before starting another thread." } else { "Start a new thread" }
                on:click=move |_| new_thread(ctx)
            >
                <Icon name="plus" size=15/>
                <span>"New thread"</span>
                <kbd class="kbd-hint">{move || mod_key_hint(ctx, "N")}</kbd>
            </button>

            <div class="rail-label">
                <span>"Threads"</span>
                <span class="rail-count">{move || ctx.chats.get().len().to_string()}</span>
            </div>
            <div class="threads" role="list">
                {move || {
                    let chats = ctx.chats.get();
                    if chats.is_empty() {
                        return view! {
                            <p class="rail-empty">"No saved threads yet. Your first message starts one."</p>
                        }.into_any();
                    }
                    let active_id = ctx.active_chat.get().id;
                    let streaming = ctx.streaming.get();
                    let deleting = ctx.deleting.get();
                    chats.into_iter().map(|chat| {
                        let is_active = active_id == chat.id;
                        let confirming = deleting.as_deref() == Some(chat.id.as_str());
                        let open_id = chat.id.clone();
                        let toggle_id = chat.id.clone();
                        let delete_id = chat.id.clone();
                        let delete_title = chat.title.clone();
                        view! {
                            <div class=if is_active { "thread-wrap active" } else { "thread-wrap" } role="listitem">
                                <div class=if is_active { "thread-row active" } else { "thread-row" }>
                                    <button
                                        class="thread-open"
                                        disabled=streaming
                                        title="Open thread"
                                        on:click=move |_| open_chat(ctx, open_id.clone())
                                    >
                                        <span class="thread-title">{chat.title.clone()}</span>
                                        <span class="thread-meta">
                                            <span>{short_date(&chat.updated_at)}</span>
                                            <span>{message_count_label(chat.message_count)}</span>
                                        </span>
                                    </button>
                                    <button
                                        class="row-action"
                                        aria-label=format!("Delete thread {delete_title}")
                                        title="Delete thread"
                                        disabled=streaming
                                        on:click=move |_| {
                                            let next = if ctx.deleting.get_untracked().as_deref() == Some(toggle_id.as_str()) {
                                                None
                                            } else {
                                                Some(toggle_id.clone())
                                            };
                                            ctx.deleting.set(next);
                                        }
                                    >
                                        <Icon name="trash" size=14/>
                                    </button>
                                </div>
                                {confirming.then(|| {
                                    let del = delete_id.clone();
                                    view! {
                                        <div class="confirm-row">
                                            <span class="confirm-q">"Delete this thread?"</span>
                                            <span class="confirm-btns">
                                                <button class="link-danger" on:click=move |_| delete_thread(ctx, del.clone())>"Delete"</button>
                                                <button class="link-quiet" on:click=move |_| ctx.deleting.set(None)>"Keep"</button>
                                            </span>
                                        </div>
                                    }
                                })}
                            </div>
                        }.into_any()
                    }).collect_view().into_any()
                }}
            </div>

            <div class="models">
                <div class="rail-label rail-label-models">
                    <span>"Models"</span>
                    <span class="rail-count">
                        {move || ctx.catalog.get().map(|c| format!("{} cloud", c.models.len())).unwrap_or_default()}
                    </span>
                </div>
                {move || {
                    let settings = ctx.settings.get();
                    let target = settings.target.clone();
                    let streaming = ctx.streaming.get();
                    let catalog = ctx.catalog.get();
                    let catalog_loading = ctx.catalog_loading.get();
                    let catalog_error = ctx.catalog_error.get();
                    let locals = ctx.local_models.get();
                    let deleting_model = ctx.deleting_model.get();

                    let auto_active = target == Target::Auto;
                    let auto_sub = if let Some(cat) = &catalog {
                        let ok = cat.providers.iter().filter(|p| p.ok).count();
                        let total = cat.providers.len();
                        format!("{ok} of {total} routes live · {} models", cat.models.len())
                    } else if let Some(err) = catalog_error.as_deref() {
                        format!("route check failed: {err}")
                    } else if catalog_loading {
                        "checking live routes…".to_string()
                    } else {
                        "routes not checked yet".to_string()
                    };

                    let mut rows: Vec<AnyView> = Vec::new();
                    rows.push(view! {
                        <button
                            class=if auto_active { "model-row active" } else { "model-row" }
                            disabled=streaming
                            aria-current=if auto_active { Some("true") } else { None }
                            on:click=move |_| set_target(ctx, Target::Auto)
                        >
                            <span class="model-ico"><Icon name="route" size=15/></span>
                            <span class="model-text">
                                <span class="model-name">"Auto route"</span>
                                <span class="model-sub">{auto_sub}</span>
                            </span>
                        </button>
                    }.into_any());

                    if let Some(cat) = &catalog {
                        for provider in &cat.providers {
                            let provider_id = provider.id.clone();
                            let provider_name = provider.name.clone();
                            let default_model = provider.default_model.clone();
                            let ok = provider.ok;
                            let error = provider.error.clone();
                            let is_active = matches!(&target, Target::Cloud { provider: p, .. } if p == &provider_id);
                            let selected_model = match &target {
                                Target::Cloud { provider: p, model } if p == &provider_id => Some(model.clone()),
                                _ => None,
                            };
                            let sub = if !ok {
                                format!("unreachable · {}", error.clone().unwrap_or_else(|| "no response".to_string()))
                            } else if let Some(model) = selected_model.filter(|m| m != &default_model) {
                                model
                            } else {
                                format!("{default_model} · {} models", provider.model_count)
                            };
                            let provider_for_click = provider_id.clone();
                            let provider_for_title = provider_name.clone();
                            rows.push(view! {
                                <button
                                    class=if is_active { "model-row active" } else { "model-row" }
                                    disabled=streaming
                                    aria-current=if is_active { Some("true") } else { None }
                                    on:click=move |_| set_target(ctx, Target::Cloud { provider: provider_for_click.clone(), model: default_model.clone() })
                                >
                                    <span class=if ok { "status-dot live" } else { "status-dot off" }></span>
                                    <span class="model-text">
                                        <span class="model-name">{provider_for_title}</span>
                                        <span class="model-sub">{sub}</span>
                                    </span>
                                </button>
                            }.into_any());
                        }
                    }

                    rows.push(view! {
                        <button
                            class="rail-link"
                            disabled=streaming
                            on:click=move |_| ctx.modal.set(Modal::Models)
                        >
                            <Icon name="cloud" size=14/>
                            <span>"Browse all cloud models…"</span>
                        </button>
                    }.into_any());

                    rows.push(view! {
                        <div class="sub-label">
                            <span>"Local · in-process"</span>
                            <span class="rail-count">{locals.len().to_string()}</span>
                        </div>
                    }.into_any());

                    for entry in locals {
                        let id = entry.id.clone();
                        let is_active = matches!(&target, Target::Local { model } if model == &id);
                        let builtin = entry.builtin;
                        let runnable = entry.runnable;
                        let disabled = streaming || !runnable;
                        let origin = if builtin { "built-in" } else { "imported" };
                        let mut sub = format!("{origin} · {} · {}", entry.format.to_uppercase(), format_bytes(entry.size_bytes));
                        if !runnable {
                            sub.push_str(" · not runnable");
                        }
                        let confirm = deleting_model.as_deref() == Some(id.as_str());
                        let click_id = id.clone();
                        let toggle_id = id.clone();
                        let remove_id = id.clone();
                        let remove_name = entry.name.clone();
                        rows.push(view! {
                            <div class="model-wrap">
                                <div class=if is_active { "model-row-wrap active" } else { "model-row-wrap" }>
                                    <button
                                        class=if is_active { "model-row model-row-local active" } else { "model-row model-row-local" }
                                        disabled=disabled
                                        aria-current=if is_active { Some("true") } else { None }
                                        on:click=move |_| set_target(ctx, Target::Local { model: click_id.clone() })
                                    >
                                        <span class="model-ico"><Icon name="chip" size=15/></span>
                                        <span class="model-text">
                                            <span class="model-name">{entry.name.clone()}</span>
                                            <span class="model-sub">{sub}</span>
                                        </span>
                                    </button>
                                    {(!builtin).then(|| view! {
                                        <button
                                            class="row-action"
                                            aria-label=format!("Remove local model {remove_name}")
                                            title="Remove local model"
                                            disabled=streaming
                                            on:click=move |_| {
                                                let next = if ctx.deleting_model.get_untracked().as_deref() == Some(toggle_id.as_str()) {
                                                    None
                                                } else {
                                                    Some(toggle_id.clone())
                                                };
                                                ctx.deleting_model.set(next);
                                            }
                                        >
                                            <Icon name="trash" size=14/>
                                        </button>
                                    })}
                                </div>
                                {confirm.then(|| view! {
                                    <div class="confirm-row">
                                        <span class="confirm-q">"Remove model and cached weights?"</span>
                                        <span class="confirm-btns">
                                            <button class="link-danger" on:click=move |_| delete_local_model(ctx, remove_id.clone())>"Remove"</button>
                                            <button class="link-quiet" on:click=move |_| ctx.deleting_model.set(None)>"Keep"</button>
                                        </span>
                                    </div>
                                })}
                            </div>
                        }.into_any());
                    }

                    if ctx.platform.get() == "web" {
                        rows.push(view! {
                            <p class="rail-drop-hint">"Local models, import and drag-drop run in the desktop app."</p>
                        }.into_any());
                    } else {
                        rows.push(view! {
                            <button
                                class="rail-link rail-import"
                                disabled=streaming
                                on:click=move |_| open_import(ctx, None, 0)
                            >
                                <Icon name="import" size=14/>
                                <span>"Import model…"</span>
                            </button>
                        }.into_any());
                        rows.push(view! {
                            <p class="rail-drop-hint">"or drop a .gguf / .safetensors file"</p>
                        }.into_any());
                    }
                    rows.collect_view().into_any()
                }}
            </div>

            <div class="rail-foot">
                <button
                    class="rail-foot-btn"
                    title=move || match ctx.settings.get().theme {
                        ThemePref::System => "Theme: follow this system. Click to change.",
                        ThemePref::Light => "Theme: warm paper. Click to change.",
                        ThemePref::Dark => "Theme: near-black. Click to change.",
                    }
                    on:click=move |_| cycle_theme(ctx)
                >
                    {move || match ctx.settings.get().theme {
                        ThemePref::System => view! { <Icon name="monitor" size=15/> }.into_any(),
                        ThemePref::Light => view! { <Icon name="sun" size=15/> }.into_any(),
                        ThemePref::Dark => view! { <Icon name="moon" size=15/> }.into_any(),
                    }}
                    <span>{move || match ctx.settings.get().theme {
                        ThemePref::System => "System",
                        ThemePref::Light => "Light",
                        ThemePref::Dark => "Dark",
                    }}</span>
                </button>
                <button class="rail-foot-btn" on:click=move |_| ctx.modal.set(Modal::Settings)>
                    <Icon name="sliders" size=15/>
                    <span>"Settings"</span>
                </button>
            </div>
        </aside>
    }
}
