use std::collections::HashSet;
use std::time::Duration;

use futures_util::{
    future::{BoxFuture, Shared},
    FutureExt,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{watch, Mutex};

use super::fivesim::{self, PhoneTarget};

#[derive(Default)]
struct State {
    purchase_requested: bool,
    code: Option<Shared<BoxFuture<'static, Result<Option<String>, String>>>>,
    token: Option<String>,
    order: Option<fivesim::Activation>,
    target: Option<PhoneTarget>,
    excluded_routes: HashSet<(String, String)>,
}

pub(super) struct AutomaticSms {
    flow_id: String,
    email: String,
    emit_progress: bool,
    state: Mutex<State>,
    stopped: watch::Sender<bool>,
}

impl AutomaticSms {
    pub(super) fn new(flow_id: String, email: String, emit_progress: bool) -> Self {
        Self {
            flow_id,
            email,
            emit_progress,
            state: Mutex::default(),
            stopped: watch::channel(false).0,
        }
    }
}

pub(super) fn progress(
    app: &AppHandle,
    flow_id: &str,
    email: &str,
    phase: &str,
    order: Option<&fivesim::Activation>,
    error: Option<&str>,
) {
    let _ = app.emit_to(
        "main",
        "credential-login-progress",
        serde_json::json!({
            "flowId": flow_id,
            "email": email,
            "phase": phase,
            "orderId": order.map(|order| order.id),
            "phone": order.map(|order| order.phone.as_str()),
            "price": order.map(|order| order.price),
            "error": error,
        }),
    );
}

fn local_token(app: &AppHandle) -> Result<String, String> {
    #[cfg(windows)]
    return super::fivesim_config::load(&super::fivesim_config::path(app)?);
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("请在 Windows 本机保存 5SIM Token 后使用自动购号".into())
    }
}

impl AutomaticSms {
    pub(super) fn stop(&self) {
        self.stopped.send_replace(true);
    }

    pub(super) async fn phone(&self, app: &AppHandle) -> Result<Option<PhoneTarget>, String> {
        let emit_progress = self.emit_progress;
        self.phone_with(
            fivesim::api()?,
            || local_token(app),
            |phase, order| {
                if emit_progress {
                    progress(app, &self.flow_id, &self.email, phase, order, None);
                }
            },
        )
        .await
    }

    async fn phone_with(
        &self,
        api: &fivesim::Api,
        get_token: impl FnOnce() -> Result<String, String>,
        on_progress: impl Fn(&str, Option<&fivesim::Activation>),
    ) -> Result<Option<PhoneTarget>, String> {
        let mut state = self.state.lock().await;
        if *self.stopped.borrow() {
            return Ok(None);
        }
        if let Some(target) = &state.target {
            return Ok(Some(target.clone()));
        }
        if state.purchase_requested {
            return Ok(None);
        }
        state.purchase_requested = true;
        let token = get_token()?;
        on_progress("buying", None);
        let (order, target) = api
            .buy_cheapest_activation(&token, &mut state.excluded_routes, false)
            .await?;
        on_progress("phone", Some(&order));
        state.order = Some(order);
        state.target = Some(target.clone());
        state.token = Some(token);
        Ok((!*self.stopped.borrow()).then_some(target))
    }

    pub(super) async fn replace_phone(&self, app: &AppHandle) -> Result<Option<PhoneTarget>, String> {
        let emit_progress = self.emit_progress;
        self.replace_phone_with(
            fivesim::api()?,
            || local_token(app),
            |phase, order| {
                if emit_progress {
                    progress(app, &self.flow_id, &self.email, phase, order, None);
                }
            },
        )
        .await
    }

    async fn replace_phone_with(
        &self,
        api: &fivesim::Api,
        get_token: impl FnOnce() -> Result<String, String>,
        on_progress: impl Fn(&str, Option<&fivesim::Activation>),
    ) -> Result<Option<PhoneTarget>, String> {
        let mut state = self.state.lock().await;
        if *self.stopped.borrow() {
            return Ok(None);
        }
        let Some(old_order) = state.order.take() else {
            return Ok(None);
        };
        state.target = None;
        state.code = None;
        if !old_order.country.is_empty() && !old_order.operator.is_empty() {
            state
                .excluded_routes
                .insert((old_order.country.clone(), old_order.operator.clone()));
        }
        let token = match state.token.clone() {
            Some(token) => token,
            None => get_token()?,
        };
        on_progress("replacing-phone", Some(&old_order));
        if let Err(error) = api.cancel_activation(&token, old_order.id).await {
            log::warn!("5SIM 订单 {} 取消失败: {}", old_order.id, error);
            on_progress("order-close-failed", Some(&old_order));
            return Err(format!(
                "手机号不可用，且取消旧 5SIM 订单 {} 失败，已停止换号。{}",
                old_order.id, error
            ));
        }
        if *self.stopped.borrow() {
            return Ok(None);
        }
        on_progress("buying", None);
        let (order, target) = api
            .buy_cheapest_activation(&token, &mut state.excluded_routes, false)
            .await?;
        on_progress("phone", Some(&order));
        state.order = Some(order);
        state.target = Some(target.clone());
        state.token = Some(token);
        Ok((!*self.stopped.borrow()).then_some(target))
    }

