use std::collections::HashSet;
use std::time::Duration;

use futures_util::{
    future::{BoxFuture, Shared},
    FutureExt,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{watch, Mutex};

use super::fivesim;
use super::sms_provider::{CancelOutcome, PhoneTarget, SmsBackend, SmsOrder, SmsProvider};
use super::smspool;
use super::smspool_config;

const SMS_WAIT_STAGE_TIMEOUT: Duration = Duration::from_secs(30);
const SMS_POLL_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CodePollOutcome {
    Code(String),
    Stopped,
    RestartRequired,
}

#[derive(Default)]
struct State {
    purchase_requested: bool,
    code: Option<Shared<BoxFuture<'static, Result<CodePollOutcome, String>>>>,
    provider: Option<SmsProvider>,
    token: Option<String>,
    order: Option<SmsOrder>,
    target: Option<PhoneTarget>,
    excluded_routes: HashSet<(String, String)>,
}

pub(super) struct AutomaticSms {
    flow_id: String,
    window_label: String,
    email: String,
    emit_progress: bool,
    state: Mutex<State>,
    stopped: watch::Sender<bool>,
}

impl AutomaticSms {
    pub(super) fn new(
        flow_id: String,
        window_label: String,
        email: String,
        emit_progress: bool,
        excluded_routes: HashSet<(String, String)>,
    ) -> Self {
        Self {
            flow_id,
            window_label,
            email,
            emit_progress,
            state: Mutex::new(State {
                excluded_routes,
                ..State::default()
            }),
            stopped: watch::channel(false).0,
        }
    }
}

pub(super) fn progress(
    app: &AppHandle,
    flow_id: &str,
    email: &str,
    phase: &str,
    provider: Option<SmsProvider>,
    order: Option<&SmsOrder>,
    error: Option<&str>,
) {
    let provider = order.map(|order| order.provider).or(provider);
    let _ = app.emit_to(
        "main",
        "credential-login-progress",
        serde_json::json!({
            "flowId": flow_id,
            "email": email,
            "phase": phase,
            "provider": provider,
            "orderId": order.map(|order| order.id.as_str()),
            "phone": order.map(|order| order.phone.as_str()),
            "price": order.map(|order| order.price),
            "error": error,
        }),
    );
}

fn backend_for(provider: SmsProvider) -> Result<SmsBackend<'static>, String> {
    match provider {
        SmsProvider::Smspool => Ok(SmsBackend::Smspool(smspool::api()?)),
        SmsProvider::Fivesim => Ok(SmsBackend::Fivesim(fivesim::api()?)),
    }
}

fn local_fivesim_token(app: &AppHandle) -> Result<String, String> {
    #[cfg(windows)]
    return super::fivesim_config::load(&super::fivesim_config::path(app)?);
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("请在 Windows 本机保存 5SIM Token 后使用自动购号".into())
    }
}

fn active_backend_and_token(app: &AppHandle) -> Result<(SmsBackend<'static>, String), String> {
    let config = smspool_config::load_from_path(&smspool_config::path(app)?)?;
    match config.provider {
        SmsProvider::Smspool => {
            if config.api_key.is_empty() {
                return Err("请先保存 SMSPool API Key".into());
            }
            Ok((SmsBackend::Smspool(smspool::api()?), config.api_key))
        }
        SmsProvider::Fivesim => Ok((
            SmsBackend::Fivesim(fivesim::api()?),
            local_fivesim_token(app)?,
        )),
    }
}

fn token_for_provider(app: &AppHandle, provider: SmsProvider) -> Result<String, String> {
    match provider {
        SmsProvider::Smspool => smspool_config::load_api_key(&smspool_config::path(app)?),
        SmsProvider::Fivesim => local_fivesim_token(app),
    }
}

impl AutomaticSms {
    pub(super) fn stop(&self) {
        self.stopped.send_replace(true);
    }

    pub(super) async fn phone(&self, app: &AppHandle) -> Result<Option<PhoneTarget>, String> {
        let emit_progress = self.emit_progress;
        let (backend, token) = active_backend_and_token(app)?;
        let provider = backend.provider();
        self.phone_with(
            backend,
            move || Ok(token),
            |phase, order| {
                if emit_progress {
                    progress(
                        app,
                        &self.flow_id,
                        &self.email,
                        phase,
                        Some(provider),
                        order,
                        None,
                    );
                }
            },
        )
        .await
    }

