//! Bounded, non-retrying single-account requests for warm-up and model checks.
use super::*;

pub(crate) const ACCOUNT_SVG_MODEL: &str = "gpt-6.2-sol";
const ACCOUNT_SVG_PROMPT: &str = "画一个鹈鹕骑车2d动画svg，你不需要任何测试。";

pub(super) fn minimal_account_warmup_payload() -> Result<Value, String> {
    account_warmup_payload(DEFAULT_API_PROXY_MODEL, "hello", "none")
}

fn account_warmup_payload(model: &str, prompt: &str, effort: &str) -> Result<Value, String> {
    normalize_openai_responses_request(json!({
        "model": model,
        "input": prompt,
        "stream": true,
        "store": false,
        "reasoning": {"effort": effort, "summary": "auto"},
        "text": {"verbosity": "low"},
        "service_tier": "default"
    }))
    .map(|(payload, _)| payload)
}

fn warmup_client(generate_svg: bool) -> Result<reqwest::Client, String> {
    static SVG_CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    if generate_svg {
        return SVG_CLIENT.get_or_init(|| build_warmup_client(true)).clone();
    }
    build_warmup_client(false)
}

fn build_warmup_client(generate_svg: bool) -> Result<reqwest::Client, String> {
    let timeout = std::time::Duration::from_secs(ACCOUNT_WARMUP_TIMEOUT_SECS);
    let builder = reqwest::Client::builder();
    let builder = if generate_svg {
        builder
            .connect_timeout(timeout)
            .timeout(std::time::Duration::from_secs(
                DEFAULT_PROXY_UPSTREAM_TIMEOUT_SECS,
            ))
    } else {
        builder.timeout(timeout)
    };
    builder
        .build()
        .map_err(|error| format!("创建账号预热客户端失败: {error}"))
}

pub(crate) async fn send_relay_svg_request(
    account: &StoredAccount,
    model: &str,
) -> Result<Option<String>, String> {
    let base_url = profile_files::normalize_relay_base_url(
        account.api_base_url.as_deref().unwrap_or_default(),
    )?;
    let key =
        profile_files::normalize_relay_api_key(account.api_key.as_deref().unwrap_or_default())?;
    let request = warmup_client(true)?
        .post(format!("{base_url}/responses"))
        .bearer_auth(key)
        .json(&json!({
            "model": model,
            "input": ACCOUNT_SVG_PROMPT,
            "stream": true,
            "store": false
        }));
    send_warmup_request(request, true).await
}

pub(crate) async fn send_account_warmup_request(
    auth_json: &Value,
    generate_svg: bool,
) -> Result<Option<String>, String> {
    let payload = if generate_svg {
        account_warmup_payload(ACCOUNT_SVG_MODEL, ACCOUNT_SVG_PROMPT, "medium")?
    } else {
        minimal_account_warmup_payload()?
    };
    let client = warmup_client(generate_svg)?;
    let request = account_request(&client, auth_json, &payload)?;
    send_warmup_request(request, generate_svg).await
}

// Pin each challenge to the selected account. Pool fallback would misattribute a fingerprint.
pub(crate) async fn send_model_challenge(
    client: &reqwest::Client,
    auth_json: &Value,
    model: &str,
    prompt: &str,
) -> Result<reqwest::Response, String> {
    let (payload, _) = normalize_openai_responses_request(json!({
        "model": model, "input": prompt, "stream": true, "store": false,
        "reasoning": { "effort": "low" }
    }))?;
    account_request(client, auth_json, &payload)?
        .send()
        .await
        .map_err(|error| warmup_request_error("发送", error))
}

fn account_request(
    client: &reqwest::Client,
    auth_json: &Value,
    payload: &Value,
) -> Result<reqwest::RequestBuilder, String> {
    let auth = extract_auth(auth_json)?;
    let url = format!(
        "{}/responses",
        resolve_codex_upstream_base_url().trim_end_matches('/')
    );
    let identity = client_identity::snapshot();
    let mut request = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", auth.access_token))
        .header("ChatGPT-Account-Id", auth.account_id)
        .header("Accept", "text/event-stream")
        .header("Content-Type", "application/json")
        .header("User-Agent", identity.user_agent.as_str())
        .header("Originator", "codex_cli_rs")
        .header("Version", identity.version.as_str())
        .header("session-id", uuid::Uuid::new_v4().to_string());
    if payload_uses_responses_lite(payload) {
        request = request.header(RESPONSES_LITE_HEADER, "true");
    }
    Ok(request.json(&payload_for_upstream(payload)))
}

async fn send_warmup_request(
    request: reqwest::RequestBuilder,
    generate_svg: bool,
) -> Result<Option<String>, String> {
    let response = request
        .send()
        .await
        .map_err(|error| warmup_request_error("发送", error))?;
    let status = response.status();
    if !status.is_success() {
        let (_, body) = CodexUpstreamResponse::Http(response)
            .into_bytes_limited(MAX_ACCOUNT_WARMUP_RESPONSE_BYTES)
            .await?;
        let message = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|value| warmup_error_detail(&value))
            .unwrap_or_else(|| status.canonical_reason().unwrap_or_default().to_owned());
        return Err(format!("HTTP {} · {message}", status.as_u16()));
    }
    read_account_warmup_response_limited(response, generate_svg).await
}

fn warmup_request_error(stage: &str, error: reqwest::Error) -> String {
    let reason = if error.is_timeout() {
        "请求超时".to_string()
    } else {
        error.without_url().to_string()
    };
    format!("{stage}账号请求失败 · {reason}")
}

