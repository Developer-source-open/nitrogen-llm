use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use nitrogen_types::{
    title_from_prompt, Catalog, Chat, ChatError, ChatMessage, CloudMatch, FailureKind, Role, Sampling, Settings, StreamEvent, Target, ThemePref,
};
use serde_json::json;

use crate::api::{
    Bootstrap, ChatSummaryDto, DropEventDto, EndpointStatus, ImportResult, ModelEntry, PollResult, SettingsResult, StreamStart,
};
use crate::bridge::{self, call};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LivePhase {
    Idle,
    Connecting,
    Waiting,
    Queued,
    Preparing,
    Downloading,
    LoadingModel,
    Streaming,
    Done,
    Stopped,
    Failed,
}

impl LivePhase {
    pub fn label(self) -> &'static str {
        match self {
            LivePhase::Idle => "idle",
            LivePhase::Connecting => "connecting",
            LivePhase::Waiting => "waiting for route",
            LivePhase::Queued => "queued",
            LivePhase::Preparing => "preparing local model",
            LivePhase::Downloading => "downloading weights",
            LivePhase::LoadingModel => "loading into memory",
            LivePhase::Streaming => "streaming",
            LivePhase::Done => "complete",
            LivePhase::Stopped => "stopped",
            LivePhase::Failed => "failed",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            LivePhase::Connecting
                | LivePhase::Waiting
                | LivePhase::Queued
                | LivePhase::Preparing
                | LivePhase::Downloading
                | LivePhase::LoadingModel
                | LivePhase::Streaming
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modal {
    None,
    Palette,
    Models,
    Import,
    Providers,
    Settings,
    Agent,
    Workforce,
    Skills,
    Integrations,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveToolStep {
    pub name: String,
    pub output: String,
    pub ok: bool,
}

#[derive(Clone, Debug)]
pub struct Live {
    pub chat_id: Option<String>,
    pub provider: String,
    pub provider_name: String,
    pub model: String,
    pub phase: LivePhase,
    pub queue_position: Option<u32>,
    pub queue_eta: Option<u32>,
    pub status_message: Option<String>,
    pub progress: Option<f32>,
    pub started_ms: f64,
    pub first_token_ms: Option<u64>,
    pub chars: usize,
    pub tokens_est: u32,
    pub tokens_final: Option<u32>,
    pub tokens_estimated_final: bool,
    pub tps_final: Option<f64>,
    pub latency_ms: Option<u64>,
    pub finish_reason: Option<String>,
    pub error: Option<ChatError>,
    pub cancelled: bool,
    pub save_error: Option<String>,
    pub tool_steps: Vec<LiveToolStep>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            chat_id: None,
            provider: String::new(),
            provider_name: String::new(),
            model: String::new(),
            phase: LivePhase::Idle,
            queue_position: None,
            queue_eta: None,
            status_message: None,
            progress: None,
            started_ms: 0.0,
            first_token_ms: None,
            chars: 0,
            tokens_est: 0,
            tokens_final: None,
            tokens_estimated_final: false,
            tps_final: None,
            latency_ms: None,
            finish_reason: None,
            error: None,
            cancelled: false,
            save_error: None,
            tool_steps: Vec::new(),
        }
    }
}

impl Live {
    /// Tokens reported for the current turn: final value once known, otherwise a live character-based estimate.
    pub fn token_count(&self) -> Option<u32> {
        if let Some(final_tokens) = self.tokens_final {
            return Some(final_tokens);
        }
        if self.chars > 0 {
            return Some((self.chars as u32).div_ceil(4));
        }
        None
    }

    pub fn tokens_are_estimated(&self) -> bool {
        if self.tokens_final.is_some() {
            self.tokens_estimated_final
        } else {
            self.chars > 0
        }
    }

    pub fn live_tps(&self, now_ms: f64) -> Option<f64> {
        if self.phase == LivePhase::Streaming {
            let first = self.first_token_ms?;
            let elapsed_ms = (now_ms - self.started_ms).max(0.0) - first as f64;
            if elapsed_ms > 150.0 {
                let tokens = self.token_count()? as f64;
                return Some(tokens / (elapsed_ms / 1000.0));
            }
            return None;
        }
        self.tps_final
    }

