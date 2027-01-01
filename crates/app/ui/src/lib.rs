mod api;
mod bridge;
mod icons;
mod instrument;
mod markdown;
mod modals;
mod providers_modal;
mod rail;
mod state;
mod thread;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

use crate::api::DropEventDto;
use crate::icons::*;
use crate::instrument::Instrument;
use crate::modals::ModalHost;
use crate::rail::Rail;
use crate::state::*;
use crate::thread::ThreadView;

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn main() {
    mount_to_body(|| view! { <App/> });
}

#[component]
fn App() -> impl IntoView {
    let ctx = AppCtx::new();
    provide_context(ctx);

    Effect::new(move |_| {
        boot(ctx);
    });

    Effect::new(move |_| {
        spawn_local(async move {
            loop {
                bridge::sleep(120).await;
                match bridge::call::<Vec<DropEventDto>>("take_drop_events", json!({})).await {
                    Ok(events) => {
                        for event in events {
                            handle_drop_event(ctx, event);
                        }
                    }
                    Err(_) => {
                        // The desktop bridge is not reachable (for example a plain browser preview); slow down.
                        bridge::sleep(1200).await;
                    }
                }
            }
        });
    });

    Effect::new(move |_| {
        if let Some(window) = web_sys::window() {
            let callback = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::wrap(Box::new(move |ev: web_sys::KeyboardEvent| {
                let key = ev.key();
                let mod_key = if ctx.is_mac.get_untracked() { ev.meta_key() } else { ev.ctrl_key() };
                if mod_key && key.eq_ignore_ascii_case("k") {
                    ev.prevent_default();
                    let current = ctx.modal.get_untracked();
                    ctx.modal.set(if current == Modal::Palette { Modal::None } else { Modal::Palette });
                    return;
                }
                if mod_key && key.eq_ignore_ascii_case("n") {
                    ev.prevent_default();
                    new_thread(ctx);
                    return;
                }
                if key == "Escape" {
                    if ctx.modal.get_untracked() != Modal::None {
                        ctx.modal.set(Modal::None);
                    }
                }
            }));
            let _ = window.add_event_listener_with_callback("keydown", callback.as_ref().unchecked_ref());
            callback.forget();
        }
    });

    view! {
        {move || {
            if !ctx.booted.get() {
                return view! { <BootScreen/> }.into_any();
            }
            if let Some(message) = ctx.boot_error.get() {
                return view! { <BootErrorScreen message/> }.into_any();
            }
            view! { <Shell/> }.into_any()
        }}
    }
}

#[component]
fn Shell() -> impl IntoView {
    view! {
        <div class="app">
            <Rail/>
            <ThreadView/>
            <Instrument/>
        </div>
        <ModalHost/>
        <DropOverlay/>
        <NoticeView/>
    }
}

#[component]
fn BootScreen() -> impl IntoView {
    view! {
        <div class="boot-screen">
            <div class="boot-inner">
                <div class="boot-brand">
                    <BrandMark size=32/>
                    <span class="wordmark">"nitrogen"</span>
                </div>
                <p class="boot-line">"Opening your local data folder…"</p>
                <p class="boot-hint">"No account. No telemetry."</p>
            </div>
        </div>
    }
}

#[component]
fn BootErrorScreen(#[prop(into)] message: String) -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    view! {
        <div class="boot-screen">
            <div class="boot-inner boot-error">
                <div class="boot-brand">
                    <BrandMark size=32/>
                    <span class="wordmark">"nitrogen"</span>
                </div>
                <p class="boot-title">"Nitrogen could not open its local state."</p>
                <p class="form-error">{message}</p>
                <p class="boot-hint">"The data folder must be writable. Fix the problem above, then try again."</p>
                <div class="modal-actions boot-actions">
                    <button class="btn btn-primary" on:click=move |_| boot(ctx)>"Try again"</button>
                </div>
            </div>
        </div>
    }
}

#[component]
fn DropOverlay() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    move || {
        ctx.dragging.get().then(|| {
            view! {
                <div class="drop-overlay" aria-hidden="true">
                    <div class="drop-frame">
                        <Icon name="import" size=30/>
                        <div class="drop-title">"Drop to import a local model"</div>
                        <div class="drop-sub">"GGUF or safetensors. It runs in-process with candle."</div>
                    </div>
                </div>
            }
        })
    }
}

#[component]
fn NoticeView() -> impl IntoView {
    let ctx = expect_context::<AppCtx>();
    move || {
        ctx.notice.get().map(|message| {
            view! {
                <div class="notice" role="status" aria-live="polite">
                    <Icon name="warning" size=14/>
                    <span>{message}</span>
                    <button class="notice-close" aria-label="Dismiss notice" on:click=move |_| ctx.notice.set(None)>
                        <Icon name="close" size=12/>
                    </button>
                </div>
            }
        })
    }
}