    pub(super) async fn code(&self, app: &AppHandle) -> Result<Option<String>, String> {
        let flight = {
            let mut state = self.state.lock().await;
            if *self.stopped.borrow() {
                return Ok(None);
            }
            if let Some(flight) = &state.code {
                flight.clone()
            } else {
                let Some(order) = &state.order else {
                    return Ok(None);
                };
                if self.emit_progress {
                    progress(
                        app,
                        &self.flow_id,
                        &self.email,
                        "waiting-sms",
                        Some(order),
                        None,
                    );
                }
                let flight = poll_code(
                    app.clone(),
                    self.flow_id.clone(),
                    self.email.clone(),
                    self.emit_progress,
                    state.token.clone().unwrap(),
                    order.id,
                    order.expires.clone(),
                    self.stopped.subscribe(),
                )
                .boxed()
                .shared();
                state.code = Some(flight.clone());
                flight
            }
        };
        flight.await
    }

    pub(super) async fn complete(&self, app: &AppHandle, imported: bool) -> Result<(), String> {
        self.stop();
        let mut state = self.state.lock().await;
        let Some(order) = state.order.take() else {
            return Ok(());
        };
        let token = state.token.take().unwrap();
        let result = if imported {
            fivesim::finish_activation(&token, order.id).await
        } else {
            fivesim::cancel_activation(&token, order.id).await
        };
        if let Err(error) = result {
            log::warn!("5SIM 订单 {} 收尾失败: {}", order.id, error);
            if self.emit_progress {
                progress(
                    app,
                    &self.flow_id,
                    &self.email,
                    "order-close-failed",
                    Some(&order),
                    None,
                );
            }
            return Err(format!(
                "5SIM 订单 {} 收尾失败，请在 5SIM 检查订单状态。{}",
                order.id, error
            ));
        }
        Ok(())
    }
}

