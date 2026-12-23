use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{
    client_builder, rank_openai_candidates, Api, CandidateRoute, RawStockEntry, RawSuccessRate,
};
use crate::account_login::sms_provider::{CancelOutcome, PhoneTarget, SmsProvider};

struct MockRequest {
    method: String,
    path: String,
    headers: String,
    body: String,
}

struct MockServer {
    api: Api,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    task: JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock_server(
    handler: impl Fn(&MockRequest, usize) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api::new(
        client_builder().no_proxy().build().unwrap(),
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        let mut count = 0usize;
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buffer = [0u8; 4096];
            let header_end = loop {
                let size = stream.read(&mut buffer).await.unwrap();
                if size == 0 {
                    break raw.len();
                }
                raw.extend_from_slice(&buffer[..size]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            let content_length = header_text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while raw.len() < header_end + content_length {
                let size = stream.read(&mut buffer).await.unwrap();
                if size == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..size]);
            }
            let body = String::from_utf8_lossy(&raw[header_end..header_end + content_length])
                .into_owned();
            let first_line = header_text.lines().next().unwrap_or_default();
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let req = MockRequest {
                method,
                path,
                headers: header_text,
                body,
            };
            count += 1;
            let (status, extra_headers, resp_body) = handler(&req, count);
            captured.lock().unwrap().push(req);
            let mut extra = String::new();
            for (k, v) in extra_headers {
                extra.push_str(&format!("{k}: {v}\r\n"));
            }
            let response = format!(
                "HTTP/1.1 {status} Mock\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    MockServer {
        api,
        requests,
        task,
    }
}

#[test]
fn ranks_cheapest_positive_rate_first_and_skips_zero_stock_and_excluded() {
    let stock: Vec<RawStockEntry> = serde_json::from_value(json!([
        { "country": 9, "country_name": "Indonesia", "pool": 12, "stock": 500, "price": "0.04" },
        { "country": 45, "country_name": "Cameroon", "pool": 3, "stock": 0, "price": "0.03" },
        { "country": 4, "country_name": null, "pool": 12, "stock": 100, "price": "0.02" },
        { "country": 39, "country_name": "Colombia", "pool": 12, "stock": 1200, "price": "0.05" },
        { "country": 12, "country_name": "Philippines", "pool": 12, "stock": 10000, "price": "0.06" },
        { "country": 12, "country_name": "Philippines", "pool": 3, "stock": 15000, "price": "0.06" }
    ]))
    .unwrap();
    let rates: Vec<RawSuccessRate> = serde_json::from_value(json!([
        { "country_id": 9, "short_name": "ID", "success_rate": 0 },
        { "country_id": 39, "short_name": "CO", "success_rate": 30 },
        { "country_id": 12, "short_name": "PH", "success_rate": 53 }
    ]))
    .unwrap();

    let mut excluded = HashSet::new();
    excluded.insert(("39".to_string(), "12".to_string()));
    let ranked = rank_openai_candidates(&stock, &rates, &excluded);
    assert_eq!(
        ranked,
        vec![
            CandidateRoute {
                country_id: 12,
                pool_id: 3,
                iso: Some("PH".into()),
                cost: 0.06,
                stock: 15000,
                rate: Some(53.0),
            },
            CandidateRoute {
                country_id: 12,
                pool_id: 12,
                iso: Some("PH".into()),
                cost: 0.06,
                stock: 10000,
                rate: Some(53.0),
            },
            CandidateRoute {
                country_id: 9,
                pool_id: 12,
                iso: Some("ID".into()),
                cost: 0.04,
                stock: 500,
                rate: Some(0.0),
            },
        ]
    );
}

#[tokio::test]
async fn buys_cheapest_skips_out_of_stock_and_uses_bearer_auth() {
    let mock = mock_server(|req, _| match req.path.as_str() {
        "/sms/all_stock" => (
            200,
            vec![("ETag".into(), "\"v1\"".into())],
            json!([[
                { "country": 39, "country_name": "Colombia", "pool": 12, "stock": 100, "price": "0.05" },
                { "country": 12, "country_name": "Philippines", "pool": 3, "stock": 200, "price": "0.06" }
            ]])
            .to_string(),
        ),
        "/request/success_rate" => (
            200,
            vec![],
            json!([
                { "country_id": 39, "short_name": "CO", "success_rate": 30 },
                { "country_id": 12, "short_name": "PH", "success_rate": 53 }
            ])
            .to_string(),
        ),
        "/purchase/sms" if req.body.contains("country=39") => (
            422,
            vec![],
            json!({
                "success": 0,
                "type": "OUT_OF_STOCK",
                "message": "We couldn't find an available phone number for you"
            })
            .to_string(),
        ),
        "/purchase/sms" if req.body.contains("country=12") => (
            200,
            vec![],
            json!({
                "success": 1,
                "number": 639171234567_u64,
                "cc": "63",
                "phonenumber": "9171234567",
                "order_id": "ORDPH001",
                "pool": 3,
                "expiration": 1893456000,
                "cost": "0.06"
            })
            .to_string(),
        ),
        other => panic!("unexpected path: {other}"),
    })
    .await;

    let mut excluded = HashSet::new();
    let (order, target) = mock
        .api
        .buy_cheapest_activation("secret-key", &mut excluded, false)
        .await
        .unwrap();

    assert_eq!(order.provider, SmsProvider::Smspool);
    assert_eq!(order.id, "ORDPH001");
    assert_eq!(order.phone, "+639171234567");
    assert_eq!(order.price, 0.06);
    assert_eq!(order.country, "12");
    assert_eq!(order.operator, "3");
    assert_eq!(
        target,
        PhoneTarget {
            phone: "+639171234567".into(),
            iso: Some("PH".into()),
            prefix: Some("+63".into()),
        }
    );
    assert!(excluded.contains(&("39".into(), "12".into())));

    let reqs = mock.requests.lock().unwrap();
    let purchases: Vec<&MockRequest> = reqs
        .iter()
        .filter(|r| r.path == "/purchase/sms")
        .collect();
    assert_eq!(purchases.len(), 2);
    for req in purchases {
        assert_eq!(req.method, "POST");
        let lower_headers = req.headers.to_ascii_lowercase();
        assert!(lower_headers.contains("\r\nauthorization: bearer secret-key\r\n"));
        assert!(lower_headers.contains("\r\nidempotency-key: "));
        assert!(req.body.contains("service=671"));
        assert!(req.body.contains("pricing_option=0"));
        assert!(!req.body.contains("secret-key"));
    }
}

#[tokio::test]
async fn checks_order_and_handles_cancel_cooldown_and_archive() {
    let mock = mock_server(|req, _| match req.path.as_str() {
        "/sms/check" if req.body.contains("orderid=ORD1") => (
            200,
            vec![],
            json!({
                "status": 3,
                "sms": "004321",
                "full_sms": "Your OpenAI code is 004321",
                "expiration": 1893456000
            })
            .to_string(),
        ),
        "/request/history" => (
            200,
            vec![],
            json!([
                { "order_code": "ORD1", "phonenumber": "639171234567" }
            ])
            .to_string(),
        ),
        "/sms/cancel" if req.body.contains("orderid=ORD_COOL") => (
            400,
            vec![],
            json!({
                "success": 0,
                "message": "Your order cannot be cancelled yet, please try again later."
            })
            .to_string(),
        ),
        "/sms/cancel" if req.body.contains("orderid=ORD_OK") => (
            200,
            vec![],
            json!({
                "success": 1,
                "action": "refunded",
                "message": "The order has been cancelled"
            })
            .to_string(),
        ),
        "/sms/archive" if req.body.contains("orderid=ORD1") => (
            200,
            vec![],
            json!({
                "success": 1,
                "message": "Your order has been archived."
            })
            .to_string(),
        ),
        other => panic!("unexpected path: {other}"),
    })
    .await;

    let summary = mock.api.read_order("secret-key", "ORD1").await.unwrap();
    assert_eq!(
        serde_json::to_value(summary).unwrap(),
        json!({
            "phone": "+639171234567",
            "status": "COMPLETED",
            "code": "004321"
        })
    );

    assert_eq!(
        mock.api
            .cancel_activation("secret-key", "ORD_COOL")
            .await
            .unwrap(),
        CancelOutcome::DeferredCooldown
    );
    assert_eq!(
        mock.api
            .cancel_activation("secret-key", "ORD_OK")
            .await
            .unwrap(),
        CancelOutcome::Cancelled
    );
    mock.api.finish_activation("secret-key", "ORD1").await.unwrap();
}

#[tokio::test]
async fn maps_sanitized_errors_without_leaking_key() {
    for (status, body, expected) in [
        (
            422,
            json!({ "success": 0, "type": "BALANCE_ERROR", "message": "Insufficient balance" })
                .to_string(),
            "SMSPool 余额不足",
        ),
        (
            401,
            json!({ "success": 0, "type": "INVALID_KEY", "message": "private-key" }).to_string(),
            "请检查 SMSPool API Key",
        ),
        (
            429,
            json!({ "success": 0, "type": "RATE_LIMITED", "message": "Too many" }).to_string(),
            "SMSPool 请求过于频繁，请稍后再试",
        ),
    ] {
        let body_clone = body.clone();
        let mock = mock_server(move |req, _| match req.path.as_str() {
            "/sms/all_stock" => (
                200,
                vec![],
                json!([[
                    { "country": 12, "country_name": "Philippines", "pool": 3, "stock": 100, "price": "0.06" }
                ]])
                .to_string(),
            ),
            "/request/success_rate" => (
                200,
                vec![],
                json!([{ "country_id": 12, "short_name": "PH", "success_rate": 53 }]).to_string(),
            ),
            "/purchase/sms" => (status, vec![], body_clone.clone()),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let mut excluded = HashSet::new();
        let error = mock
            .api
            .buy_cheapest_activation("private-key", &mut excluded, false)
            .await
            .unwrap_err();
        assert_eq!(error, expected);
    }
}