    async fn phone_with(
        &self,
        backend: SmsBackend<'_>,
        get_token: impl FnOnce() -> Result<String, String>,
        on_progress: impl Fn(&str, Option<&SmsOrder>),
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
        let (order, target) = backend
            .buy_cheapest_activation(&token, &mut state.excluded_routes, false)
            .await?;
        on_progress("phone", Some(&order));
        state.provider = Some(backend.provider());
        state.order = Some(order);
        state.target = Some(target.clone());
        state.token = Some(token);
        Ok((!*self.stopped.borrow()).then_some(target))
    }

    pub(super) async fn replace_phone(&self, app: &AppHandle) -> Result<Option<PhoneTarget>, String> {
        let provider = {
            let state = self.state.lock().await;
            state
                .order
                .as_ref()
                .map(|order| order.provider)
                .or(state.provider)
        };
        let Some(provider) = provider else {
            return Ok(None);
        };
        let backend = backend_for(provider)?;
        let emit_progress = self.emit_progress;
        self.replace_phone_with(
            backend,
            || token_for_provider(app, provider),
            |phase, order| {
                if emit_progress {
                    progress(
                        app,
                        &self.flow_id,
                        &self.email,
                        phase,
                        Some(provider),
                        order,
                        None,
                    );
                }
            },
        )
        .await
    }

    async fn replace_phone_with(
        &self,
        backend: SmsBackend<'_>,
        get_token: impl FnOnce() -> Result<String, String>,
        on_progress: impl Fn(&str, Option<&SmsOrder>),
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
        let label = backend.provider().label();
        on_progress("replacing-phone", Some(&old_order));
        match backend.cancel_activation(&token, &old_order.id).await {
            Ok(CancelOutcome::Cancelled) => {}
            Ok(CancelOutcome::DeferredCooldown) => {
                log::warn!(
                    "{label} 订单 {} 处于取消冷却期，继续换下一个号码（旧单过期后平台自动退款）",
                    old_order.id
                );
            }
            Err(error) => {
                log::warn!("{label} 订单 {} 取消失败: {}", old_order.id, error);
                on_progress("order-close-failed", Some(&old_order));
                return Err(format!(
                    "手机号不可用，且取消旧 {label} 订单 {} 失败，已停止换号。{}",
                    old_order.id, error
                ));
            }
        }
        if *self.stopped.borrow() {
            return Ok(None);
        }
        on_progress("buying", None);
        let (order, target) = backend
            .buy_cheapest_activation(&token, &mut state.excluded_routes, false)
            .await?;
        on_progress("phone", Some(&order));
        state.provider = Some(backend.provider());
        state.order = Some(order);
        state.target = Some(target.clone());
        state.token = Some(token);
        Ok((!*self.stopped.borrow()).then_some(target))
    }