    pub fn elapsed_ms(&self, now_ms: f64) -> Option<u64> {
        if self.phase == LivePhase::Idle || self.started_ms <= 0.0 {
            return None;
        }
        self.latency_ms.or_else(|| {
            if self.phase.is_active() {
                Some((now_ms - self.started_ms).max(0.0).round() as u64)
            } else {
                None
            }
        })
    }
}

#[derive(Clone, Copy)]
pub struct AppCtx {
    pub settings: RwSignal<Settings>,
    pub chats: RwSignal<Vec<ChatSummaryDto>>,
    pub active_chat: RwSignal<Chat>,
    pub catalog: RwSignal<Option<Catalog>>,
    pub catalog_loading: RwSignal<bool>,
    pub catalog_error: RwSignal<Option<String>>,
    pub local_models: RwSignal<Vec<ModelEntry>>,
    pub endpoint: RwSignal<EndpointStatus>,
    pub device_name: RwSignal<String>,
    pub data_dir: RwSignal<String>,
    pub version: RwSignal<String>,
    pub platform: RwSignal<String>,
    pub booted: RwSignal<bool>,
    pub boot_error: RwSignal<Option<String>>,
    pub live: RwSignal<Live>,
    pub streaming: RwSignal<bool>,
    pub cancel_requested: RwSignal<bool>,
    pub pending_local: RwSignal<bool>,
    pub run_id: RwSignal<Option<String>>,
    pub cursor: RwSignal<u64>,
    pub tick: RwSignal<u64>,
    pub now_ms: RwSignal<f64>,
    pub input: RwSignal<String>,
    pub modal: RwSignal<Modal>,
    pub dragging: RwSignal<bool>,
    pub save_seq: RwSignal<u64>,
    pub deleting: RwSignal<Option<String>>,
    pub deleting_model: RwSignal<Option<String>>,
    /// Cloud route per imported model id: `Some(route)` = route exists now, `None` = checked with
    /// no route now, absent = not checked yet.
    pub imported_routes: RwSignal<HashMap<String, Option<CloudMatch>>>,
    pub imported_checking: RwSignal<Option<String>>,
    pub imported_routes_seq: RwSignal<u64>,
    pub models_query: RwSignal<String>,
    pub notice: RwSignal<Option<String>>,
    pub notice_seq: RwSignal<u64>,
    pub import_name: RwSignal<String>,
    pub import_source: RwSignal<String>,
    pub import_tokenizer: RwSignal<String>,
    pub import_busy: RwSignal<bool>,
    pub import_error: RwSignal<Option<String>>,
    pub import_dropped_count: RwSignal<usize>,
    pub is_mac: RwSignal<bool>,
}

impl AppCtx {
    pub fn new() -> Self {
        let now = Chat {
            id: String::new(),
            title: "New session".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
            messages: Vec::new(),
        };
        Self {
            settings: RwSignal::new(Settings::default()),
            chats: RwSignal::new(Vec::new()),
            active_chat: RwSignal::new(now),
            catalog: RwSignal::new(None),
            catalog_loading: RwSignal::new(false),
            catalog_error: RwSignal::new(None),
            local_models: RwSignal::new(Vec::new()),
            endpoint: RwSignal::new(EndpointStatus::default()),
            device_name: RwSignal::new("candle (CPU)".to_string()),
            data_dir: RwSignal::new(String::new()),
            version: RwSignal::new(String::new()),
            platform: RwSignal::new(String::new()),
            booted: RwSignal::new(false),
            boot_error: RwSignal::new(None),
            live: RwSignal::new(Live::default()),
            streaming: RwSignal::new(false),
            cancel_requested: RwSignal::new(false),
            pending_local: RwSignal::new(false),
            run_id: RwSignal::new(None),
            cursor: RwSignal::new(0),
            tick: RwSignal::new(0),
            now_ms: RwSignal::new(bridge::now_ms()),
            input: RwSignal::new(String::new()),
            modal: RwSignal::new(Modal::None),
            dragging: RwSignal::new(false),
            save_seq: RwSignal::new(0),
            deleting: RwSignal::new(None),
            deleting_model: RwSignal::new(None),
            imported_routes: RwSignal::new(HashMap::new()),
            imported_checking: RwSignal::new(None),
            imported_routes_seq: RwSignal::new(0),
            models_query: RwSignal::new(String::new()),
            notice: RwSignal::new(None),
            notice_seq: RwSignal::new(0),
            import_name: RwSignal::new(String::new()),
            import_source: RwSignal::new(String::new()),
            import_tokenizer: RwSignal::new(String::new()),
            import_busy: RwSignal::new(false),
            import_error: RwSignal::new(None),
            import_dropped_count: RwSignal::new(0),
            is_mac: RwSignal::new(bridge::is_mac()),
        }
    }

    pub fn target_label(&self) -> String {
        let target = self.settings.get().target;
        target_display(&target, self.catalog.get().as_ref(), &self.local_models.get())
    }
}

pub fn target_display(target: &Target, catalog: Option<&Catalog>, locals: &[ModelEntry]) -> String {
    match target {
        Target::Auto => "Auto route".to_string(),
        Target::Cloud { provider, model } => {
            let provider_name = catalog
                .and_then(|c| c.providers.iter().find(|p| &p.id == provider).map(|p| p.name.clone()))
                .unwrap_or_else(|| provider.clone());
            format!("{provider_name} · {model}")
        }
        Target::Local { model } => locals
            .iter()
            .find(|m| &m.id == model)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| {
                if model == "builtin" {
                    "SmolLM2 135M Instruct".to_string()
                } else {
                    model.clone()
                }
            }),
    }
}

pub fn provider_label(ctx: AppCtx, provider_id: &str) -> String {
    ctx.catalog
        .get_untracked()
        .and_then(|c| c.providers.iter().find(|p| p.id == provider_id).map(|p| p.name.clone()))
        .unwrap_or_else(|| provider_id.to_string())
}

