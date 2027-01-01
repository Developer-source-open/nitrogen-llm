use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{Target, PROVIDER_PRESETS};
use serde_json::json;

use crate::api::ImportedProviderDto;
use crate::bridge::call;
use crate::icons::*;
use crate::state::*;

#[component]
pub fn ProvidersModal() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    let imported = RwSignal::new(Vec::<ImportedProviderDto>::new());
    let loading = RwSignal::new(true);
    let load_error = RwSignal::new(None::<String>);

    Effect::new(move |_| {
        spawn_local(async move {
            match call::<Vec<ImportedProviderDto>>("list_imported_providers", json!({})).await {
                Ok(list) => imported.set(list),
                Err(err) => load_error.set(Some(err)),
            }
            loading.set(false);
        });
    });

    let rows: Vec<AnyView> = PROVIDER_PRESETS
        .iter()
        .map(|preset| {
            // Every captured value below is Copy: the const fields and Leptos signals.
            let preset_id = preset.id;
            let preset_name = preset.name;
            let requires_key = preset.requires_key;
            let note = preset.note;

            let key_input = RwSignal::new(String::new());
            let busy = RwSignal::new(false);
            let row_error = RwSignal::new(None::<String>);
            let is_imported = move || imported.get().iter().any(|provider| provider.preset == preset_id);

            let import_action = move |_| {
                if busy.get_untracked() {
                    return;
                }
                let key = key_input.get_untracked().trim().to_string();
                if requires_key && key.is_empty() {
                    row_error.set(Some("Paste the API key first.".to_string()));
                    return;
                }
                busy.set(true);
                row_error.set(None);
                spawn_local(async move {
                    match call::<Vec<ImportedProviderDto>>(
                        "import_provider",
                        json!({ "preset": preset_id, "api_key": key }),
                    )
                    .await
                    {
                        Ok(list) => {
                            imported.set(list);
                            key_input.set(String::new());
                            busy.set(false);
                            refresh_catalog(ctx);
                            show_notice(ctx, format!("Imported {preset_name}. Its models are in the model list."));
                        }
                        Err(err) => {
                            row_error.set(Some(err));
                            busy.set(false);
                        }
                    }
                });
            };

            let remove_action = move |_| {
                if busy.get_untracked() {
                    return;
                }
                busy.set(true);
                row_error.set(None);
                spawn_local(async move {
                    match call::<Vec<ImportedProviderDto>>(
                        "remove_imported_provider",
                        json!({ "preset": preset_id }),
                    )
                    .await
                    {
                        Ok(list) => {
                            imported.set(list);
                            busy.set(false);
                            let prefix = format!("imported:{preset_id}:");
                            let selected = match &ctx.settings.get_untracked().target {
                                Target::Cloud { model, .. } => model.starts_with(&prefix),
                                _ => false,
                            };
                            if selected {
                                ctx.settings.update(|settings| settings.target = Target::Auto);
                                save_settings_now(ctx);
                            }
                            refresh_catalog(ctx);
                            show_notice(ctx, format!("Removed {preset_name} from this computer."));
                        }
                        Err(err) => {
                            row_error.set(Some(err));
                            busy.set(false);
                        }
                    }
                });
            };

            view! {
                <section class="settings-section">
                    <div class="inst-label-row">
                        <h2 class="detail-label">{preset_name}</h2>
                        {move || is_imported().then(|| view! { <span class="endpoint-status">"Imported"</span> })}
                    </div>
                    <p class="detail-note">{note}</p>
                    {move || {
                        if is_imported() {
                            view! {
                                <div class="integration-key-row">
                                    <span class="endpoint-status">
                                        {if requires_key { "API key saved on this computer." } else { "No key needed." }}
                                    </span>
                                    <button class="btn btn-small" disabled=move || busy.get() on:click=move |_| { remove_action(()); }>
                                        {move || if busy.get() { "Removing…" } else { "Remove" }}
                                    </button>
                                </div>
                            }
                            .into_any()
                        } else {
                            view! {
                                <div class="integration-key-row">
                                    {requires_key.then(|| {
                                        view! {
                                            <input
                                                class="text-input"
                                                type="password"
                                                autocomplete="off"
                                                spellcheck="false"
                                                placeholder=format!("{preset_name} API key")
                                                aria-label=format!("{preset_name} API key")
                                                prop:value=move || key_input.get()
                                                on:input=move |ev| key_input.set(event_target_value(&ev))
                                                on:keydown=move |ev| {
                                                    if ev.key() == "Enter" {
                                                        ev.prevent_default();
                                                        import_action(());
                                                    }
                                                }
                                            />
                                        }
                                    })}
                                    <button class="btn btn-primary btn-small" disabled=move || busy.get() on:click=move |_| { import_action(()); }>
                                        {move || {
                                            if busy.get() {
                                                "Checking…".to_string()
                                            } else if requires_key {
                                                "Import".to_string()
                                            } else {
                                                "Import free".to_string()
                                            }
                                        }}
                                    </button>
                                </div>
                            }
                            .into_any()
                        }
                    }}
                    {move || row_error.get().map(|err| view! { <p class="form-error">{err}</p> })}
                </section>
            }
            .into_any()
        })
        .collect();

    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label="Providers" on:click=|ev| ev.stop_propagation()>
            <div class="modal-head">
                <h1 class="modal-title">"Providers"</h1>
                <button
                    class="icon-btn"
                    aria-label="Close providers"
                    on:click=move |_| {
                        ctx.modal.set(Modal::None);
                        focus_composer_later(ctx);
                    }
                >
                    <Icon name="close" size=16/>
                </button>
            </div>
            <div class="modal-body">
                <p class="modal-lede">
                    "Import other model providers and use them through Nitrogen Cloud. Nitrogen stores your API key only on this computer and sends it with your requests for that provider's models."
                </p>
                <p class="modal-note">
                    <Icon name="warning" size=13/>
                    <span>
                        "Keys pass through Nitrogen Cloud to the provider you choose. Prompts and replies also pass through Nitrogen Cloud. Accounts, keys, limits and bills are between you and that provider."
                    </span>
                </p>
                <p class="form-help" style="margin-bottom:10px">
                    "Free Hugging Face model: pick “Hugging Face Spaces (free quota)” in the model list. It needs no import and uses your free Hugging Face quota. It shortens prompts to about 8,000 characters, keeps the last 12 history messages, and caps replies at 512 tokens by default."
                </p>
                {move || loading.get().then(|| view! {
                    <div class="pick-loading"><span class="pulse-dot"></span>"Checking imported providers…"</div>
                })}
                {move || load_error.get().map(|err| view! {
                    <p class="form-error">{format!("Could not load imported providers: {err}")}</p>
                })}
                {rows}
                <div class="modal-actions">
                    <button
                        class="btn"
                        on:click=move |_| {
                            ctx.modal.set(Modal::None);
                            focus_composer_later(ctx);
                        }
                    >
                        "Done"
                    </button>
                </div>
            </div>
        </div>
    }
}
