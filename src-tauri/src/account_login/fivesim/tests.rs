use super::{client_builder, order_request, Activation, Api, Order};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const ACTIVATION: &str = r#"{
    "id": 101, "phone": "+447700900001", "price": 0.0609,
    "expires": "2026-12-19T12:15:00Z", "status": "RECEIVED",
    "sms": [
        {"created_at": "2026-12-19T12:01:00Z", "code": "123456"},
        {"created_at": "2026-12-19T12:02:00Z", "code": "001234", "text": "private"}
    ]
}"#;

struct MockApi {
    api: Api,
    requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl Drop for MockApi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock_api(reply: Option<(u16, &str)>) -> MockApi {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api::new(
        client_builder().no_proxy().build().unwrap(),
        &format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let reply = reply.map(|(status, body)| {
        let location = if status == 302 {
            "Location: /v1/user/redirected\r\n"
        } else {
            ""
        };
        format!(
            "HTTP/1.1 {status} Mock\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    });
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let size = stream.read(&mut buffer).await.unwrap();
                if size == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..size]);
            }
            captured
                .lock()
                .unwrap()
                .push(String::from_utf8(request).unwrap());
            if let Some(reply) = &reply {
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        }
    });
    MockApi {
        api,
        requests,
        task,
    }
}

#[test]
fn order_lookup_authenticates_in_headers_only() {
    let request = order_request("test-token", "101").unwrap().build().unwrap();
    assert_eq!(request.method(), reqwest::Method::GET);
    assert_eq!(request.url().as_str(), "https://5sim.net/v1/user/check/101");
    assert_eq!(request.headers()["authorization"], "Bearer test-token");
    assert_eq!(request.headers()["accept"], "application/json");
    assert!(request.body().is_none());
}

#[test]
fn selects_latest_code_with_leading_zeroes_and_omits_message_text() {
    let order: Order = serde_json::from_value(json!({
        "phone": "+15550101000", "status": "RECEIVED",
        "sms": [
            {"created_at": "2026-01-02T03:05:00Z", "code": "001234", "text": "private"},
            {"created_at": "2026-01-02T03:04:00Z", "code": "456789"}
        ]
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(order.summary()).unwrap(),
        json!({
            "phone": "+15550101000", "status": "RECEIVED", "code": "001234"
        })
    );
}

#[test]
fn pending_order_has_no_code() {
    for sms in [json!(null), json!([])] {
        let order: Order = serde_json::from_value(json!({
            "phone": "+15550101000", "status": "PENDING", "sms": sms
        }))
        .unwrap();
        assert!(order.summary().code.is_none());
    }
}

#[test]
fn activation_stops_polling_for_terminal_statuses() {
    let mut body: serde_json::Value = serde_json::from_str(ACTIVATION).unwrap();
    body["sms"] = json!(null);
    for status in [
        "PENDING", "RECEIVED", "FINISHED", "CANCELED", "TIMEOUT", "BANNED",
    ] {
        body["status"] = json!(status);
        let order: Activation = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(order.pending(), matches!(status, "PENDING" | "RECEIVED"));
        assert!(order.code().is_none());
    }
}

#[tokio::test]
async fn activation_endpoints_use_one_get_each_with_header_authentication() {
    let mock = mock_api(Some((200, ACTIVATION))).await;
    let order = mock.api.buy_activation("test-token").await.unwrap();
    assert_eq!(order.id, 101);
    assert_eq!(order.phone, "+447700900001");
    assert_eq!(order.price, 0.0609);
    assert_eq!(order.expires, "2026-12-19T12:15:00Z");
    assert_eq!(order.code().as_deref(), Some("001234"));
    assert!(order.pending());
    let order = mock.api.read_activation("test-token", 101).await.unwrap();
    assert_eq!(order.code().as_deref(), Some("001234"));
    mock.api.finish_activation("test-token", 101).await.unwrap();
    mock.api.cancel_activation("test-token", 101).await.unwrap();
    let requests = mock.requests.lock().unwrap();
    let paths = [
        "buy/activation/england/virtual51/openai",
        "check/101",
        "finish/101",
        "cancel/101",
    ];
    assert_eq!(requests.len(), paths.len());
    for (request, path) in requests.iter().zip(paths) {
        assert!(request.starts_with(&format!("GET /v1/user/{path} HTTP/1.1\r\n")));
        let headers = request.to_ascii_lowercase();
        assert!(headers.contains("\r\nauthorization: bearer test-token\r\n"));
        assert!(headers.contains("\r\naccept: application/json\r\n"));
        assert!(!request.lines().next().unwrap().contains("test-token"));
        assert!(request.ends_with("\r\n\r\n"));
    }
}

#[tokio::test]
async fn purchase_errors_are_readable_and_never_retried() {
    for (status, body, expected) in [
        (200, "no free phones", "5SIM 暂无可用的 OpenAI 号码"),
        (400, "not enough user balance", "5SIM 余额不足"),
        (401, "private test-token", "请检查 5SIM API Token"),
        (404, "private test-token", "未找到该 5SIM 订单"),
        (503, "private test-token", "5SIM 购买失败 (HTTP 503)"),
    ] {
        let mock = mock_api(Some((status, body))).await;
        let error = mock.api.buy_activation("test-token").await.err().unwrap();
        assert_eq!(error, expected);
        assert_eq!(mock.requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn purchase_is_not_retried_after_a_connection_failure() {
    let mock = mock_api(None).await;
    let error = mock.api.buy_activation("test-token").await.err().unwrap();
    assert_eq!(error, "无法连接 5SIM，购买结果未确认，请检查网络");
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn purchase_does_not_follow_redirects() {
    let mock = mock_api(Some((302, "private test-token"))).await;
    let error = mock.api.buy_activation("test-token").await.err().unwrap();
    assert_eq!(error, "5SIM 购买失败 (HTTP 302)");
    assert_eq!(mock.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn finish_and_cancel_return_the_same_sanitized_errors() {
    let mock = mock_api(Some((401, "private test-token"))).await;
    assert_eq!(
        mock.api
            .finish_activation("test-token", 101)
            .await
            .unwrap_err(),
        "请检查 5SIM API Token"
    );
    assert_eq!(
        mock.api
            .cancel_activation("test-token", 101)
            .await
            .unwrap_err(),
        "请检查 5SIM API Token"
    );
    assert_eq!(mock.requests.lock().unwrap().len(), 2);
}
