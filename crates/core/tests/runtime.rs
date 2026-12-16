mod common;

use std::time::Duration;

use common::{collect_events, MockProvider};
use nitrogen_core::types::{ChatMessage, ChatRequest, Role, Sampling, StreamEvent, Target};
use nitrogen_core::Nitrogen;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn request(text: &str) -> ChatRequest {
    ChatRequest {
        messages: vec![ChatMessage::new(Role::User, text)],
        sampling: Sampling::default(),
        tools: Vec::new(),
    }
}

#[tokio::test]
async fn auto_route_fails_over_and_reports_the_serving_provider() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(
        dir.path().to_path_buf(),
        vec![
            MockProvider::failing("first", "First Route", "first-model"),
            MockProvider::ok("second", "Second Route", "second-model"),
        ],
    )
    .unwrap();
    let (tx, rx) = mpsc::channel(32);
    nitrogen
        .stream_chat(&Target::Auto, request("Ping"), tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    let metas: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Meta { provider, .. } => Some(provider.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(metas, vec!["first", "second"]);
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "second-model via Second Route: Ping");
    let done = events.iter().find_map(|e| match e {
        e @ StreamEvent::Done { .. } => Some(e),
        _ => None,
    });
    assert!(matches!(done, Some(StreamEvent::Done { provider, .. }) if provider == "second"));
}

#[tokio::test]
async fn auto_route_reports_every_failed_attempt_and_suggests_local() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(
        dir.path().to_path_buf(),
        vec![
            MockProvider::failing("first", "First Route", "first-model"),
            MockProvider::failing("second", "Second Route", "second-model"),
        ],
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel(32);
    let err = nitrogen
        .stream_chat(&Target::Auto, request("Ping"), tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.can_run_local);
    assert_eq!(err.attempts.len(), 2);
    assert!(err.message.contains("First Route"));
    assert!(err.message.contains("Second Route"));
    assert!(err.message.contains("rate-limited"));
    assert_eq!(err.kind, nitrogen_core::FailureKind::Busy);
}

#[tokio::test]
async fn partial_output_is_not_silently_retried_on_another_provider() {
    let dir = tempfile::tempdir().unwrap();
    let partial = std::sync::Arc::new(MockProvider {
        id: "partial",
        name: "Partial Route",
        model: "partial-model",
        mode: common::MockMode::FailAfterPartial,
    });
    let nitrogen = Nitrogen::with_providers(
        dir.path().to_path_buf(),
        vec![partial, MockProvider::ok("second", "Second Route", "second-model")],
    )
    .unwrap();
    let (tx, rx) = mpsc::channel(32);
    let err = nitrogen
        .stream_chat(&Target::Auto, request("Ping"), tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.message.contains("stopped after partial output"));
    assert_eq!(err.attempts.len(), 1);
    let events = collect_events(rx).await;
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "partial ");
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::Meta { provider, .. } if provider == "second")));
}

#[tokio::test]
async fn cancel_stops_a_slow_generation() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(
        dir.path().to_path_buf(),
        vec![MockProvider::slow("slow", "Slow Route", "slow-model")],
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let cancel_task = cancel.clone();
    let task = tokio::spawn(async move {
        nitrogen
            .stream_chat(&Target::Auto, request("Ping"), tx, cancel_task)
            .await
    });
    let first = loop {
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
        if matches!(event, StreamEvent::Delta { .. }) {
            break event;
        }
    };
    assert!(matches!(first, StreamEvent::Delta { text } if text == "one "));
    cancel.cancel();
    let err = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap_err();
    assert_eq!(err.kind, nitrogen_core::FailureKind::Cancelled);
    assert!(!err.can_run_local);
}

#[tokio::test]
async fn empty_prompt_is_rejected_before_any_provider_call() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(dir.path().to_path_buf(), vec![]).unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let req = ChatRequest { messages: vec![ChatMessage::new(Role::User, "   ")], sampling: Sampling::default(), tools: Vec::new() };
    let err = nitrogen
        .stream_chat(&Target::Auto, req, tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.kind, nitrogen_core::FailureKind::InvalidInput);
}

#[tokio::test]
async fn unknown_provider_returns_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(dir.path().to_path_buf(), vec![]).unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let err = nitrogen
        .stream_chat(
            &Target::Cloud { provider: "missing".into(), model: "m".into() },
            request("Ping"),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, nitrogen_core::FailureKind::InvalidInput);
    assert!(err.message.contains("Unknown provider"));
}