pub fn show_notice(ctx: AppCtx, message: impl Into<String>) {
    let message = message.into();
    let id = ctx.notice_seq.get_untracked() + 1;
    ctx.notice_seq.set(id);
    ctx.notice.set(Some(message));
    spawn_local(async move {
        bridge::sleep(4500).await;
        if ctx.notice_seq.get_untracked() == id {
            ctx.notice.set(None);
        }
    });
}

pub fn focus_composer_later(ctx: AppCtx) {
    let _ = ctx;
    spawn_local(async {
        bridge::sleep(40).await;
        bridge::focus_by_id("composer");
    });
}

pub fn apply_theme(ctx: AppCtx) {
    let mode = match ctx.settings.get_untracked().theme {
        ThemePref::System => "system",
        ThemePref::Light => "light",
        ThemePref::Dark => "dark",
    };
    bridge::set_theme_attr(mode);
}

pub fn set_theme(ctx: AppCtx, theme: ThemePref) {
    ctx.settings.update(|s| s.theme = theme);
    apply_theme(ctx);
    persist_settings(ctx);
}

pub fn cycle_theme(ctx: AppCtx) {
    let next = match ctx.settings.get_untracked().theme {
        ThemePref::System => ThemePref::Light,
        ThemePref::Light => ThemePref::Dark,
        ThemePref::Dark => ThemePref::System,
    };
    set_theme(ctx, next);
}

pub fn persist_settings(ctx: AppCtx) {
    let seq = ctx.save_seq.get_untracked() + 1;
    ctx.save_seq.set(seq);
    let snapshot = ctx.settings.get_untracked();
    spawn_local(async move {
        bridge::sleep(360).await;
        if ctx.save_seq.get_untracked() != seq {
            return;
        }
        match call::<SettingsResult>("save_settings", json!({ "settings": snapshot })).await {
            Ok(result) => {
                if ctx.save_seq.get_untracked() == seq {
                    ctx.endpoint.set(result.endpoint);
                    if ctx.settings.get_untracked() == snapshot {
                        ctx.settings.set(result.settings);
                    }
                }
            }
            Err(err) => show_notice(ctx, format!("Settings were not saved: {err}")),
        }
    });
}

pub fn save_settings_now(ctx: AppCtx) {
    let seq = ctx.save_seq.get_untracked() + 1;
    ctx.save_seq.set(seq);
    let snapshot = ctx.settings.get_untracked();
    spawn_local(async move {
        match call::<SettingsResult>("save_settings", json!({ "settings": snapshot })).await {
            Ok(result) => {
                if ctx.save_seq.get_untracked() == seq {
                    ctx.endpoint.set(result.endpoint);
                    if ctx.settings.get_untracked() == snapshot {
                        ctx.settings.set(result.settings);
                    }
                }
            }
            Err(err) => show_notice(ctx, format!("Settings were not saved: {err}")),
        }
    });
}

pub fn refresh_chat_list(ctx: AppCtx) {
    spawn_local(async move {
        if let Ok(chats) = call::<Vec<ChatSummaryDto>>("list_chats", json!({})).await {
            ctx.chats.set(chats);
        }
    });
}

pub fn refresh_catalog(ctx: AppCtx) {
    ctx.catalog_loading.set(true);
    ctx.catalog_error.set(None);
    spawn_local(async move {
        match call::<Catalog>("refresh_catalog", json!({})).await {
            Ok(catalog) => {
                ctx.catalog.set(Some(catalog));
                ctx.catalog_error.set(None);
                refresh_imported_routes(ctx);
            }
            Err(err) => ctx.catalog_error.set(Some(err)),
        }
        ctx.catalog_loading.set(false);
    });
}

pub fn boot(ctx: AppCtx) {
    ctx.booted.set(false);
    ctx.boot_error.set(None);
    spawn_local(async move {
        match call::<Bootstrap>("bootstrap", json!({})).await {
            Ok(boot) => {
                ctx.settings.set(boot.settings.clone());
                ctx.chats.set(boot.chats.clone());
                ctx.local_models.set(boot.local_models);
                ctx.device_name.set(boot.device_name);
                ctx.data_dir.set(boot.data_dir);
                ctx.version.set(boot.version);
                ctx.platform.set(boot.platform);
                ctx.endpoint.set(boot.endpoint);
                apply_theme(ctx);
                let mut opened = false;
                if let Some(id) = boot.settings.last_chat_id.clone() {
                    if let Ok(chat) = call::<Chat>("load_chat", json!({ "id": id })).await {
                        ctx.active_chat.set(chat);
                        opened = true;
                    }
                }
                if !opened {
                    if let Ok(chat) = call::<Chat>("new_chat", json!({})).await {
                        ctx.active_chat.set(chat);
                    }
                }
                ctx.booted.set(true);
                refresh_catalog(ctx);
                refresh_chat_list(ctx);
                focus_composer_later(ctx);
            }
            Err(err) => {
                ctx.boot_error.set(Some(err));
                ctx.booted.set(true);
            }
        }
    });
}

