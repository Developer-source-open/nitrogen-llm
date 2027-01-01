use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nitrogen_core::agent::AgentOptions;
use nitrogen_core::composio::{
    allowed_connect_url, ComposioClient, ComposioStatus, ComposioToolkit, ConnectLink,
};
use nitrogen_core::openai_server::{self, ServerHandle};
use nitrogen_core::registry::ModelEntry;
use nitrogen_core::types::{
    now_iso, title_from_prompt, Catalog, Chat, ChatError, ChatMessage, ChatRequest, CloudMatch, FailureKind,
    HfResolution, HfSearchPage, MessageMeta, Role, Sampling, Settings, Skill, StreamEvent, Target,
};
use nitrogen_core::Nitrogen;
use serde::Serialize;
use tauri::{Manager, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct AppState {
    nitrogen: Arc<Nitrogen>,
    settings: Arc<Mutex<Settings>>,
    run: Arc<Mutex<Option<RunState>>>,
    server: Arc<tokio::sync::Mutex<Option<ServerHandle>>>,
    drops: Arc<Mutex<Vec<DropEventDto>>>,
}

struct RunState {
    id: String,
    chat_id: String,
    events: Vec<StreamEvent>,
    finished: bool,
    error: Option<ChatError>,
    cancelled: bool,
    cancel: CancellationToken,
    first_token_ms: Option<u64>,
    latency_ms: Option<u64>,
    final_meta: Option<MessageMeta>,
    saved_chat: Option<Chat>,
    save_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatSummaryDto {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
}

impl From<Chat> for ChatSummaryDto {
    fn from(chat: Chat) -> Self {
        Self {
            id: chat.id,
            title: chat.title,
            created_at: chat.created_at,
            updated_at: chat.updated_at,
            message_count: chat.messages.len(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EndpointStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub url: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bootstrap {
    pub settings: Settings,
    pub chats: Vec<ChatSummaryDto>,
    pub local_models: Vec<ModelEntry>,
    pub device_name: String,
    pub data_dir: String,
    pub version: String,
    pub platform: String,
    pub endpoint: EndpointStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsResult {
    pub settings: Settings,
    pub endpoint: EndpointStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub model: ModelEntry,
    pub local_models: Vec<ModelEntry>,
}

/// Provider status for the UI. The API key never crosses this boundary.
#[derive(Debug, Clone, Serialize)]
pub struct ImportedProviderDto {
    pub preset: String,
    pub name: String,
    pub has_key: bool,
}

fn imported_provider_dtos(nitrogen: &Nitrogen) -> Vec<ImportedProviderDto> {
    nitrogen
        .imported_providers()
        .into_iter()
        .map(|provider| ImportedProviderDto {
            preset: provider.preset,
            name: provider.name,
            has_key: !provider.api_key.is_empty(),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamStart {
    pub run_id: String,
    pub chat: Chat,
}

#[derive(Debug, Clone, Serialize)]
pub struct PollResult {
    pub run_id: String,
    pub chat_id: String,
    pub events: Vec<StreamEvent>,
    pub next: u64,
    pub finished: bool,
    pub error: Option<ChatError>,
    pub cancelled: bool,
    pub saved_chat: Option<Chat>,
    pub final_meta: Option<MessageMeta>,
    pub latency_ms: Option<u64>,
    pub first_token_ms: Option<u64>,
    pub save_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DropEventDto {
    Enter { paths: Vec<String> },
    Over,
    Drop { paths: Vec<String> },
    Leave,
}

fn chat_summaries(nitrogen: &Nitrogen) -> Vec<ChatSummaryDto> {
    nitrogen.store().list_chats().into_iter().map(ChatSummaryDto::from).collect()
}

async fn apply_endpoint(state: &AppState, enabled: bool, port: u16) -> EndpointStatus {
    let port = if port < 1024 { 11435 } else { port };
    let mut guard = state.server.lock().await;
    if !enabled {
        if let Some(handle) = guard.take() {
            handle.shutdown().await;
        }
        return EndpointStatus { enabled: false, running: false, port, url: None, error: None };
    }
    if let Some(existing) = guard.as_ref() {
        if existing.addr.port() == port {
            return EndpointStatus {
                enabled: true,
                running: true,
                port,
                url: Some(format!("http://127.0.0.1:{port}/v1")),
                error: None,
            };
        }
        if let Some(handle) = guard.take() {
            handle.shutdown().await;
        }
    }
    match openai_server::bind(SocketAddr::from(([127, 0, 0, 1], port)), state.nitrogen.clone()).await {
        Ok(handle) => {
            let addr = handle.addr;
            *guard = Some(handle);
            EndpointStatus {
                enabled: true,
                running: true,
                port: addr.port(),
                url: Some(format!("http://127.0.0.1:{}/v1", addr.port())),
                error: None,
            }
        }
        Err(err) => EndpointStatus {
            enabled: true,
            running: false,
            port,
            url: None,
            error: Some(err.to_string()),
        },
    }
}

#[tauri::command]
async fn bootstrap(state: State<'_, AppState>) -> Result<Bootstrap, String> {
    let state = state.inner().clone();
    let settings = state.settings.lock().unwrap().clone();
    let endpoint = apply_endpoint(&state, settings.endpoint_enabled, settings.endpoint_port).await;
    let nitrogen = state.nitrogen.clone();
    Ok(Bootstrap {
        settings,
        chats: chat_summaries(&nitrogen),
        local_models: nitrogen.local_models().await,
        device_name: nitrogen.device_name().to_string(),
        data_dir: nitrogen.store().root().to_string_lossy().to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        endpoint,
    })
}

#[tauri::command]
fn new_chat() -> Chat {
    Chat::new("New session")
}

#[tauri::command]
fn list_chats(state: State<'_, AppState>) -> Vec<ChatSummaryDto> {
    chat_summaries(&state.nitrogen)
}

#[tauri::command(rename_all = "snake_case")]
fn load_chat(state: State<'_, AppState>, id: String) -> Result<Chat, String> {
    state.nitrogen.store().load_chat(&id).map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn delete_chat(state: State<'_, AppState>, id: String) -> Result<Vec<ChatSummaryDto>, String> {
    {
        let run = state.run.lock().unwrap();
        if let Some(run) = run.as_ref() {
            if !run.finished && run.chat_id == id {
                return Err("A reply is still streaming. Stop it before deleting this session.".to_string());
            }
        }
    }
    state.nitrogen.store().delete_chat(&id).map_err(|e| e.to_string())?;
    let mut settings = state.settings.lock().unwrap().clone();
    if settings.last_chat_id.as_deref() == Some(id.as_str()) {
        settings.last_chat_id = None;
        if let Ok(saved) = state.nitrogen.store().save_settings(&settings) {
            *state.settings.lock().unwrap() = saved;
        }
    }
    Ok(chat_summaries(&state.nitrogen))
}

#[tauri::command]
async fn refresh_catalog(state: State<'_, AppState>) -> Result<Catalog, String> {
    Ok(state.nitrogen.catalog().await)
}

#[tauri::command]
async fn local_models(state: State<'_, AppState>) -> Result<Vec<ModelEntry>, String> {
    Ok(state.nitrogen.local_models().await)
}

/// The cloud route for a registered model: the repo id for a Hugging Face import, a hosted or
/// pool model with the same name for a local file, or None when Nitrogen Cloud has no route.
#[tauri::command(rename_all = "snake_case")]
async fn cloud_match(state: State<'_, AppState>, id: String) -> Result<Option<CloudMatch>, String> {
    Ok(state.nitrogen.cloud_match_for_model(&id).await)
}

#[tauri::command]
fn list_imported_providers(state: State<'_, AppState>) -> Vec<ImportedProviderDto> {
    imported_provider_dtos(&state.nitrogen)
}

#[tauri::command(rename_all = "snake_case")]
async fn import_provider(
    state: State<'_, AppState>,
    preset: String,
    api_key: String,
) -> Result<Vec<ImportedProviderDto>, String> {
    let state = state.inner().clone();
    state
        .nitrogen
        .import_provider(&preset, &api_key)
        .await
        .map_err(|e| e.to_string())?;
    Ok(imported_provider_dtos(&state.nitrogen))
}

#[tauri::command(rename_all = "snake_case")]
fn remove_imported_provider(state: State<'_, AppState>, preset: String) -> Result<Vec<ImportedProviderDto>, String> {
    let state = state.inner().clone();
    state.nitrogen.remove_imported_provider(&preset).map_err(|e| e.to_string())?;
    // If a model from this provider was selected, fall back to Auto route.
    let clean = preset.trim().to_ascii_lowercase();
    let prefix = format!("imported:{clean}:");
    let mut settings = state.settings.lock().unwrap().clone();
    if let Target::Cloud { model, .. } = &settings.target {
        if model.starts_with(&prefix) {
            settings.target = Target::Auto;
            if let Ok(saved) = state.nitrogen.store().save_settings(&settings) {
                *state.settings.lock().unwrap() = saved;
            }
        }
    }
    Ok(imported_provider_dtos(&state.nitrogen))
}

#[tauri::command(rename_all = "snake_case")]
async fn hf_search(
    state: State<'_, AppState>,
    query: String,
    gguf_only: bool,
    limit: Option<usize>,
    cursor: Option<String>,
) -> Result<HfSearchPage, String> {
    state
        .nitrogen
        .hf_search(&query, gguf_only, limit.unwrap_or(100), cursor.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn hf_inspect(state: State<'_, AppState>, repo_id: String) -> Result<HfResolution, String> {
    state.nitrogen.hf_resolve(&repo_id).await.map_err(|e| e.to_string())
}

fn local_mode_required(target: &Target) -> Result<(), String> {
    if target.is_local() {
        Ok(())
    } else {
        Err("Hugging Face local runs are available only in Local mode. Choose a local model from the model list first.".to_string())
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn hf_run_local(state: State<'_, AppState>, repo_id: String) -> Result<ImportResult, String> {
    let target = state.settings.lock().unwrap().target.clone();
    local_mode_required(&target)?;
    let model = state.nitrogen.register_hf_local(&repo_id).await.map_err(|e| e.to_string())?;
    let local_models = state.nitrogen.local_models().await;
    Ok(ImportResult { model, local_models })
}

#[tauri::command(rename_all = "snake_case")]
async fn import_model(
    state: State<'_, AppState>,
    name: String,
    source: String,
    tokenizer: Option<String>,
) -> Result<ImportResult, String> {
    let tokenizer = tokenizer.and_then(|t| {
        let trimmed = t.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });
    let model = state
        .nitrogen
        .import_model(&name, &source, tokenizer.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    let local_models = state.nitrogen.local_models().await;
    Ok(ImportResult { model, local_models })
}

#[tauri::command(rename_all = "snake_case")]
async fn delete_local_model(state: State<'_, AppState>, id: String) -> Result<Vec<ModelEntry>, String> {
    state.nitrogen.delete_local_model(&id).await.map_err(|e| e.to_string())?;
    let local_models = state.nitrogen.local_models().await;
    // If the deleted model was the selected target, fall back to the built-in local model.
    let mut changed = None;
    {
        let settings = state.settings.lock().unwrap();
        if let Target::Local { model } = &settings.target {
            if model == &id {
                let mut next = settings.clone();
                next.target = Target::Local { model: "builtin".to_string() };
                changed = Some(next);
            }
        }
    }
    if let Some(next) = changed {
        if let Ok(saved) = state.nitrogen.store().save_settings(&next) {
            *state.settings.lock().unwrap() = saved;
        }
    }
    Ok(local_models)
}

#[tauri::command(rename_all = "snake_case")]
async fn save_settings(state: State<'_, AppState>, settings: Settings) -> Result<SettingsResult, String> {
    let state = state.inner().clone();
    let clean = settings.sanitized();
    let endpoint = apply_endpoint(&state, clean.endpoint_enabled, clean.endpoint_port).await;
    let saved = state.nitrogen.store().save_settings(&clean).map_err(|e| e.to_string())?;
    *state.settings.lock().unwrap() = saved.clone();
    Ok(SettingsResult { settings: saved, endpoint })
}

#[tauri::command(rename_all = "snake_case")]
async fn stream_start(
    state: State<'_, AppState>,
    chat: Chat,
    target: Target,
    sampling: Sampling,
    agent: Option<bool>,
) -> Result<StreamStart, String> {
    let state = state.inner().clone();
    let live_settings = state.settings.lock().unwrap().clone();
    // Agent mode is always on. Local targets run plain chat because the local engine has no tools.
    let agent_on = agent.unwrap_or(live_settings.agent_enabled) && !target.is_local();
    {
        let run = state.run.lock().unwrap();
        if let Some(run) = run.as_ref() {
            if !run.finished {
                return Err("A reply is still streaming. Stop it before sending another message.".to_string());
            }
        }
    }
    let Some(last) = chat.messages.last() else {
        return Err("Write a message before sending.".to_string());
    };
    if last.role != Role::User || last.content.trim().is_empty() {
        return Err("Write a message before sending.".to_string());
    }

    let mut clean = chat;
    if clean.title.trim().is_empty() || clean.title == "New session" {
        let first_user = clean
            .messages
            .iter()
            .find(|m| m.role == Role::User)
            .map(|m| m.content.as_str())
            .unwrap_or("");
        clean.title = title_from_prompt(first_user);
    }
    clean.updated_at = now_iso();
    let saved_initial = state.nitrogen.store().save_chat(&clean).map_err(|e| e.to_string())?;
    let mut sampling = sampling.clamped();
    // The desktop app never sends an output token cap; cloud models use their own limit.
    sampling.max_tokens = 0;
    let request = ChatRequest { messages: saved_initial.messages.clone(), sampling, tools: Vec::new() };
    let agent_options = if agent_on {
        let skills = state.nitrogen.store().enabled_skills(&live_settings.enabled_skills);
        let composio = if live_settings.composio_enabled && !live_settings.composio_toolkits.is_empty() {
            match (state.nitrogen.store().load_composio_key(), state.nitrogen.store().composio_user_id()) {
                (Some(key), Ok(user_id)) => match ComposioClient::new(key, user_id) {
                    Ok(client) => Some(Arc::new(client)),
                    Err(err) => {
                        tracing::warn!("Composio client could not start: {err}");
                        None
                    }
                },
                (None, _) => None,
                (_, Err(err)) => {
                    tracing::warn!("Composio user id could not be read: {err}");
                    None
                }
            }
        } else {
            None
        };
        Some(AgentOptions {
            workspace: live_settings.agent_workspace.clone().map(PathBuf::from),
            mode: live_settings.agent_mode,
            roles: live_settings.workforce_roles.clone(),
            allow_writes: live_settings.agent_allow_writes,
            allow_external_actions: live_settings.agent_allow_external_actions,
            denied_root: Some(state.nitrogen.store().root().to_path_buf()),
            skills,
            composio,
            composio_toolkits: live_settings.composio_toolkits.clone(),
        })
    } else {
        None
    };
    let buffered = agent_options.is_some();

    let run_id = format!("run-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let cancel = CancellationToken::new();
    let started = Instant::now();
    {
        let mut run = state.run.lock().unwrap();
        *run = Some(RunState {
            id: run_id.clone(),
            chat_id: saved_initial.id.clone(),
            events: Vec::new(),
            finished: false,
            error: None,
            cancelled: false,
            cancel: cancel.clone(),
            first_token_ms: None,
            latency_ms: None,
            final_meta: None,
            saved_chat: None,
            save_error: None,
        });
    }

    let run_shared = state.run.clone();
    let nitrogen = state.nitrogen.clone();
    let run_id_task = run_id.clone();
    let chat_user = saved_initial.clone();
    let cancel_task = cancel.clone();
    let target_is_local = target.is_local();
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::channel::<StreamEvent>(128);
        let gen_nitrogen = nitrogen.clone();
        let gen_cancel = cancel_task.clone();
        let gen_handle = tokio::spawn(async move {
            match agent_options {
                Some(options) => gen_nitrogen.stream_agent(&target, request, options, tx, gen_cancel).await,
                None => gen_nitrogen.stream_chat(&target, request, tx, gen_cancel).await,
            }
        });

        let mut first_token_ms: Option<u64> = None;
        while let Some(event) = rx.recv().await {
            if first_token_ms.is_none() && matches!(event, StreamEvent::Delta { .. }) {
                first_token_ms = Some(started.elapsed().as_millis() as u64);
            }
            let mut run = run_shared.lock().unwrap();
            if let Some(active) = run.as_mut() {
                if active.id == run_id_task {
                    active.events.push(event);
                }
            }
        }
        let outcome: Result<(), ChatError> = match gen_handle.await {
            Ok(result) => result,
            Err(err) => Err(ChatError {
                kind: FailureKind::ProviderError,
                message: format!("The generation task ended unexpectedly: {err}"),
                attempts: Vec::new(),
                can_run_local: !target_is_local,
            }),
        };
        finalize_run(run_shared, &run_id_task, &nitrogen, &chat_user, &cancel_task, started, first_token_ms, buffered, outcome);
    });

    Ok(StreamStart { run_id, chat: saved_initial })
}

#[allow(clippy::too_many_arguments)]
fn finalize_run(
    run_shared: Arc<Mutex<Option<RunState>>>,
    run_id: &str,
    nitrogen: &Nitrogen,
    chat_user: &Chat,
    cancel: &CancellationToken,
    started: Instant,
    first_token_ms: Option<u64>,
    buffered: bool,
    outcome: Result<(), ChatError>,
) {
    let events = {
        let run = run_shared.lock().unwrap();
        run.as_ref().filter(|r| r.id == run_id).map(|r| r.events.clone()).unwrap_or_default()
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let cancelled = cancel.is_cancelled()
        || matches!(&outcome, Err(err) if err.kind == FailureKind::Cancelled);
    let mut provider = String::new();
    let mut provider_name = String::new();
    let mut model = String::new();
    let mut queue_position = None;
    let mut content = String::new();
    let mut tool_steps: Vec<String> = Vec::new();
    let mut done: Option<(String, String, String, Option<String>, Option<u32>, u32)> = None;
    for event in &events {
        match event {
            StreamEvent::Meta { provider: p, provider_name: pn, model: m } => {
                provider = p.clone();
                provider_name = pn.clone();
                model = m.clone();
            }
            StreamEvent::Queue { position, .. } => {
                queue_position = if *position > 0 { Some(*position) } else { None };
            }
            StreamEvent::Delta { text } => content.push_str(text),
            StreamEvent::Done {
                provider: p,
                provider_name: pn,
                model: m,
                finish_reason,
                usage,
                output_tokens_est,
            } => {
                provider = p.clone();
                provider_name = pn.clone();
                model = m.clone();
                done = Some((
                    p.clone(),
                    pn.clone(),
                    m.clone(),
                    finish_reason.clone(),
                    usage.and_then(|u| u.completion_tokens),
                    *output_tokens_est,
                ));
            }
            StreamEvent::Tool { name, output, .. } => {
                tool_steps.push(format!("{name}: {output}"));
            }
            StreamEvent::Status { .. } | StreamEvent::ToolCalls { .. } => {}
        }
    }
    if let Some((p, pn, m, _, _, _)) = &done {
        provider = p.clone();
        provider_name = pn.clone();
        model = m.clone();
    }
    let (finish_reason, usage_tokens, est_tokens, tokens_estimated) = match &done {
        Some((_, _, _, finish, usage_tokens, est)) => (
            finish.clone().unwrap_or_else(|| "stop".to_string()),
            *usage_tokens,
            *est,
            usage_tokens.is_none(),
        ),
        None => {
            let finish = if cancelled {
                "stopped".to_string()
            } else if outcome.is_err() {
                "incomplete".to_string()
            } else {
                "stop".to_string()
            };
            (finish, None, 0, true)
        }
    };
    let tokens = usage_tokens.unwrap_or_else(|| {
        if est_tokens > 0 {
            est_tokens
        } else {
            (content.chars().count() as u32).div_ceil(4)
        }
    });
    // Agent rounds buffer their text until the round ends, so the first Delta arrives at the end
    // of the run. Report no first-token time and measure speed over the whole run instead.
    let reported_first_token_ms = if buffered { None } else { first_token_ms };
    let generation_ms = if buffered {
        latency_ms.max(1)
    } else {
        latency_ms.saturating_sub(first_token_ms.unwrap_or(0)).max(1)
    };
    // Reasoning models report reasoning tokens in completion_tokens before any visible
    // text; use the visible-text estimate for the visible-phase speed when it is much
    // smaller than the provider count.
    let visible_est = (content.chars().count() as u32).div_ceil(4);
    let rate_tokens = if !tokens_estimated && visible_est > 0 && visible_est.saturating_mul(2) < tokens {
        visible_est
    } else {
        tokens
    };
    let tokens_per_sec = if rate_tokens > 0 {
        Some((rate_tokens as f64) / (generation_ms as f64 / 1000.0))
    } else {
        None
    };
    let has_meta = !provider.is_empty() || !model.is_empty();
    let meta = if has_meta {
        Some(MessageMeta {
            provider,
            provider_name,
            model,
            queue_position,
            first_token_ms: reported_first_token_ms,
            tokens_per_sec,
            tokens: Some(tokens),
            tokens_estimated,
            latency_ms: Some(latency_ms),
            finish_reason: Some(finish_reason.clone()),
            tool_steps,
        })
    } else {
        None
    };

    let mut saved = chat_user.clone();
    if !content.is_empty() || outcome.is_ok() {
        saved.messages.push(ChatMessage { role: Role::Assistant, content, meta: meta.clone(), tool_calls: Vec::new(), tool_call_id: None });
    }
    let (saved_chat, save_error) = match nitrogen.store().save_chat(&saved) {
        Ok(chat) => (Some(chat), None),
        Err(err) => (Some(saved), Some(format!("Reply finished, but saving the session failed: {err}"))),
    };
    let error = if cancelled { None } else { outcome.err() };
    let mut run = run_shared.lock().unwrap();
    if let Some(active) = run.as_mut() {
        if active.id == run_id {
            active.finished = true;
            active.error = error;
            active.cancelled = cancelled;
            active.first_token_ms = reported_first_token_ms;
            active.latency_ms = Some(latency_ms);
            active.final_meta = meta;
            active.saved_chat = saved_chat;
            active.save_error = save_error;
        }
    }
}

#[tauri::command(rename_all = "snake_case")]
fn stream_poll(state: State<'_, AppState>, run_id: String, after: u64) -> Result<PollResult, String> {
    let run = state.run.lock().unwrap();
    let Some(run) = run.as_ref().filter(|r| r.id == run_id) else {
        return Err("That stream is no longer available.".to_string());
    };
    let start = (after as usize).min(run.events.len());
    Ok(PollResult {
        run_id: run.id.clone(),
        chat_id: run.chat_id.clone(),
        events: run.events[start..].to_vec(),
        next: run.events.len() as u64,
        finished: run.finished,
        error: run.error.clone(),
        cancelled: run.cancelled,
        saved_chat: run.saved_chat.clone(),
        final_meta: run.final_meta.clone(),
        latency_ms: run.latency_ms,
        first_token_ms: run.first_token_ms,
        save_error: run.save_error.clone(),
    })
}

#[tauri::command(rename_all = "snake_case")]
fn stream_cancel(state: State<'_, AppState>, run_id: String) -> Result<(), String> {
    let run = state.run.lock().unwrap();
    let Some(run) = run.as_ref().filter(|r| r.id == run_id) else {
        return Err("No active stream to stop.".to_string());
    };
    if run.finished {
        return Err("That reply already finished.".to_string());
    }
    run.cancel.cancel();
    Ok(())
}

#[tauri::command]
fn take_drop_events(state: State<'_, AppState>) -> Vec<DropEventDto> {
    std::mem::take(&mut *state.drops.lock().unwrap())
}

// ---------------------------------------------------------------- Skills

#[tauri::command]
fn list_skills(state: State<'_, AppState>) -> Vec<Skill> {
    state.nitrogen.store().list_skills()
}

#[tauri::command(rename_all = "snake_case")]
fn save_skill(
    state: State<'_, AppState>,
    name: String,
    description: String,
    instructions: String,
) -> Result<Vec<Skill>, String> {
    state
        .nitrogen
        .store()
        .save_skill(&name, &description, &instructions)
        .map_err(|e| e.to_string())?;
    Ok(state.nitrogen.store().list_skills())
}

#[tauri::command(rename_all = "snake_case")]
fn delete_skill(state: State<'_, AppState>, id: String) -> Result<Vec<Skill>, String> {
    state.nitrogen.store().delete_skill(&id).map_err(|e| e.to_string())?;
    let mut settings = state.settings.lock().unwrap().clone();
    if settings.enabled_skills.iter().any(|skill| skill == &id) {
        settings.enabled_skills.retain(|skill| skill != &id);
        if let Ok(saved) = state.nitrogen.store().save_settings(&settings) {
            *state.settings.lock().unwrap() = saved;
        }
    }
    Ok(state.nitrogen.store().list_skills())
}

// ---------------------------------------------------------------- Composio integrations

fn composio_client(state: &AppState) -> Result<ComposioClient, String> {
    let key = state
        .nitrogen
        .store()
        .load_composio_key()
        .ok_or_else(|| "Add your Composio API key in Integrations first.".to_string())?;
    let user_id = state.nitrogen.store().composio_user_id().map_err(|e| e.to_string())?;
    ComposioClient::new(key, user_id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn composio_status(state: State<'_, AppState>) -> Result<ComposioStatus, String> {
    let Some(key) = state.nitrogen.store().load_composio_key() else {
        return Ok(ComposioStatus { has_key: false, accounts: Vec::new(), error: None });
    };
    let user_id = match state.nitrogen.store().composio_user_id() {
        Ok(id) => id,
        Err(err) => {
            return Ok(ComposioStatus { has_key: true, accounts: Vec::new(), error: Some(err.to_string()) });
        }
    };
    match ComposioClient::new(key, user_id) {
        Ok(client) => Ok(client.status().await),
        Err(err) => Ok(ComposioStatus { has_key: true, accounts: Vec::new(), error: Some(err.to_string()) }),
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn save_composio_key(state: State<'_, AppState>, key: String) -> Result<ComposioStatus, String> {
    let state = state.inner().clone();
    let clean = key.trim().to_string();
    let user_id = state.nitrogen.store().composio_user_id().map_err(|e| e.to_string())?;
    let client = ComposioClient::new(clean.clone(), user_id).map_err(|e| e.to_string())?;
    client.verify().await.map_err(|e| e.to_string())?;
    state.nitrogen.store().save_composio_key(&clean).map_err(|e| e.to_string())?;
    let mut settings = state.settings.lock().unwrap().clone();
    settings.composio_enabled = true;
    match state.nitrogen.store().save_settings(&settings) {
        Ok(saved) => {
            *state.settings.lock().unwrap() = saved;
            Ok(client.status().await)
        }
        Err(err) => {
            *state.settings.lock().unwrap() = settings;
            Err(err.to_string())
        }
    }
}

#[tauri::command]
async fn clear_composio_key(state: State<'_, AppState>) -> Result<ComposioStatus, String> {
    let state = state.inner().clone();
    state.nitrogen.store().clear_composio_key().map_err(|e| e.to_string())?;
    let mut settings = state.settings.lock().unwrap().clone();
    settings.composio_enabled = false;
    match state.nitrogen.store().save_settings(&settings) {
        Ok(saved) => {
            *state.settings.lock().unwrap() = saved;
            Ok(ComposioStatus { has_key: false, accounts: Vec::new(), error: None })
        }
        Err(err) => {
            *state.settings.lock().unwrap() = settings;
            Err(err.to_string())
        }
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn composio_toolkits(state: State<'_, AppState>, query: Option<String>) -> Result<Vec<ComposioToolkit>, String> {
    let client = composio_client(&state)?;
    client.toolkits(query.as_deref().unwrap_or("")).await.map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn composio_connect(state: State<'_, AppState>, toolkit: String) -> Result<ConnectLink, String> {
    let client = composio_client(&state)?;
    client.connect_link(&toolkit).await.map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn open_connect_link(url: String) -> Result<(), String> {
    if !allowed_connect_url(&url) {
        return Err("Only https://*.composio.dev connect links can be opened from Nitrogen.".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        return Command::new("open")
            .arg(&url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open the browser: {e}"));
    }
    #[cfg(target_os = "windows")]
    {
        return Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open the browser: {e}"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        return Command::new("xdg-open")
            .arg(&url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open the browser: {e}"));
    }
    #[allow(unreachable_code)]
    Err("Opening a browser is not supported on this platform.".to_string())
}

pub fn run() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("nitrogen_core=info,nitrogen_app=info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let builder = tauri::Builder::default()
        .setup(|app| {
            let nitrogen = Nitrogen::from_os().map_err(|e| format!("Nitrogen could not open its data folder: {e}"))?;
            let settings = nitrogen.store().load_settings();
            let state = AppState {
                nitrogen: Arc::new(nitrogen),
                settings: Arc::new(Mutex::new(settings)),
                run: Arc::new(Mutex::new(None)),
                server: Arc::new(tokio::sync::Mutex::new(None)),
                drops: Arc::new(Mutex::new(Vec::new())),
            };
            app.manage(state);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // While the local endpoint (pool host) is on, closing the window only hides it:
                // the process must stay alive to answer /v1 requests. Quit with Cmd+Q or the app menu.
                let state = window.app_handle().state::<AppState>();
                let endpoint_on = state.settings.lock().unwrap().endpoint_enabled;
                if endpoint_on {
                    api.prevent_close();
                    let _ = window.hide();
                }
                return;
            }
            if let tauri::WindowEvent::DragDrop(drop) = event {
                let state = window.app_handle().state::<AppState>();
                let mut queue = state.drops.lock().unwrap();
                match drop {
                    tauri::DragDropEvent::Enter { paths, .. } => {
                        queue.push(DropEventDto::Enter { paths: path_strings(paths) });
                    }
                    tauri::DragDropEvent::Over { .. } => {
                        if !matches!(queue.last(), Some(DropEventDto::Over)) {
                            queue.push(DropEventDto::Over);
                        }
                    }
                    tauri::DragDropEvent::Drop { paths, .. } => {
                        queue.push(DropEventDto::Drop { paths: path_strings(paths) });
                    }
                    tauri::DragDropEvent::Leave => queue.push(DropEventDto::Leave),
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            new_chat,
            list_chats,
            load_chat,
            delete_chat,
            refresh_catalog,
            local_models,
            cloud_match,
            list_imported_providers,
            import_provider,
            remove_imported_provider,
            hf_search,
            hf_inspect,
            hf_run_local,
            import_model,
            delete_local_model,
            save_settings,
            stream_start,
            stream_poll,
            stream_cancel,
            take_drop_events,
            list_skills,
            save_skill,
            delete_skill,
            composio_status,
            save_composio_key,
            clear_composio_key,
            composio_toolkits,
            composio_connect,
            open_connect_link
        ]);

    let app = builder
        .build(tauri::generate_context!())
        .expect("Nitrogen LLM could not start its window");
    #[cfg(target_os = "macos")]
    app.run(|app, event| {
        // Clicking the Dock icon while the window is hidden (endpoint on) brings it back.
        // RunEvent::Reopen only exists on macOS.
        if let tauri::RunEvent::Reopen { has_visible_windows: false, .. } = event {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    });
    #[cfg(not(target_os = "macos"))]
    app.run(|_, _| {});
}

fn path_strings(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.to_string_lossy().to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hf_local_run_requires_local_mode() {
        assert!(local_mode_required(&Target::Auto).is_err());
        assert!(local_mode_required(&Target::Cloud { provider: "nitrogen-cloud".into(), model: "m".into() }).is_err());
        assert!(local_mode_required(&Target::Local { model: "builtin".into() }).is_ok());
    }
}