fn warmup_error_detail(value: &Value) -> Option<String> {
    let response = value.get("response").unwrap_or(value);
    let error = response.get("error").filter(|e| !e.is_null()).unwrap_or(response);
    let code = error["code"].as_str().or_else(|| response["incomplete_details"]["reason"].as_str());
    let message = error["message"].as_str()
        .or_else(|| error.as_str())
        .or_else(|| response["detail"].as_str());
    match (code, message) {
        (Some(code), Some(message)) => Some(format!("{code} · {message}")),
        (Some(reason), None) | (None, Some(reason)) => Some(reason.to_owned()),
        _ => None,
    }
    .map(|detail| truncate_for_error(&detail, 240))
}

async fn read_account_warmup_response_limited(
    response: reqwest::Response,
    generate_svg: bool,
) -> Result<Option<String>, String> {
    // SVG 的增量事件带有逐段元数据，按完整推理响应的大小限制读取。
    let limit = if generate_svg {
        MAX_INFERENCE_RESPONSE_BODY_BYTES
    } else {
        MAX_ACCOUNT_WARMUP_RESPONSE_BYTES
    };
    let mut output = WarmupOutput::default();
    if generate_svg
        && response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("application/json"))
    {
        let (_, body) = CodexUpstreamResponse::Http(response)
            .into_bytes_limited(limit)
            .await?;
        let value: Value = serde_json::from_slice(&body).map_err(|error| error.to_string())?;
        if let Some(reason) = warmup_error_detail(&value) {
            return Err(reason);
        }
        output.collect_response(&value);
        return Ok(output.svg());
    }
    let mut received = 0usize;
    let mut decoder = SseDecoder::default();
    let mut stream = response.bytes_stream();
    loop {
        let chunk = stream
            .next()
            .await
            .transpose()
            .map_err(|error| warmup_request_error("读取", error))?;
        let events = if let Some(bytes) = &chunk {
            received += bytes.len();
            if received > limit {
                return Err(format!("账号预热响应超过 {} MiB 上限", limit / 1024 / 1024));
            }
            decoder.push(bytes)
        } else {
            decoder.finish()
        };
        for event in events {
            let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
                continue;
            };
            if generate_svg {
                output.collect(&value);
            }
            if let Some(result) = warmup_terminal_result(&value) {
                result?;
                return Ok(output.svg());
            }
        }
        if chunk.is_none() {
            break;
        }
    }
    Err("账号预热响应未包含完整的成功完成事件".to_string())
}

#[derive(Default)]
struct WarmupOutput {
    deltas: String,
    done: String,
    items: String,
    completed: String,
}

impl WarmupOutput {
    fn collect(&mut self, value: &Value) {
        match value["type"].as_str() {
            Some("response.output_text.delta") => {
                collect_output_text_delta(value, &mut self.deltas);
            }
            Some("response.output_text.done") => {
                self.done.push_str(value["text"].as_str().unwrap_or_default());
            }
            Some("response.output_item.done") => {
                append_message_text(&value["item"], &mut self.items);
            }
            Some("response.completed" | "response.done") => {
                self.collect_response(&value["response"]);
            }
            _ => {}
        }
    }

    fn collect_response(&mut self, response: &Value) {
        for item in response["output"].as_array().into_iter().flatten() {
            append_message_text(item, &mut self.completed);
        }
        if self.completed.is_empty() {
            self.completed
                .push_str(response["output_text"].as_str().unwrap_or_default());
        }
    }

    fn svg(&self) -> Option<String> {
        // Lite 可能只返回增量。各阶段是同一份内容，不能拼接后重复显示。
        [&self.completed, &self.items, &self.done, &self.deltas]
            .into_iter()
            .find_map(|text| {
                let start = text.find("<svg")?;
                let end = text[start..].rfind("</svg>")? + start + "</svg>".len();
                Some(text[start..end].to_owned())
            })
    }
}

fn append_message_text(item: &Value, text: &mut String) {
    for part in item["content"].as_array().into_iter().flatten() {
        if part["type"] == "output_text" {
            text.push_str(part["text"].as_str().unwrap_or_default());
        }
    }
}

fn warmup_terminal_result(value: &Value) -> Option<Result<(), String>> {
    let kind = value.get("type").and_then(Value::as_str)?;
    if !matches!(
        kind,
        "response.completed"
            | "response.done"
            | "response.failed"
            | "response.incomplete"
            | "error"
            | "response.cancelled"
            | "response.canceled"
    ) {
        return None;
    }
    let response = value.get("response");
    let status = response
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str);
    if matches!(kind, "response.completed" | "response.done")
        && response.is_some()
        && status == Some("completed")
    {
        Some(Ok(()))
    } else {
        Some(Err(warmup_error_detail(value).unwrap_or_else(|| {
            format!("推理未成功完成 · {kind} · {}", status.unwrap_or_default())
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warmup_requires_complete_structured_terminal_event() {
        let mut decoder = SseDecoder::default();
        assert!(decoder
            .push(b"event: response.completed\ndata: ")
            .is_empty());
        let events = decoder
            .push(b"{\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n");
        let completed = serde_json::from_str(&events[0].data).unwrap();
        assert!(warmup_terminal_result(&completed).unwrap().is_ok());
        let delta = json!({"type":"response.output_text.delta", "delta":"response.completed"});
        assert!(warmup_terminal_result(&delta).is_none());
    }
    #[test]
    fn warmup_accepts_done_but_rejects_failed_status() {
        for (kind, status, success) in [
            ("response.done", "completed", true),
            ("response.done", "failed", false),
            ("response.failed", "failed", false),
            ("response.incomplete", "incomplete", false),
        ] {
            let event = json!({"type":kind, "response":{"status":status}});
            assert_eq!(warmup_terminal_result(&event).unwrap().is_ok(), success);
        }
    }
}