pub fn open_chat(ctx: AppCtx, id: String) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before switching sessions.");
        return;
    }
    spawn_local(async move {
        match call::<Chat>("load_chat", json!({ "id": id })).await {
            Ok(chat) => {
                ctx.active_chat.set(chat);
                ctx.deleting.set(None);
                ctx.input.set(String::new());
                ctx.modal.set(Modal::None);
                ctx.settings.update(|s| s.last_chat_id = Some(id));
                persist_settings(ctx);
                focus_composer_later(ctx);
            }
            Err(err) => show_notice(ctx, format!("Could not open that session: {err}")),
        }
    });
}

pub fn new_thread(ctx: AppCtx) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before starting another session.");
        return;
    }
    spawn_local(async move {
        match call::<Chat>("new_chat", json!({})).await {
            Ok(chat) => {
                ctx.active_chat.set(chat);
                ctx.input.set(String::new());
                ctx.deleting.set(None);
                ctx.modal.set(Modal::None);
                ctx.live.set(Live::default());
                ctx.settings.update(|s| s.last_chat_id = None);
                persist_settings(ctx);
                focus_composer_later(ctx);
            }
            Err(err) => show_notice(ctx, format!("Could not start a new session: {err}")),
        }
    });
}

pub fn delete_thread(ctx: AppCtx, id: String) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before deleting a session.");
        return;
    }
    let active_id = ctx.active_chat.get_untracked().id;
    spawn_local(async move {
        match call::<Vec<ChatSummaryDto>>("delete_chat", json!({ "id": id })).await {
            Ok(chats) => {
                ctx.chats.set(chats);
                ctx.deleting.set(None);
                if active_id == id {
                    new_thread(ctx);
                }
            }
            Err(err) => show_notice(ctx, format!("Session was not deleted: {err}")),
        }
    });
}

pub fn set_target(ctx: AppCtx, target: Target) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before switching models.");
        return;
    }
    ctx.imported_checking.set(None);
    ctx.settings.update(|s| {
        s.target = target;
        s.agent_enabled = true;
    });
    ctx.modal.set(Modal::None);
    persist_settings(ctx);
    if ctx.modal.get_untracked() == Modal::None {
        focus_composer_later(ctx);
    }
}

/// Open the models list. A search query pre-fills the box, so matching rows (for example a just
/// imported model under "Your models") move to the top of the list.
pub fn open_models(ctx: AppCtx, query: Option<String>) {
    ctx.models_query.set(query.unwrap_or_default());
    ctx.modal.set(Modal::Models);
}

/// (local active, cloud active) for one imported model row.
pub fn imported_mode_state(target: &Target, routes: &HashMap<String, Option<CloudMatch>>, id: &str) -> (bool, bool) {
    let local = matches!(target, Target::Local { model } if model == id);
    let cloud = routes
        .get(id)
        .and_then(|route| route.as_ref())
        .is_some_and(|m| matches!(target, Target::Cloud { provider, model } if provider == &m.provider && model == &m.model));
    (local, cloud)
}

/// Re-check the cloud route for every imported model. A route is `Some` when Nitrogen Cloud can
/// route the model now (a pool host shares it, or a hosted model has its name), `None` when it was
/// checked with no route, and an absent id was not checked yet.
pub fn refresh_imported_routes(ctx: AppCtx) {
    let imported: Vec<String> = ctx
        .local_models
        .get_untracked()
        .into_iter()
        .filter(|m| !m.builtin)
        .map(|m| m.id)
        .collect();
    // A newer refresh or a click-time check bumps the sequence and wins over this pass, so a slow
    // prefetch reply never overwrites a fresher route in the map.
    let seq = ctx.imported_routes_seq.get_untracked().wrapping_add(1);
    ctx.imported_routes_seq.set(seq);
    spawn_local(async move {
        for id in imported {
            if ctx.imported_routes_seq.get_untracked() != seq {
                break;
            }
            if let Ok(route) = call::<Option<CloudMatch>>("cloud_match", json!({ "id": id })).await {
                if ctx.imported_routes_seq.get_untracked() != seq {
                    break;
                }
                ctx.imported_routes.update(|map| {
                    map.insert(id, route);
                });
            }
        }
    });
}