async fn poll_code(
    app: AppHandle,
    flow_id: String,
    email: String,
    emit_progress: bool,
    token: String,
    id: u64,
    expires: String,
    mut stopped: watch::Receiver<bool>,
) -> Result<Option<String>, String> {
    if *stopped.borrow() {
        return Ok(None);
    }
    let expires =
        time::OffsetDateTime::parse(&expires, &time::format_description::well_known::Rfc3339)
            .map_err(|_| "无法读取 5SIM 订单到期时间")?;
    let remaining = (expires - time::OffsetDateTime::now_utc())
        .whole_seconds()
        .max(0) as u64;
    let deadline = tokio::time::sleep(Duration::from_secs(remaining));
    tokio::pin!(deadline);
    loop {
        let order = tokio::select! {
            biased;
            _ = stopped.changed() => return Ok(None),
            _ = &mut deadline => return Err("5SIM 订单已到期，未收到验证码".into()),
            order = fivesim::read_activation(&token, id) => order?,
        };
        if let Some(code) = order.code() {
            if emit_progress {
                progress(&app, &flow_id, &email, "sms", Some(&order), None);
            }
            return Ok(Some(code));
        }
        if !order.pending() {
            return Err("5SIM 订单已结束，未收到验证码".into());
        }
        tokio::select! {
            _ = stopped.changed() => return Ok(None),
            _ = &mut deadline => return Err("5SIM 订单已到期，未收到验证码".into()),
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn mock_router(
        handler: impl Fn(&str, usize) -> (u16, String) + Send + Sync + 'static,
    ) -> (fivesim::Api, Arc<StdMutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = fivesim::Api::new(
            fivesim::client_builder().no_proxy().build().unwrap(),
            &format!("http://{}/v1", listener.local_addr().unwrap()),
        );
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            let mut count = 0usize;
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
                let first_line = String::from_utf8(request)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                count += 1;
                captured.lock().unwrap().push(path.clone());
                let (status, body) = handler(&path, count);
                let response = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (api, requests, task)
    }

    fn activation_json(id: u64, phone: &str, country: &str, operator: &str, price: f64) -> String {
        serde_json::json!({
            "id": id,
            "phone": phone,
            "price": price,
            "country": country,
            "operator": operator,
            "expires": "2030-01-01T00:00:00Z",
            "status": "PENDING",
            "sms": null
        })
        .to_string()
    }

    fn sample_prices() -> String {
        serde_json::json!({
            "openai": {
                "indonesia": { "virtual66": { "cost": 0.05, "count": 200, "rate": 0.0 } },
                "poland": { "virtual58": { "cost": 0.072, "count": 62, "rate": 3.7 } },
                "philippines": { "virtual66": { "cost": 0.095, "count": 193, "rate": 5.71 } },
                "brazil": { "virtual66": { "cost": 0.11, "count": 222, "rate": 17.14 } }
            }
        })
        .to_string()
    }

    fn sample_countries() -> String {
        serde_json::json!({
            "poland": { "iso": { "pl": 1 }, "prefix": { "+48": 1 } },
            "philippines": { "iso": { "ph": 1 }, "prefix": { "+63": 1 } },
            "brazil": { "iso": { "br": 1 }, "prefix": { "+55": 1 } }
        })
        .to_string()
    }

    #[tokio::test]
    async fn picks_cheapest_positive_rate_skips_out_of_stock_and_replaces_rejected_route() {
        let (api, requests, task) = mock_router(|path, _| match path {
            "/v1/guest/prices?product=openai" => (200, sample_prices()),
            "/v1/guest/countries" => (200, sample_countries()),
            "/v1/user/buy/activation/poland/virtual58/openai" => (200, "no free phones".into()),
            "/v1/user/buy/activation/philippines/virtual66/openai" => (
                200,
                activation_json(101, "+639171234567", "philippines", "virtual66", 0.095),
            ),
            "/v1/user/cancel/101" => (
                200,
                activation_json(101, "+639171234567", "philippines", "virtual66", 0.095),
            ),
            "/v1/user/buy/activation/brazil/virtual66/openai" => (
                200,
                activation_json(102, "+5511999990000", "brazil", "virtual66", 0.11),
            ),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let sms = AutomaticSms::new("flow-1".into(), "demo@example.org".into(), false);
        let first = sms
            .phone_with(&api, || Ok("tok".into()), |_, _| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first,
            PhoneTarget {
                phone: "+639171234567".into(),
                iso: Some("PH".into()),
                prefix: Some("+63".into()),
            }
        );

        let second = sms
            .replace_phone_with(&api, || Ok("tok".into()), |_, _| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            second,
            PhoneTarget {
                phone: "+5511999990000".into(),
                iso: Some("BR".into()),
                prefix: Some("+55".into()),
            }
        );
        assert_eq!(sms.state.lock().await.order.as_ref().unwrap().id, 102);

        task.abort();
        let reqs = requests.lock().unwrap().clone();
        assert_eq!(
            reqs,
            vec![
                "/v1/guest/prices?product=openai",
                "/v1/user/buy/activation/poland/virtual58/openai",
                "/v1/user/buy/activation/philippines/virtual66/openai",
                "/v1/guest/countries",
                "/v1/user/cancel/101",
                "/v1/user/buy/activation/brazil/virtual66/openai",
            ]
        );
    }

    #[tokio::test]
    async fn replace_phone_stops_without_buying_if_cancel_fails() {
        let (api, requests, task) = mock_router(|path, _| match path {
            "/v1/guest/prices?product=openai" => (200, sample_prices()),
            "/v1/guest/countries" => (200, sample_countries()),
            "/v1/user/buy/activation/poland/virtual58/openai" => (
                200,
                activation_json(201, "+48501234567", "poland", "virtual58", 0.072),
            ),
            "/v1/user/cancel/201" => (500, "internal error".into()),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let sms = AutomaticSms::new("flow-2".into(), "demo@example.org".into(), false);
        assert_eq!(
            sms.phone_with(&api, || Ok("tok".into()), |_, _| {})
                .await
                .unwrap()
                .unwrap()
                .phone,
            "+48501234567"
        );
        let error = sms
            .replace_phone_with(&api, || Ok("tok".into()), |_, _| {})
            .await
            .unwrap_err();
        assert!(error.contains("201"));

        task.abort();
        assert_eq!(
            requests.lock().unwrap().clone(),
            vec![
                "/v1/guest/prices?product=openai",
                "/v1/user/buy/activation/poland/virtual58/openai",
                "/v1/guest/countries",
                "/v1/user/cancel/201",
            ]
        );
    }
}
