use std::fs;
use std::io::Write;

use nitrogen_core::registry::{
    base_model_from_tags, builtin_entry, select_gguf_file, validate_gguf_file, validate_safetensors_file, ModelFormat,
};
use nitrogen_core::types::{HfFileInfo, ChatMessage, ChatRequest, Role, Sampling, StreamEvent, Target};
use nitrogen_core::Nitrogen;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn write_safetensors(path: &std::path::Path, header: &str) {
    let mut file = fs::File::create(path).unwrap();
    file.write_all(&(header.len() as u64).to_le_bytes()).unwrap();
    file.write_all(header.as_bytes()).unwrap();
    file.write_all(&[0u8; 4]).unwrap();
}

#[test]
fn safetensors_validation_checks_header_and_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("model.safetensors");
    write_safetensors(&good, r#"{"w":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#);
    assert_eq!(validate_safetensors_file(&good).unwrap(), 1);

    let bad = dir.path().join("bad.safetensors");
    write_safetensors(&bad, r#"{"w":{"dtype":"F32","shape":[1],"data_offsets":[0,400]}}"#);
    assert!(validate_safetensors_file(&bad).is_err());

    let junk = dir.path().join("junk.safetensors");
    fs::write(&junk, b"not a safetensors file").unwrap();
    assert!(validate_safetensors_file(&junk).is_err());
}

#[test]
fn gguf_validation_rejects_non_gguf_and_empty_headers() {
    let dir = tempfile::tempdir().unwrap();
    let junk = dir.path().join("junk.gguf");
    fs::write(&junk, b"GGUF\x03\x00\x00\x00this is not really a gguf").unwrap();
    assert!(validate_gguf_file(&junk).is_err());
}

#[test]
fn gguf_file_choice_prefers_single_q4_k_m_and_skips_split_files() {
    let files = vec![
        HfFileInfo { path: "model-Q8_0.gguf".into(), size: Some(900) },
        HfFileInfo { path: "model-Q4_K_M.gguf".into(), size: Some(500) },
        HfFileInfo { path: "model-Q4_K_M-00001-of-00002.gguf".into(), size: Some(10) },
        HfFileInfo { path: "mmproj-model-f16.gguf".into(), size: Some(10) },
        HfFileInfo { path: "model-f16.gguf".into(), size: Some(2000) },
    ];
    let chosen = select_gguf_file(&files).unwrap();
    assert_eq!(chosen.path, "model-Q4_K_M.gguf");
}

#[test]
fn base_model_prefers_unquantized_source_repo() {
    let tags = vec![
        "gguf".to_string(),
        "base_model:quantized:HuggingFaceTB/SmolLM2-135M-Instruct".to_string(),
        "base_model:HuggingFaceTB/SmolLM2-135M-Instruct".to_string(),
    ];
    assert_eq!(base_model_from_tags(&tags).as_deref(), Some("HuggingFaceTB/SmolLM2-135M-Instruct"));
    assert!(base_model_from_tags(&["gguf".to_string()]).is_none());
}

#[tokio::test]
async fn local_import_validates_registers_and_persists_safetensors() {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let model = files.path().join("tiny.safetensors");
    write_safetensors(&model, r#"{"w":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#);
    fs::write(files.path().join("config.json"), r#"{"model_type":"gpt2"}"#).unwrap();
    fs::write(files.path().join("tokenizer.json"), r#"{"version":"1.0"}"#).unwrap();

    let nitrogen = Nitrogen::with_data_dir(data.path().to_path_buf()).unwrap();
    let err = nitrogen
        .import_model("Bad Arch", &model.to_string_lossy(), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Llama-architecture checkpoints only"));

    fs::write(files.path().join("config.json"), r#"{"model_type":"llama"}"#).unwrap();
    let entry = nitrogen
        .import_model("Tiny Local", &model.to_string_lossy(), None)
        .await
        .unwrap();
    assert_eq!(entry.format, ModelFormat::Safetensors);
    assert_eq!(entry.name, "Tiny Local");
    assert!(entry.runnable);
    let again = nitrogen
        .import_model("tiny local", &model.to_string_lossy(), None)
        .await
        .unwrap_err();
    assert!(again.to_string().contains("already exists"));

    let all = nitrogen.local_models().await;
    assert_eq!(all[0].id, "builtin");
    assert!(all.iter().any(|m| m.name == "Tiny Local"));

    // A fresh instance reads the registry from disk.
    let reopened = Nitrogen::with_data_dir(data.path().to_path_buf()).unwrap();
    assert!(reopened.local_models().await.iter().any(|m| m.name == "Tiny Local"));
    reopened.delete_local_model(&entry.id).await.unwrap();
    assert!(!reopened.local_models().await.iter().any(|m| m.name == "Tiny Local"));
}

#[tokio::test]
async fn importing_a_missing_path_reports_a_clear_error() {
    let data = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_data_dir(data.path().to_path_buf()).unwrap();
    let err = nitrogen
        .import_model("Whatever", "/definitely/not/here.gguf", None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not an existing local file or a Hugging Face repo id"));
    let entry = builtin_entry();
    assert_eq!(entry.id, "builtin");
    assert!(entry.builtin);
}

#[tokio::test]
#[ignore = "downloads ~105 MB built-in SmolLM2 weights from Hugging Face; run explicitly"]
async fn local_target_streams_after_weights_load() {
    // Run with: cargo test -p nitrogen-core --test import local_target_streams -- --ignored --nocapture
    let data = std::env::var("NITROGEN_TEST_DATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("nitrogen-core-smoke"));
    let nitrogen = Nitrogen::with_data_dir(data).unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let req = ChatRequest {
        messages: vec![ChatMessage::new(Role::User, "Reply with one short sentence about nitrogen.")],
        sampling: Sampling { temperature: 0.0, top_p: 0.9, max_tokens: 24 },
        tools: Vec::new(),
    };
    let task = tokio::spawn(async move {
        nitrogen.stream_chat(&Target::Local { model: "builtin".into() }, req, tx, CancellationToken::new()).await
    });
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Delta { text: delta } => text.push_str(&delta),
            StreamEvent::Done { usage, .. } => {
                assert!(usage.unwrap().completion_tokens.unwrap() > 0);
            }
            _ => {}
        }
    }
    let result = task.await.unwrap();
    println!("LOCAL BUILTIN REPLY: {text:?} (result: {result:?})");
    assert!(result.is_ok(), "local run failed: {result:?}");
    assert!(!text.trim().is_empty(), "local model returned no visible text");
}