/// Pick an imported model for cloud chat. The route is resolved again at click time so a pool host
/// that just came online is used. The model file is never uploaded.
pub fn pick_imported_cloud(ctx: AppCtx, id: String, name: String) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before switching models.");
        return;
    }
    if ctx.imported_checking.get_untracked().as_deref() == Some(id.as_str()) {
        return;
    }
    ctx.imported_checking.set(Some(id.clone()));
    spawn_local(async move {
        let result = call::<Option<CloudMatch>>("cloud_match", json!({ "id": id.clone() })).await;
        // A later pick (Local, or another model) clears the pending check; never override it.
        if ctx.imported_checking.get_untracked().as_deref() != Some(id.as_str()) {
            return;
        }
        ctx.imported_checking.set(None);
        match result {
            Ok(Some(m)) => {
                ctx.imported_routes_seq.update(|s| *s = s.wrapping_add(1));
                ctx.imported_routes.update(|map| {
                    map.insert(id, Some(m.clone()));
                });
                set_target(ctx, Target::Cloud { provider: m.provider.clone(), model: m.model.clone() });
                show_notice(ctx, format!("Using “{name}” in the cloud on {} ({}).", m.provider_name, m.model));
            }
            Ok(None) => {
                ctx.imported_routes_seq.update(|s| *s = s.wrapping_add(1));
                ctx.imported_routes.update(|map| {
                    map.insert(id, None);
                });
                show_notice(ctx, format!("No cloud route now for “{name}”. Share it from a pool host, or use it locally."));
            }
            Err(err) => show_notice(ctx, format!("Could not check the cloud route for “{name}”: {err}")),
        }
    });
}

/// Pick an imported model for local chat with the in-process candle engine.
pub fn pick_imported_local(ctx: AppCtx, id: String, name: String) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before switching models.");
        return;
    }
    set_target(ctx, Target::Local { model: id });
    show_notice(ctx, format!("Using “{name}” locally on this machine."));
}

fn target_wire(ctx: AppCtx, target: &Target) -> (&'static str, String, String) {
    match target {
        Target::Auto => ("auto", "Auto route".to_string(), "Nitrogen Cloud".to_string()),
        Target::Cloud { provider, model } => {
            let name = provider_label(ctx, provider);
            ("cloud", name, model.clone())
        }
        Target::Local { model } => {
            let name = ctx
                .local_models
                .get_untracked()
                .iter()
                .find(|m| &m.id == model)
                .map(|m| m.name.clone())
                .unwrap_or_else(|| model.clone());
            ("local", "Local · candle".to_string(), name)
        }
    }
}

fn fresh_live(ctx: AppCtx, chat_id: &str, target: &Target) -> Live {
    let (provider, provider_name, model) = target_wire(ctx, target);
    Live {
        chat_id: Some(chat_id.to_string()),
        provider: provider.to_string(),
        provider_name,
        model,
        phase: LivePhase::Connecting,
        started_ms: bridge::now_ms(),
        ..Live::default()
    }
}

pub fn send_message(ctx: AppCtx) {
    if ctx.streaming.get_untracked() {
        return;
    }
    let text = ctx.input.get_untracked().trim().to_string();
    if text.is_empty() {
        return;
    }
    let mut chat = ctx.active_chat.get_untracked();
    if chat.id.is_empty() {
        show_notice(ctx, "Sessions are not ready yet. Wait for the app to finish opening.");
        return;
    }
    let was_empty = chat.messages.iter().all(|m| m.role != Role::User);
    chat.messages.push(ChatMessage::new(Role::User, text.clone()));
    if was_empty || chat.title.trim().is_empty() || chat.title == "New session" {
        chat.title = title_from_prompt(&text);
    }
    ctx.input.set(String::new());
    ctx.active_chat.set(chat.clone());
    let settings = ctx.settings.get_untracked();
    begin_generation(ctx, chat, settings.target, settings.sampling);
}

fn begin_generation(ctx: AppCtx, chat: Chat, target: Target, sampling: Sampling) {
    // Agent mode is always on for cloud targets; local targets run plain chat.
    let agent = !target.is_local();
    ctx.pending_local.set(false);
    ctx.cancel_requested.set(false);
    ctx.live.set(fresh_live(ctx, &chat.id, &target));
    ctx.streaming.set(true);
    ctx.run_id.set(None);
    ctx.cursor.set(0);
    ctx.now_ms.set(bridge::now_ms());
    spawn_local(async move {
        match call::<StreamStart>("stream_start", json!({ "chat": chat, "target": target, "sampling": sampling, "agent": agent })).await {
            Ok(start) => {
                let mut display = start.chat.clone();
                display.messages.push(ChatMessage::new(Role::Assistant, ""));
                ctx.active_chat.set(display);
                ctx.run_id.set(Some(start.run_id.clone()));
                ctx.cursor.set(0);
                ctx.settings.update(|s| s.last_chat_id = Some(start.chat.id.clone()));
                persist_settings(ctx);
                refresh_chat_list(ctx);
                poll_loop(ctx, start.run_id).await;
            }
            Err(err) => {
                ctx.streaming.set(false);
                ctx.run_id.set(None);
                ctx.live.update(|l| {
                    l.phase = LivePhase::Failed;
                    l.queue_position = None;
                    l.error = Some(ChatError {
                        kind: FailureKind::ProviderError,
                        message: err,
                        attempts: Vec::new(),
                        can_run_local: false,
                    });
                });
            }
        }
    });
}