    pub(super) async fn code(&self, app: &AppHandle) -> Result<CodePollOutcome, String> {
        let flight = {
            let mut state = self.state.lock().await;
            if *self.stopped.borrow() {
                return Ok(CodePollOutcome::Stopped);
            }
            if let Some(flight) = &state.code {
                flight.clone()
            } else {
                let Some(order) = &state.order else {
                    return Ok(CodePollOutcome::Stopped);
                };
                if self.emit_progress {
                    progress(
                        app,
                        &self.flow_id,
                        &self.email,
                        "waiting-sms",
                        Some(order.provider),
                        Some(order),
                        None,
                    );
                }
                let flight = poll_code(
                    app.clone(),
                    self.flow_id.clone(),
                    self.window_label.clone(),
                    self.email.clone(),
                    self.emit_progress,
                    state.token.clone().unwrap(),
                    order.clone(),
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

    pub(super) async fn cancel_for_restart(
        &self,
        app: &AppHandle,
    ) -> Result<HashSet<(String, String)>, String> {
        let provider = {
            let state = self.state.lock().await;
            state
                .order
                .as_ref()
                .map(|order| order.provider)
                .or(state.provider)
                .unwrap_or(SmsProvider::Smspool)
        };
        let backend = backend_for(provider)?;
        let emit_progress = self.emit_progress;
        self.cancel_for_restart_with(backend, |phase, order| {
            if emit_progress {
                progress(
                    app,
                    &self.flow_id,
                    &self.email,
                    phase,
                    Some(provider),
                    order,
                    None,
                );
            }
        })
        .await
    }

    async fn cancel_for_restart_with(
        &self,
        backend: SmsBackend<'_>,
        mut on_progress: impl FnMut(&str, Option<&SmsOrder>),
    ) -> Result<HashSet<(String, String)>, String> {
        self.stop();
        let mut state = self.state.lock().await;
        state.code = None;
        state.target = None;
        let Some(order) = state.order.take() else {
            return Ok(state.excluded_routes.clone());
        };
        if !order.country.is_empty() && !order.operator.is_empty() {
            state
                .excluded_routes
                .insert((order.country.clone(), order.operator.clone()));
        }
        on_progress("restarting-sms-timeout", Some(&order));
        let token = state.token.take().unwrap();
        let label = backend.provider().label();
        match backend.cancel_activation(&token, &order.id).await {
            Ok(CancelOutcome::Cancelled) => {}
            Ok(CancelOutcome::DeferredCooldown) => {
                log::warn!(
                    "{label} 订单 {} 超时取消处于冷却期，继续重试换号（旧单过期后平台自动退款）",
                    order.id
                );
            }
            Err(error) => {
                log::warn!("{label} 订单 {} 超时取消失败: {}", order.id, error);
                on_progress("order-close-failed", Some(&order));
                return Err(format!(
                    "两次接码超时，且取消 {label} 订单 {} 失败，已停止重试。{}",
                    order.id, error
                ));
            }
        }
        Ok(state.excluded_routes.clone())
    }

    pub(super) async fn complete(&self, app: &AppHandle, imported: bool) -> Result<(), String> {
        self.stop();
        let mut state = self.state.lock().await;
        let Some(order) = state.order.take() else {
            return Ok(());
        };
        let token = state.token.take().unwrap();
        let backend = backend_for(order.provider)?;
        let label = order.provider.label();
        let result = if imported {
            backend.finish_activation(&token, &order.id).await
        } else {
            match backend.cancel_activation(&token, &order.id).await {
                Ok(CancelOutcome::Cancelled) => Ok(()),
                Ok(CancelOutcome::DeferredCooldown) => {
                    log::warn!(
                        "{label} 订单 {} 取消处于冷却期，跳过收尾（过期后平台自动退款）",
                        order.id
                    );
                    Ok(())
                }
                Err(error) => Err(error),
            }
        };
        if let Err(error) = result {
            log::warn!("{label} 订单 {} 收尾失败: {}", order.id, error);
            if self.emit_progress {
                progress(
                    app,
                    &self.flow_id,
                    &self.email,
                    "order-close-failed",
                    Some(order.provider),
                    Some(&order),
                    None,
                );
            }
            return Err(format!(
                "{label} 订单 {} 收尾失败，请在 {label} 检查订单状态。{}",
                order.id, error
            ));
        }
        Ok(())
    }
}

async fn poll_code(
    app: AppHandle,
    flow_id: String,
    window_label: String,
    email: String,
    emit_progress: bool,
    token: String,
    order: SmsOrder,
    stopped: watch::Receiver<bool>,
) -> Result<CodePollOutcome, String> {
    let backend = backend_for(order.provider)?;
    poll_code_with(
        backend,
        &token,
        &order,
        SMS_WAIT_STAGE_TIMEOUT,
        SMS_POLL_INTERVAL,
        stopped,
        || {
            if emit_progress {
                progress(
                    &app,
                    &flow_id,
                    &email,
                    "resending-sms",
                    Some(order.provider),
                    Some(&order),
                    None,
                );
            }
            if let Some(window) = app.get_webview_window(&window_label) {
                let _ = window.eval(format!(
                    "if (self === top && location.origin === '{}') window.__codexResendSms?.();",
                    super::LOGIN_ORIGIN
                ));
            }
        },
        |received| {
            if emit_progress {
                progress(
                    &app,
                    &flow_id,
                    &email,
                    "sms",
                    Some(received.provider),
                    Some(received),
                    None,
                );
            }
        },
    )
    .await
}

async fn poll_code_with(
    backend: SmsBackend<'_>,
    token: &str,
    initial_order: &SmsOrder,
    stage_timeout: Duration,
    poll_interval: Duration,
    mut stopped: watch::Receiver<bool>,
    mut on_resend: impl FnMut(),
    mut on_code: impl FnMut(&SmsOrder),
) -> Result<CodePollOutcome, String> {
    if *stopped.borrow() {
        return Ok(CodePollOutcome::Stopped);
    }
    let remaining = (initial_order.expires_at - time::OffsetDateTime::now_utc().unix_timestamp())
        .max(0) as u64;
    let order_deadline = tokio::time::sleep(Duration::from_secs(remaining));
    tokio::pin!(order_deadline);

    let mut resent = false;
    let mut stage_deadline = tokio::time::Instant::now() + stage_timeout;
    loop {
        let order = tokio::select! {
            biased;
            _ = stopped.changed() => return Ok(CodePollOutcome::Stopped),
            _ = tokio::time::sleep_until(stage_deadline) => {
                if !resent {
                    resent = true;
                    on_resend();
                    stage_deadline = tokio::time::Instant::now() + stage_timeout;
                    continue;
                }
                return Ok(CodePollOutcome::RestartRequired);
            }
            _ = &mut order_deadline => return Ok(CodePollOutcome::RestartRequired),
            order = backend.read_activation(token, initial_order) => order?,
        };
        if let Some(code) = order.code.clone() {
            on_code(&order);
            return Ok(CodePollOutcome::Code(code));
        }
        if !order.pending {
            return Ok(CodePollOutcome::RestartRequired);
        }
        tokio::select! {
            biased;
            _ = stopped.changed() => return Ok(CodePollOutcome::Stopped),
            _ = tokio::time::sleep_until(stage_deadline) => {
                if !resent {
                    resent = true;
                    on_resend();
                    stage_deadline = tokio::time::Instant::now() + stage_timeout;
                    continue;
                }
                return Ok(CodePollOutcome::RestartRequired);
            }
            _ = &mut order_deadline => return Ok(CodePollOutcome::RestartRequired),
            _ = tokio::time::sleep(poll_interval) => {}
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
                if request.is_empty() {
                    continue;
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

    async fn mock_smspool_router(
        handler: impl Fn(&str, &str, usize) -> (u16, String) + Send + Sync + 'static,
    ) -> (
        smspool::Api,
        Arc<StdMutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = smspool::Api::new(
            smspool::client_builder().no_proxy().build().unwrap(),
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        let requests = Arc::new(StdMutex::new(Vec::new()));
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
                    if let Some(pos) = raw.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                if raw.is_empty() {
                    continue;
                }
                let headers = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                let content_length = headers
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
                let body =
                    String::from_utf8_lossy(&raw[header_end..header_end + content_length]).into_owned();
                let path = headers
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                count += 1;
                captured.lock().unwrap().push((path.clone(), body.clone()));
                let (status, resp_body) = handler(&path, &body, count);
                let response = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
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

    fn sample_order(provider: SmsProvider, id: &str, phone: &str) -> SmsOrder {
        SmsOrder {
            provider,
            id: id.into(),
            phone: phone.into(),
            price: 0.06,
            expires_at: 1893456000,
            country: "12".into(),
            operator: "3".into(),
            code: None,
            pending: true,
        }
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

        let sms = AutomaticSms::new(
            "flow-1".into(),
            "codex-account-login-1".into(),
            "demo@example.org".into(),
            false,
            HashSet::new(),
        );
        let backend = SmsBackend::Fivesim(&api);
        let first = sms
            .phone_with(backend, || Ok("tok".into()), |_, _| {})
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
            .replace_phone_with(backend, || Ok("tok".into()), |_, _| {})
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
        assert_eq!(sms.state.lock().await.order.as_ref().unwrap().id, "102");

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

        let sms = AutomaticSms::new(
            "flow-2".into(),
            "codex-account-login-2".into(),
            "demo@example.org".into(),
            false,
            HashSet::new(),
        );
        let backend = SmsBackend::Fivesim(&api);
        assert_eq!(
            sms.phone_with(backend, || Ok("tok".into()), |_, _| {})
                .await
                .unwrap()
                .unwrap()
                .phone,
            "+48501234567"
        );
        let error = sms
            .replace_phone_with(backend, || Ok("tok".into()), |_, _| {})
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

    #[tokio::test]
    async fn sms_poll_resends_after_first_timeout_and_accepts_code_in_second_window() {
        let resent_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let resent_for_server = Arc::clone(&resent_flag);
        let (api, _, task) = mock_router(move |path, _| match path {
            "/v1/user/check/301" => {
                let sms = if resent_for_server.load(std::sync::atomic::Ordering::SeqCst) {
                    serde_json::json!([{ "code": "654321" }])
                } else {
                    serde_json::Value::Null
                };
                (
                    200,
                    serde_json::json!({
                        "id": 301,
                        "phone": "+48501234567",
                        "price": 0.072,
                        "country": "poland",
                        "operator": "virtual58",
                        "expires": "2030-01-01T00:00:00Z",
                        "status": if sms.is_null() { "PENDING" } else { "RECEIVED" },
                        "sms": sms
                    })
                    .to_string(),
                )
            }
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let (_tx, rx) = watch::channel(false);
        let mut resend_calls = 0usize;
        let mut code_callbacks = 0usize;
        let order = sample_order(SmsProvider::Fivesim, "301", "+48501234567");
        let outcome = poll_code_with(
            SmsBackend::Fivesim(&api),
            "tok",
            &order,
            Duration::from_millis(90),
            Duration::from_millis(25),
            rx,
            || {
                resend_calls += 1;
                resent_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            },
            |_| {
                code_callbacks += 1;
            },
        )
        .await
        .unwrap();

        task.abort();
        assert_eq!(outcome, CodePollOutcome::Code("654321".into()));
        assert_eq!(resend_calls, 1);
        assert_eq!(code_callbacks, 1);
    }

    #[tokio::test]
    async fn sms_poll_requests_restart_after_second_timeout_and_cancels_order_excluding_route() {
        let (api, requests, task) = mock_router(|path, _| match path {
            "/v1/guest/prices?product=openai" => (200, sample_prices()),
            "/v1/guest/countries" => (200, sample_countries()),
            "/v1/user/buy/activation/poland/virtual58/openai" => (
                200,
                activation_json(401, "+48501234567", "poland", "virtual58", 0.072),
            ),
            "/v1/user/check/401" => (
                200,
                activation_json(401, "+48501234567", "poland", "virtual58", 0.072),
            ),
            "/v1/user/cancel/401" => (
                200,
                activation_json(401, "+48501234567", "poland", "virtual58", 0.072),
            ),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let sms = AutomaticSms::new(
            "flow-3".into(),
            "codex-account-login-3".into(),
            "demo@example.org".into(),
            false,
            HashSet::new(),
        );
        let backend = SmsBackend::Fivesim(&api);
        sms.phone_with(backend, || Ok("tok".into()), |_, _| {})
            .await
            .unwrap();

        let (_tx, rx) = watch::channel(false);
        let mut resend_calls = 0usize;
        let order = sms.state.lock().await.order.clone().unwrap();
        let outcome = poll_code_with(
            backend,
            "tok",
            &order,
            Duration::from_millis(70),
            Duration::from_millis(20),
            rx,
            || {
                resend_calls += 1;
            },
            |_| panic!("no sms should arrive"),
        )
        .await
        .unwrap();
        assert_eq!(outcome, CodePollOutcome::RestartRequired);
        assert_eq!(resend_calls, 1);

        let mut progress_phases = Vec::new();
        let excluded = sms
            .cancel_for_restart_with(backend, |phase, _| progress_phases.push(phase.to_string()))
            .await
            .unwrap();

        task.abort();
        assert_eq!(progress_phases, vec!["restarting-sms-timeout"]);
        assert!(excluded.contains(&("poland".into(), "virtual58".into())));
        assert!(requests
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/v1/user/cancel/401"));
    }

    #[tokio::test]
    async fn smspool_replaces_rejected_phone_even_when_cancel_hits_cooldown() {
        let (api, requests, task) = mock_smspool_router(|path, body, _| match path {
            "/sms/all_stock" => (
                200,
                serde_json::json!([[
                    { "country": 39, "country_name": "Colombia", "pool": 12, "stock": 100, "price": "0.05" },
                    { "country": 12, "country_name": "Philippines", "pool": 3, "stock": 200, "price": "0.06" }
                ]])
                .to_string(),
            ),
            "/request/success_rate" => (
                200,
                serde_json::json!([
                    { "country_id": 39, "short_name": "CO", "success_rate": 30 },
                    { "country_id": 12, "short_name": "PH", "success_rate": 53 }
                ])
                .to_string(),
            ),
            "/purchase/sms" if body.contains("country=39") => (
                200,
                serde_json::json!({
                    "success": 1,
                    "number": 573001234567_u64,
                    "cc": "57",
                    "phonenumber": "3001234567",
                    "order_id": "ORDCO01",
                    "pool": 12,
                    "expiration": 1893456000,
                    "cost": "0.05"
                })
                .to_string(),
            ),
            "/sms/cancel" if body.contains("orderid=ORDCO01") => (
                400,
                serde_json::json!({
                    "success": 0,
                    "message": "Your order cannot be cancelled yet, please try again later."
                })
                .to_string(),
            ),
            "/purchase/sms" if body.contains("country=12") => (
                200,
                serde_json::json!({
                    "success": 1,
                    "number": 639171234567_u64,
                    "cc": "63",
                    "phonenumber": "9171234567",
                    "order_id": "ORDPH02",
                    "pool": 3,
                    "expiration": 1893456000,
                    "cost": "0.06"
                })
                .to_string(),
            ),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let sms = AutomaticSms::new(
            "flow-sp-1".into(),
            "codex-account-login-sp-1".into(),
            "demo@example.org".into(),
            false,
            HashSet::new(),
        );
        let backend = SmsBackend::Smspool(&api);
        let first = sms
            .phone_with(backend, || Ok("sp-key".into()), |_, _| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first,
            PhoneTarget {
                phone: "+573001234567".into(),
                iso: Some("CO".into()),
                prefix: Some("+57".into()),
            }
        );

        let second = sms
            .replace_phone_with(backend, || Ok("sp-key".into()), |_, _| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            second,
            PhoneTarget {
                phone: "+639171234567".into(),
                iso: Some("PH".into()),
                prefix: Some("+63".into()),
            }
        );
        assert_eq!(sms.state.lock().await.order.as_ref().unwrap().id, "ORDPH02");

        task.abort();
        let paths: Vec<String> = requests
            .lock()
            .unwrap()
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert!(paths.contains(&"/sms/cancel".to_string()));
        assert_eq!(
            paths.iter().filter(|p| p.as_str() == "/purchase/sms").count(),
            2
        );
    }

    #[tokio::test]
    async fn smspool_timeout_resends_then_restarts_with_excluded_route_on_cooldown() {
        let (api, _, task) = mock_smspool_router(|path, body, _| match path {
            "/sms/all_stock" => (
                200,
                serde_json::json!([[
                    { "country": 39, "country_name": "Colombia", "pool": 12, "stock": 100, "price": "0.05" }
                ]])
                .to_string(),
            ),
            "/request/success_rate" => (
                200,
                serde_json::json!([
                    { "country_id": 39, "short_name": "CO", "success_rate": 30 }
                ])
                .to_string(),
            ),
            "/purchase/sms" => (
                200,
                serde_json::json!({
                    "success": 1,
                    "number": 573001234567_u64,
                    "cc": "57",
                    "phonenumber": "3001234567",
                    "order_id": "ORDTIMEOUT",
                    "pool": 12,
                    "expiration": 1893456000,
                    "cost": "0.05"
                })
                .to_string(),
            ),
            "/sms/check" if body.contains("orderid=ORDTIMEOUT") => (
                200,
                serde_json::json!({
                    "status": 1,
                    "resend": 0,
                    "expiration": 1893456000,
                    "time_left": 1170
                })
                .to_string(),
            ),
            "/sms/cancel" if body.contains("orderid=ORDTIMEOUT") => (
                400,
                serde_json::json!({
                    "success": 0,
                    "message": "Your order cannot be cancelled yet, please try again later."
                })
                .to_string(),
            ),
            other => panic!("unexpected path: {other}"),
        })
        .await;

        let sms = AutomaticSms::new(
            "flow-sp-2".into(),
            "codex-account-login-sp-2".into(),
            "demo@example.org".into(),
            false,
            HashSet::new(),
        );
        let backend = SmsBackend::Smspool(&api);
        sms.phone_with(backend, || Ok("sp-key".into()), |_, _| {})
            .await
            .unwrap();

        let (_tx, rx) = watch::channel(false);
        let mut resend_calls = 0usize;
        let order = sms.state.lock().await.order.clone().unwrap();
        let outcome = poll_code_with(
            backend,
            "sp-key",
            &order,
            Duration::from_millis(70),
            Duration::from_millis(20),
            rx,
            || resend_calls += 1,
            |_| panic!("no sms should arrive"),
        )
        .await
        .unwrap();
        assert_eq!(outcome, CodePollOutcome::RestartRequired);
        assert_eq!(resend_calls, 1);

        let excluded = sms
            .cancel_for_restart_with(backend, |_, _| {})
            .await
            .unwrap();
        task.abort();
        assert!(excluded.contains(&("39".into(), "12".into())));
    }
}
