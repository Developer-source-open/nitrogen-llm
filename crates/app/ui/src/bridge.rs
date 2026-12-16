use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = nitrogen, js_name = invoke)]
    async fn js_invoke(cmd: &str, args_json: &str) -> JsValue;
    #[wasm_bindgen(js_namespace = nitrogen, js_name = copyText)]
    async fn js_copy_text(text: &str) -> JsValue;
    #[wasm_bindgen(js_namespace = nitrogen, js_name = setTheme)]
    fn js_set_theme(mode: &str);
    #[wasm_bindgen(js_namespace = nitrogen, js_name = focusById)]
    fn js_focus_by_id(id: &str);
    #[wasm_bindgen(js_namespace = nitrogen, js_name = nowMs)]
    fn js_now_ms() -> f64;
    #[wasm_bindgen(js_namespace = nitrogen, js_name = sleep)]
    async fn js_sleep(ms: u32) -> JsValue;
    #[wasm_bindgen(js_namespace = nitrogen, js_name = scrollToBottom)]
    fn js_scroll_to_bottom(id: &str);
    #[wasm_bindgen(js_namespace = nitrogen, js_name = scrollIntoView)]
    fn js_scroll_into_view(id: &str);
    #[wasm_bindgen(js_namespace = nitrogen, js_name = isNearBottom)]
    fn js_is_near_bottom(id: &str) -> bool;
    #[wasm_bindgen(js_namespace = nitrogen, js_name = isMac)]
    fn js_is_mac() -> bool;
}

#[derive(Deserialize)]
struct InvokeEnvelope {
    ok: bool,
    #[serde(default)]
    value: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

pub async fn call<T: DeserializeOwned>(cmd: &str, args: Value) -> Result<T, String> {
    let response = js_invoke(cmd, &args.to_string()).await;
    let text = js_sys::JSON::stringify(&response)
        .ok()
        .and_then(|s| s.as_string())
        .unwrap_or_else(|| "{\"ok\":false,\"error\":\"The desktop bridge returned an unreadable response.\"}".to_string());
    let envelope: InvokeEnvelope =
        serde_json::from_str(&text).map_err(|e| format!("Could not read the response from {cmd}: {e}"))?;
    if envelope.ok {
        let value = envelope.value.unwrap_or(Value::Null);
        serde_json::from_value(value).map_err(|e| format!("Unexpected response from {cmd}: {e}"))
    } else {
        Err(envelope.error.unwrap_or_else(|| "The desktop bridge reported an unknown error.".to_string()))
    }
}

pub async fn copy_text(text: &str) -> bool {
    let result = js_copy_text(text).await;
    result.as_bool().unwrap_or(false)
}

pub fn set_theme_attr(mode: &str) {
    js_set_theme(mode);
}

pub fn focus_by_id(id: &str) {
    js_focus_by_id(id);
}

pub fn now_ms() -> f64 {
    js_now_ms()
}

pub async fn sleep(ms: u32) {
    let _ = js_sleep(ms).await;
}

pub fn scroll_to_bottom(id: &str) {
    js_scroll_to_bottom(id);
}

pub fn scroll_into_view(id: &str) {
    js_scroll_into_view(id);
}

pub fn is_near_bottom(id: &str) -> bool {
    js_is_near_bottom(id)
}

pub fn is_mac() -> bool {
    js_is_mac()
}