async fn poll_loop(ctx: AppCtx, run_id: String) {
    let mut cursor = 0u64;
    loop {
        bridge::sleep(70).await;
        if ctx.run_id.get_untracked().as_deref() != Some(run_id.as_str()) {
            break;
        }
        let now = bridge::now_ms();
        ctx.now_ms.set(now);
        ctx.tick.update(|t| *t += 1);
        let poll = match call::<PollResult>("stream_poll", json!({ "run_id": run_id, "after": cursor })).await {
            Ok(poll) => poll,
            Err(err) => {
                ctx.streaming.set(false);
                ctx.run_id.set(None);
                strip_empty_assistant_ui(ctx);
                ctx.live.update(|l| {
                    l.phase = LivePhase::Failed;
                    l.queue_position = None;
                    l.error = Some(ChatError {
                        kind: FailureKind::ProviderError,
                        message: err,
                        attempts: Vec::new(),
                        can_run_local: false,
                    });
                });
                break;
            }
        };
        cursor = poll.next;
        ctx.cursor.set(cursor);
        let mut deltas = String::new();
        for event in &poll.events {
            match event {
                StreamEvent::Meta { provider, provider_name, model } => {
                    ctx.live.update(|l| {
                        l.provider = provider.clone();
                        l.provider_name = provider_name.clone();
                        l.model = model.clone();
                        if l.phase == LivePhase::Connecting {
                            l.phase = LivePhase::Waiting;
                        }
                    });
                }
                StreamEvent::Queue { position, eta_secs } => {
                    ctx.live.update(|l| {
                        if *position > 0 {
                            l.queue_position = Some(*position);
                            l.queue_eta = *eta_secs;
                            l.phase = LivePhase::Queued;
                        } else {
                            l.queue_position = None;
                            l.queue_eta = None;
                            if l.phase == LivePhase::Queued || l.phase == LivePhase::Connecting {
                                l.phase = LivePhase::Waiting;
                            }
                        }
                    });
                }
                StreamEvent::Status { stage, message, progress } => {
                    let phase = match stage.as_str() {
                        "prepare" => LivePhase::Preparing,
                        "download" => LivePhase::Downloading,
                        "load" => LivePhase::LoadingModel,
                        _ => LivePhase::Waiting,
                    };
                    ctx.live.update(|l| {
                        l.phase = phase;
                        l.status_message = Some(message.clone());
                        l.progress = *progress;
                    });
                }
                StreamEvent::Delta { text } => {
                    deltas.push_str(text);
                    let elapsed = (now - ctx.live.get_untracked().started_ms).max(0.0).round() as u64;
                    ctx.live.update(|l| {
                        if l.first_token_ms.is_none() {
                            l.first_token_ms = Some(elapsed);
                        }
                        l.phase = LivePhase::Streaming;
                        l.queue_position = None;
                        l.queue_eta = None;
                        l.status_message = None;
                        l.progress = None;
                        l.chars += text.chars().count();
                        l.tokens_est = (l.chars as u32).div_ceil(4);
                    });
                }
                StreamEvent::Tool { name, output, ok, .. } => {
                    ctx.live.update(|l| {
                        l.tool_steps.push(LiveToolStep { name: name.clone(), output: output.clone(), ok: *ok });
                        l.status_message = Some(format!("Running {name}…"));
                    });
                }
                StreamEvent::ToolCalls { .. } => {}
                StreamEvent::Done { provider, provider_name, model, finish_reason, usage, output_tokens_est } => {
                    ctx.live.update(|l| {
                        l.provider = provider.clone();
                        l.provider_name = provider_name.clone();
                        l.model = model.clone();
                        l.finish_reason = finish_reason.clone();
                        let final_tokens = usage.and_then(|u| u.completion_tokens).unwrap_or(*output_tokens_est);
                        l.tokens_final = Some(final_tokens);
                        l.tokens_estimated_final = usage.and_then(|u| u.completion_tokens).is_none();
                    });
                }
            }
        }
        if !deltas.is_empty() {
            ctx.active_chat.update(|chat| {
                if let Some(last) = chat.messages.last_mut() {
                    if last.role == Role::Assistant {
                        last.content.push_str(&deltas);
                    }
                }
            });
        }
        if poll.finished {
            finish_from_poll(ctx, poll);
            break;
        }
    }
}

fn strip_empty_assistant_ui(ctx: AppCtx) {
    ctx.active_chat.update(|chat| {
        if let Some(last) = chat.messages.last() {
            if last.role == Role::Assistant && last.content.is_empty() && last.meta.is_none() {
                chat.messages.pop();
            }
        }
    });
}

fn finish_from_poll(ctx: AppCtx, poll: PollResult) {
    let cancelled = poll.cancelled;
    let error = poll.error.clone();
    let final_meta = poll.final_meta.clone();
    ctx.live.update(|l| {
        l.phase = if cancelled {
            LivePhase::Stopped
        } else if error.is_some() {
            LivePhase::Failed
        } else {
            LivePhase::Done
        };
        l.error = error.clone();
        l.cancelled = cancelled;
        l.latency_ms = poll.latency_ms;
        l.first_token_ms = poll.first_token_ms;
        l.queue_position = None;
        l.queue_eta = None;
        l.status_message = None;
        l.progress = None;
        l.save_error = poll.save_error.clone();
        if let Some(meta) = &final_meta {
            l.tokens_final = meta.tokens;
            l.tokens_estimated_final = meta.tokens_estimated;
            l.tps_final = meta.tokens_per_sec;
            l.finish_reason = meta.finish_reason.clone();
            if !meta.provider_name.is_empty() {
                l.provider = meta.provider.clone();
                l.provider_name = meta.provider_name.clone();
                l.model = meta.model.clone();
            }
        }
    });
    if let Some(chat) = poll.saved_chat.clone() {
        ctx.active_chat.set(chat);
    } else {
        strip_empty_assistant_ui(ctx);
    }
    ctx.streaming.set(false);
    ctx.run_id.set(None);
    ctx.cancel_requested.set(false);
    refresh_chat_list(ctx);
    if let Some(err) = poll.save_error.clone() {
        show_notice(ctx, err);
    }
    let go_local = ctx.pending_local.get_untracked() && cancelled;
    ctx.pending_local.set(false);
    focus_composer_later(ctx);
    if go_local {
        run_local_instead(ctx);
    }
}

pub fn cancel_stream(ctx: AppCtx) {
    if !ctx.streaming.get_untracked() {
        return;
    }
    ctx.cancel_requested.set(true);
    if let Some(run_id) = ctx.run_id.get_untracked() {
        spawn_local(async move {
            let _ = call::<()>("stream_cancel", json!({ "run_id": run_id })).await;
        });
    }
}

pub fn switch_to_local(ctx: AppCtx) {
    if ctx.streaming.get_untracked() {
        ctx.pending_local.set(true);
        cancel_stream(ctx);
    } else {
        run_local_instead(ctx);
    }
}

pub fn run_local_instead(ctx: AppCtx) {
    if ctx.streaming.get_untracked() {
        ctx.pending_local.set(true);
        return;
    }
    let chat = strip_trailing_assistant(ctx.active_chat.get_untracked());
    let ends_with_user = chat.messages.last().map(|m| m.role == Role::User && !m.content.trim().is_empty()).unwrap_or(false);
    if !ends_with_user {
        show_notice(ctx, "Send a message before running the local fallback.");
        return;
    }
    let target = Target::Local { model: "builtin".to_string() };
    let sampling = ctx.settings.get_untracked().sampling;
    ctx.settings.update(|s| {
        s.target = target.clone();
    });
    ctx.active_chat.set(chat.clone());
    persist_settings(ctx);
    begin_generation(ctx, chat, target, sampling);
}

pub fn retry_generation(ctx: AppCtx) {
    if ctx.streaming.get_untracked() {
        return;
    }
    let chat = strip_trailing_assistant(ctx.active_chat.get_untracked());
    let ends_with_user = chat.messages.last().map(|m| m.role == Role::User && !m.content.trim().is_empty()).unwrap_or(false);
    if !ends_with_user {
        show_notice(ctx, "There is no prompt to retry. Write a message first.");
        return;
    }
    let settings = ctx.settings.get_untracked();
    ctx.active_chat.set(chat.clone());
    begin_generation(ctx, chat, settings.target, settings.sampling);
}

pub fn dismiss_error(ctx: AppCtx) {
    ctx.live.update(|l| {
        l.error = None;
        if l.phase == LivePhase::Failed {
            l.phase = LivePhase::Idle;
        }
    });
}

pub fn strip_trailing_assistant(mut chat: Chat) -> Chat {
    while matches!(chat.messages.last(), Some(m) if m.role == Role::Assistant) {
        chat.messages.pop();
    }
    chat
}

pub fn open_import(ctx: AppCtx, path: Option<String>, dropped_count: usize) {
    ctx.import_name.set(String::new());
    ctx.import_source.set(String::new());
    ctx.import_tokenizer.set(String::new());
    ctx.import_busy.set(false);
    ctx.import_error.set(None);
    ctx.import_dropped_count.set(dropped_count);
    if let Some(path) = path {
        ctx.import_source.set(path.clone());
        ctx.import_name.set(suggest_model_name(&path));
    }
    ctx.modal.set(Modal::Import);
    spawn_local(async move {
        bridge::sleep(40).await;
        bridge::focus_by_id(if ctx.import_source.get_untracked().is_empty() { "import-source" } else { "import-name" });
    });
}

pub fn open_import_with_repo(ctx: AppCtx, repo: &str) {
    open_import(ctx, Some(repo.to_string()), 0);
    ctx.import_tokenizer.set(String::new());
    spawn_local(async {
        bridge::sleep(40).await;
        bridge::focus_by_id("import-tokenizer");
    });
}

pub fn suggest_model_name(source: &str) -> String {
    let trimmed = source.trim().trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let lower = last.to_ascii_lowercase();
    for ext in [".gguf", ".safetensors"] {
        if lower.ends_with(ext) {
            return last[..last.len() - ext.len()].to_string();
        }
    }
    last.to_string()
}

pub fn apply_import_result(ctx: AppCtx, result: ImportResult, force_local: bool) {
    let id = result.model.id.clone();
    let name = result.model.name.clone();
    ctx.local_models.set(result.local_models);
    if force_local {
        refresh_imported_routes(ctx);
        ctx.settings.update(|s| {
            s.target = Target::Local { model: id };
        });
        show_notice(ctx, format!("Using “{name}” locally. Weights download on the first local message."));
        ctx.modal.set(Modal::None);
        persist_settings(ctx);
        focus_composer_later(ctx);
        return;
    }
    // The model joins the models list like any other model; its row has Cloud and Local buttons.
    ctx.imported_routes.update(|map| {
        map.remove(&id);
    });
    refresh_imported_routes(ctx);
    show_notice(ctx, format!("Added “{name}” to the models list. Pick Cloud or Local."));
    open_models(ctx, Some(name.clone()));
}

pub fn delete_local_model(ctx: AppCtx, id: String) {
    if ctx.streaming.get_untracked() {
        show_notice(ctx, "Stop the reply before removing a local model.");
        return;
    }
    spawn_local(async move {
        match call::<Vec<ModelEntry>>("delete_local_model", json!({ "id": id })).await {
            Ok(models) => {
                ctx.local_models.set(models);
                let selected = matches!(&ctx.settings.get_untracked().target, Target::Local { model } if model == &id);
                if selected {
                    ctx.settings.update(|s| s.target = Target::Local { model: "builtin".to_string() });
                }
                ctx.imported_routes.update(|map| {
                    map.remove(&id);
                });
                ctx.deleting_model.set(None);
                show_notice(ctx, "Removed the local model and its cached weights.");
            }
            Err(err) => {
                ctx.deleting_model.set(None);
                show_notice(ctx, format!("Model was not removed: {err}"));
            }
        }
    });
}

pub fn set_endpoint_enabled(ctx: AppCtx, enabled: bool) {
    ctx.settings.update(|s| s.endpoint_enabled = enabled);
    ctx.endpoint.update(|e| {
        e.enabled = enabled;
        e.error = None;
        if enabled {
            e.running = false;
            e.url = None;
        }
    });
    save_settings_now(ctx);
}

pub fn set_endpoint_port(ctx: AppCtx, port: u16) {
    if port < 1024 {
        show_notice(ctx, "Choose a port between 1024 and 65535.");
        return;
    }
    ctx.settings.update(|s| s.endpoint_port = port);
    save_settings_now(ctx);
}

pub fn handle_drop_event(ctx: AppCtx, event: DropEventDto) {
    match event {
        DropEventDto::Enter { .. } | DropEventDto::Over => ctx.dragging.set(true),
        DropEventDto::Leave => ctx.dragging.set(false),
        DropEventDto::Drop { paths } => {
            ctx.dragging.set(false);
            if ctx.streaming.get_untracked() {
                show_notice(ctx, "Stop the reply before importing a model.");
                return;
            }
            let supported = |path: &str| {
                let lower = path.to_ascii_lowercase();
                lower.ends_with(".gguf") || lower.ends_with(".safetensors")
            };
            let first = paths.iter().find(|p| supported(p)).or_else(|| paths.first()).cloned();
            if let Some(path) = first {
                open_import(ctx, Some(path), paths.len());
            }
        }
    }
}

pub fn format_bytes(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) if b >= 1_073_741_824 => format!("{:.2} GB", b as f64 / 1_073_741_824.0),
        Some(b) if b >= 1_048_576 => format!("{:.0} MB", b as f64 / 1_048_576.0),
        Some(b) if b >= 1024 => format!("{:.0} KB", b as f64 / 1024.0),
        Some(b) => format!("{b} B"),
        None => "size unknown".to_string(),
    }
}

pub fn format_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1000.0)
    }
}

pub fn format_tps(tps: f64) -> String {
    format!("{:.1} tok/s", tps)
}

pub fn format_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.0}k", n as f64 / 1000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

pub fn short_date(iso: &str) -> String {
    iso.get(0..10).unwrap_or("").to_string()
}

pub fn short_datetime(iso: &str) -> String {
    match (iso.get(0..10), iso.get(11..16)) {
        (Some(date), Some(time)) => format!("{date} {time} UTC"),
        (Some(date), None) => date.to_string(),
        _ => iso.to_string(),
    }
}

pub fn mod_key_hint(ctx: AppCtx, key: &str) -> String {
    if ctx.is_mac.get_untracked() { format!("⌘{key}") } else { format!("Ctrl+{key}") }
}

pub fn message_count_label(count: usize) -> String {
    if count == 1 { "1 message".to_string() } else { format!("{count} messages") }
}

// Helpers used by view components for reactive display.
pub fn active_live(ctx: AppCtx) -> Option<Live> {
    let live = ctx.live.get();
    let chat_id = ctx.active_chat.get().id;
    if live.chat_id.as_deref() == Some(chat_id.as_str()) {
        Some(live)
    } else {
        None
    }
}

#[allow(dead_code)]
pub fn short_title(title: &str, max: usize) -> String {
    if title.chars().count() <= max {
        title.to_string()
    } else {
        let mut out: String = title.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
