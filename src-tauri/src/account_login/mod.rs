mod automatic_sms;
mod credentials_config;
mod fivesim;
#[cfg(windows)]
mod fivesim_config;
mod sms_provider;
mod smspool;
mod smspool_config;
mod totp;

use std::collections::{HashMap, HashSet};
#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use tauri::{
    ipc::Invoke, AppHandle, Emitter, Manager, State, Url, WebviewWindow, WebviewWindowBuilder,
    WindowEvent, Wry,
};
use tokio::sync::mpsc;

use crate::{
    account_service, auth,
    models::{
        AccountSourceKind, AccountSummary, AuthJsonImportInput, ImportAccountFailure,
        ImportAccountsResult,
    },
    AppState,
};
use totp::Authenticator;

pub(crate) const WINDOW_LABEL: &str = "codex-account-login";
const WINDOW_LABEL_PREFIX: &str = "codex-account-login-";
const AUTO_RELOGIN_FINISHED_EVENT: &str = "auto-relogin-finished";
const LOGIN_ORIGIN: &str = "https://auth.openai.com";
const FORMAT_ERROR: &str = "请按 邮箱----密码----2FA 密钥 的格式输入账号（每行一个）";
const BUSY_ERROR: &str = "已有账号授权流程正在进行，请先完成或取消后再操作。";
const WINDOW_WIDTH: f64 = 520.0;
const WINDOW_HEIGHT: f64 = 760.0;

pub(crate) fn is_login_window_label(label: &str) -> bool {
    label == WINDOW_LABEL || label.starts_with(WINDOW_LABEL_PREFIX)
}

#[derive(Clone)]
struct Credentials {
    account_email: String,
    email: Option<String>,
    password: Option<String>,
    authenticator: Authenticator,
    totp_requested: bool,
}

impl Credentials {
    fn parse(line: &str) -> Result<Self, String> {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        let (email, rest) = trimmed.split_once("----").ok_or(FORMAT_ERROR)?;
        let (password, secret) = rest.rsplit_once("----").ok_or(FORMAT_ERROR)?;
        let email = email.trim();
        if email.is_empty() || password.is_empty() || trimmed.contains(['\r', '\n']) {
            return Err(FORMAT_ERROR.into());
        }
        Ok(Self {
            account_email: email.to_owned(),
            email: Some(email.to_owned()),
            password: Some(password.to_owned()),
            authenticator: Authenticator::from_base32(secret)?,
            totp_requested: false,
        })
    }

    fn parse_many(input: &str) -> Result<Vec<Self>, String> {
        let non_empty: Vec<(usize, &str)> = input
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().trim_start_matches('\u{feff}').is_empty())
            .collect();
        if non_empty.is_empty() {
            return Err(FORMAT_ERROR.into());
        }
        let multi = non_empty.len() > 1;
        let mut parsed = Vec::with_capacity(non_empty.len());
        for (index, line) in non_empty {
            match Self::parse(line) {
                Ok(credentials) => parsed.push(credentials),
                Err(error) => {
                    return Err(if multi {
                        format!("第 {} 行: {error}", index + 1)
                    } else {
                        error
                    });
                }
            }
        }
        Ok(parsed)
    }

    fn current_code(&self) -> Option<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        Some(self.authenticator.code_at(now.as_secs()))
    }

    fn value_for(&mut self, field: Field) -> Option<String> {
        match field {
            Field::Email => self.email.take(),
            Field::Password => self.password.take(),
            Field::Totp => {
                if std::mem::replace(&mut self.totp_requested, true) {
                    None
                } else {
                    self.current_code()
                }
            }
            Field::Phone | Field::Sms | Field::Rejected => None,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Field {
    Email,
    Password,
    Totp,
    Phone,
    Sms,
    Rejected,
}

enum WindowOutcome {
    Callback(String),
    Closed,
    RestartForSmsTimeout,
    Error(String),
}

struct LoginFlow {
    id: String,
    attempt_id: String,
    window_label: String,
    email: String,
    reauthorize_account_id: Option<String>,
    key: String,
    credentials: Mutex<Credentials>,
    sms: automatic_sms::AutomaticSms,
    finished: mpsc::UnboundedSender<WindowOutcome>,
}

struct BatchLoginItem {
    credentials: Credentials,
    reauthorize_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AutoReloginTarget {
    account_id: String,
    email: String,
    normalized_email: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoReloginFinishedEvent {
    updated_count: usize,
    failed_count: usize,
    cancelled_count: usize,
    emails: Vec<String>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CredentialImportResult {
    #[serde(flatten)]
    imported: ImportAccountsResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    order_warning: Option<String>,
}

#[derive(Default)]
struct SessionInner {
    active: bool,
    cancelled: bool,
    flows: HashMap<String, Arc<LoginFlow>>,
    flow_order: Vec<String>,
    paused_auto_emails: HashSet<String>,
    in_flight_auto_emails: HashSet<String>,
    pending_auto_targets: HashMap<String, AutoReloginTarget>,
    missing_config_emails: HashSet<String>,
    last_config_fingerprint: Option<credentials_config::ConfigFingerprint>,
}

#[derive(Default)]
pub(crate) struct LoginSession {
    inner: Mutex<SessionInner>,
    has_paused_or_missing: AtomicBool,
}

impl LoginSession {
    fn is_cancelled(&self) -> bool {
        self.inner.lock().unwrap().cancelled
    }

    fn remove_flow(&self, label: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.flows.remove(label);
        inner.flow_order.retain(|item| item != label);
    }

    fn sync_paused_flag(&self, inner: &SessionInner) {
        self.has_paused_or_missing.store(
            !inner.paused_auto_emails.is_empty() || !inner.missing_config_emails.is_empty(),
            Ordering::Relaxed,
        );
    }

    fn reset_auto_relogin_config_state(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.paused_auto_emails.clear();
        inner.missing_config_emails.clear();
        inner.last_config_fingerprint = None;
        self.sync_paused_flag(&inner);
    }

    fn take_pending_auto_targets(&self) -> Vec<AutoReloginTarget> {
        let mut inner = self.inner.lock().unwrap();
        if inner.active || inner.pending_auto_targets.is_empty() {
            return Vec::new();
        }
        let drained = std::mem::take(&mut inner.pending_auto_targets);
        let targets: Vec<AutoReloginTarget> = drained
            .into_values()
            .filter(|target| {
                !inner.paused_auto_emails.contains(&target.normalized_email)
                    && !inner.in_flight_auto_emails.contains(&target.normalized_email)
            })
            .collect();
        for target in &targets {
            inner
                .in_flight_auto_emails
                .insert(target.normalized_email.clone());
        }
        targets
    }
}

struct SessionGuard<'a>(&'a LoginSession);

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.inner.lock().unwrap();
        inner.active = false;
        inner.cancelled = false;
        inner.flows.clear();
        inner.flow_order.clear();
    }
}

struct InFlightAutoGuard {
    app: AppHandle,
    emails: Vec<String>,
}

impl InFlightAutoGuard {
    fn new(app: AppHandle, emails: Vec<String>) -> Self {
        Self { app, emails }
    }

    fn disarm(&mut self) {
        self.emails.clear();
    }
}

impl Drop for InFlightAutoGuard {
    fn drop(&mut self) {
        if self.emails.is_empty() {
            return;
        }
        let session = self.app.state::<LoginSession>();
        let mut inner = session.inner.lock().unwrap();
        for email in &self.emails {
            inner.in_flight_auto_emails.remove(email);
        }
    }
}

enum FlowOutcome {
    Imported {
        email: String,
        result: ImportAccountsResult,
        order_warning: Option<String>,
    },
    Cancelled {
        email: String,
        order_warning: Option<String>,
    },
    Failed {
        email: String,
        error: String,
        order_warning: Option<String>,
    },
}

#[tauri::command]
pub(crate) fn current_login_totp(
    session: State<'_, LoginSession>,
    flow_id: Option<String>,
) -> Option<String> {
    let flow = {
        let guard = session.inner.lock().unwrap();
        if let Some(id) = flow_id.as_deref() {
            guard.flows.values().find(|flow| flow.id == id).cloned()
        } else {
            guard
                .flow_order
                .iter()
                .find_map(|label| guard.flows.get(label).cloned())
        }
    }?;
    let code = flow.credentials.lock().unwrap().current_code();
    code
}

#[tauri::command]
pub(crate) async fn cancel_credential_login(
    app: AppHandle,
    session: State<'_, LoginSession>,
) -> Result<(), String> {
    let flows: Vec<Arc<LoginFlow>> = {
        let mut inner = session.inner.lock().unwrap();
        inner.cancelled = true;
        inner.pending_auto_targets.clear();
        inner.flows.values().cloned().collect()
    };
    for flow in flows {
        flow.sms.stop();
        let _ = flow.finished.send(WindowOutcome::Closed);
        if let Some(window) = app.get_webview_window(&flow.window_label) {
            let _ = window.destroy();
        }
    }
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.destroy();
    }
    Ok(())
}

// Keep the external page out of the main window's application commands.
pub(crate) fn isolate_window(
    main: impl Fn(Invoke<Wry>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<Wry>) -> bool + Send + Sync + 'static {
    let login: fn(Invoke<Wry>) -> bool = tauri::generate_handler![request_login_field];
    move |invoke| {
        if is_login_window_label(invoke.message.webview_ref().label()) {
            login(invoke)
        } else {
            main(invoke)
        }
    }
}

#[tauri::command]
async fn request_login_field(
    app: AppHandle,
    window: WebviewWindow,
    session: State<'_, LoginSession>,
    field: Field,
    page_id: String,
    login_key: String,
) -> Result<(), String> {
    let url = window.url().map_err(|e| e.to_string())?;
    if url.origin().ascii_serialization() != LOGIN_ORIGIN {
        return Ok(());
    }
    let Some(flow) = session.inner.lock().unwrap().flows.get(window.label()).cloned() else {
        return Ok(());
    };
    if login_key != flow.key {
        return Ok(());
    }
    let delivery: Result<Option<(String, Option<serde_json::Value>)>, String> = match field {
        Field::Phone => flow.sms.phone(&app).await.map(|opt| {
            opt.map(|target| {
                (
                    target.phone,
                    Some(serde_json::json!({ "iso": target.iso, "prefix": target.prefix })),
                )
            })
        }),
        Field::Sms => match flow.sms.code(&app).await {
            Ok(automatic_sms::CodePollOutcome::Code(code)) => Ok(Some((code, None))),
            Ok(automatic_sms::CodePollOutcome::Stopped) => Ok(None),
            Ok(automatic_sms::CodePollOutcome::RestartRequired) => {
                let _ = flow.finished.send(WindowOutcome::RestartForSmsTimeout);
                return Ok(());
            }
            Err(error) => Err(error),
        },
        Field::Rejected => flow.sms.replace_phone(&app).await.map(|opt| {
            opt.map(|target| {
                (
                    target.phone,
                    Some(serde_json::json!({ "iso": target.iso, "prefix": target.prefix })),
                )
            })
        }),
        _ => Ok(flow
            .credentials
            .lock()
            .unwrap()
            .value_for(field)
            .map(|value| (value, None))),
    };
    let delivery = match delivery {
        Ok(value) => value,
        Err(error) => {
            let _ = flow.finished.send(WindowOutcome::Error(error.clone()));
            return Err(error);
        }
    };
    if let Some((value, meta)) = delivery {
        // Deliver only to the current top document, never to an IPC caller in a frame.
        let payload = match meta {
            Some(meta) => serde_json::json!([field, value, page_id, meta]),
            None => serde_json::json!([field, value, page_id]),
        };
        window
            .eval(format!(
                "if (self === top && location.origin === '{LOGIN_ORIGIN}') window.__codexFill?.(...{payload});"
            ))
            .map_err(|_| "未能填写登录信息".to_string())?;
    }
    Ok(())
}

fn is_callback(url: &Url, redirect: &Url) -> bool {
    url.origin() == redirect.origin() && url.path() == redirect.path()
}

fn monitor_bounds(app: &AppHandle) -> (f64, f64, f64, f64) {
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let scale = monitor.scale_factor().max(1.0);
        let pos = monitor.position();
        let size = monitor.size();
        return (
            pos.x as f64 / scale,
            pos.y as f64 / scale,
            (size.width as f64 / scale).max(WINDOW_WIDTH),
            (size.height as f64 / scale).max(WINDOW_HEIGHT),
        );
    }
    (0.0, 0.0, 1600.0, 900.0)
}

fn window_positions(
    total: usize,
    origin_x: f64,
    origin_y: f64,
    screen_width: f64,
    screen_height: f64,
) -> Vec<Option<(f64, f64)>> {
    if total <= 1 {
        return vec![None; total];
    }
    let margin = 24.0;
    let gap = 16.0;
    let cols = ((screen_width / (WINDOW_WIDTH + gap)).floor() as usize).max(1);
    let usable_w = (screen_width - WINDOW_WIDTH - margin * 2.0).max(0.0);
    let usable_h = (screen_height - WINDOW_HEIGHT - margin * 2.0).max(0.0);
    let mut positions = Vec::with_capacity(total);
    for index in 0..total {
        let col = index % cols;
        let row = index / cols;
        let (x, y) = if total <= cols {
            let total_w = total as f64 * WINDOW_WIDTH + (total - 1) as f64 * gap;
            let start_x = ((screen_width - total_w) / 2.0).max(margin);
            let x = start_x + col as f64 * (WINDOW_WIDTH + gap);
            let y = ((screen_height - WINDOW_HEIGHT) / 2.0).max(margin);
            (origin_x + x, origin_y + y)
        } else {
            let step_x = if cols > 1 {
                usable_w / (cols - 1) as f64
            } else {
                0.0
            };
            let cascade_x = (row as f64 * 28.0) % 140.0;
            let x = (margin + col as f64 * step_x + cascade_x).min(margin + usable_w);
            let y = if usable_h > 0.0 {
                margin + (row as f64 * 44.0) % usable_h
            } else {
                margin
            };
            (origin_x + x, origin_y + y)
        };
        positions.push(Some((x, y)));
    }
    positions
}

#[cfg(not(target_os = "macos"))]
fn login_profiles_root(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|dir| dir.join("login-profiles"))
        .map_err(|error| format!("无法获取登录缓存目录: {error}"))
}

#[cfg(not(target_os = "macos"))]
fn cleanup_stale_profiles_async(root: PathBuf, keep: HashSet<String>) {
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if keep.contains(&name) {
                continue;
            }
            let _ = std::fs::remove_dir_all(entry.path());
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn cleanup_profile_dir_async(dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        for delay_ms in [400_u64, 1_000, 2_000, 4_000] {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let target = dir.clone();
            let removed = tauri::async_runtime::spawn_blocking(move || {
                if !target.exists() {
                    return true;
                }
                std::fs::remove_dir_all(&target).is_ok()
            })
            .await
            .unwrap_or(false);
            if removed {
                break;
            }
        }
    });
}

async fn login_window(
    app: &AppHandle,
    session: &LoginSession,
    window_build_lock: &tokio::sync::Mutex<()>,
    flow: &LoginFlow,
    mut receiver: mpsc::UnboundedReceiver<WindowOutcome>,
    prepared: crate::models::PreparedOauthLogin,
    expires_at: i64,
    position: Option<(f64, f64)>,
    index: usize,
    total: usize,
) -> WindowOutcome {
    if session.is_cancelled() {
        return WindowOutcome::Closed;
    }
    let redirect = match Url::parse(&prepared.redirect_uri) {
        Ok(url) => url,
        Err(error) => return WindowOutcome::Error(error.to_string()),
    };
    let start = match Url::parse(&prepared.auth_url) {
        Ok(url) => url,
        Err(error) => return WindowOutcome::Error(error.to_string()),
    };
    let title = if total > 1 {
        format!("Codex · {} ({}/{})", flow.email, index + 1, total)
    } else {
        format!("Codex · {}", flow.email)
    };
    #[cfg(not(target_os = "macos"))]
    let profile_dir = {
        let root = match login_profiles_root(app) {
            Ok(root) => root,
            Err(error) => return WindowOutcome::Error(error),
        };
        let dir = root.join(&flow.attempt_id);
        let dir_for_create = dir.clone();
        match tauri::async_runtime::spawn_blocking(move || {
            crate::store_lock::private_dir(&dir_for_create)
        })
        .await
        {
            Ok(Ok(())) => dir,
            Ok(Err(error)) => return WindowOutcome::Error(error),
            Err(error) => return WindowOutcome::Error(format!("准备独立浏览器目录失败: {error}")),
        }
    };

    let sender = flow.finished.clone();
    let callback = sender.clone();
    let app_for_build = app.clone();
    let label_for_build = flow.window_label.clone();
    let script = include_str!("login.js").replace("__CODEX_LOGIN_KEY__", &flow.key);
    #[cfg(not(target_os = "macos"))]
    let profile_for_build = profile_dir.clone();

    let window = {
        let _build_guard = window_build_lock.lock().await;
        if session.is_cancelled() {
            #[cfg(not(target_os = "macos"))]
            cleanup_profile_dir_async(profile_dir);
            return WindowOutcome::Closed;
        }
        tauri::async_runtime::spawn_blocking(move || {
            let mut builder = WebviewWindowBuilder::new(
                &app_for_build,
                &label_for_build,
                tauri::WebviewUrl::External(start),
            )
            .title(title)
            .inner_size(WINDOW_WIDTH, WINDOW_HEIGHT)
            .incognito(true)
            .initialization_script(script)
            .on_navigation(move |url| {
                if is_callback(url, &redirect) {
                    let _ = callback.send(WindowOutcome::Callback(url.to_string()));
                    return false;
                }
                true
            });
            if let Some((x, y)) = position {
                builder = builder.position(x, y);
            }
            #[cfg(not(target_os = "macos"))]
            {
                builder = builder.data_directory(profile_for_build);
            }
            builder
                .build()
                .map_err(|e| format!("打开登录窗口失败: {e}"))
        })
        .await
        .map_err(|e| format!("打开登录窗口失败: {e}"))
    };

    let window = match window {
        Ok(Ok(window)) => window,
        Ok(Err(error)) | Err(error) => {
            #[cfg(not(target_os = "macos"))]
            cleanup_profile_dir_async(profile_dir);
            return WindowOutcome::Error(error);
        }
    };

    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            let _ = sender.send(WindowOutcome::Closed);
        }
    });

    if session.is_cancelled() {
        let _ = window.destroy();
        #[cfg(not(target_os = "macos"))]
        cleanup_profile_dir_async(profile_dir);
        return WindowOutcome::Closed;
    }

    let remaining = expires_at - time::OffsetDateTime::now_utc().unix_timestamp();
    let result = tokio::time::timeout(
        Duration::from_secs(remaining.max(0) as u64),
        receiver.recv(),
    )
    .await;
    flow.sms.stop();
    if !matches!(result, Ok(Some(WindowOutcome::Closed))) {
        let _ = window.destroy();
    }
    #[cfg(not(target_os = "macos"))]
    cleanup_profile_dir_async(profile_dir);

    match result {
        Ok(Some(outcome)) => outcome,
        Ok(None) => WindowOutcome::Closed,
        Err(_) => WindowOutcome::Error("OAuth 授权已超时，请重新打开授权页面。".to_string()),
    }
}

async fn run_single_flow(
    app: &AppHandle,
    state: &AppState,
    session: &LoginSession,
    window_build_lock: &tokio::sync::Mutex<()>,
    flow_id: String,
    initial_attempt_id: String,
    item: BatchLoginItem,
    emit_progress: bool,
    position: Option<(f64, f64)>,
    index: usize,
    total: usize,
) -> FlowOutcome {
    let email = item.credentials.account_email.clone();
    let credentials_template = item.credentials;
    let reauthorize_account_id = item.reauthorize_account_id;
    let mut excluded_routes: HashSet<(String, String)> = HashSet::new();
    let mut next_attempt_id = Some(initial_attempt_id);

    loop {
        if session.is_cancelled() {
            if emit_progress {
                automatic_sms::progress(app, &flow_id, &email, "cancelled", None, None, None);
            }
            return FlowOutcome::Cancelled {
                email,
                order_warning: None,
            };
        }

        let (pending, prepared) = match auth::prepare_oauth_login(auth::oauth_redirect_port()) {
            Ok(pair) => pair,
            Err(error) => {
                if emit_progress {
                    automatic_sms::progress(
                        app,
                        &flow_id,
                        &email,
                        "failed",
                        None,
                        None,
                        Some(&error),
                    );
                }
                return FlowOutcome::Failed {
                    email,
                    error,
                    order_warning: None,
                };
            }
        };

        let attempt_id = next_attempt_id
            .take()
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let window_label = format!("{WINDOW_LABEL_PREFIX}{attempt_id}");
        let (finished, receiver) = mpsc::unbounded_channel();
        let flow = Arc::new(LoginFlow {
            id: flow_id.clone(),
            attempt_id,
            window_label: window_label.clone(),
            email: email.clone(),
            reauthorize_account_id: reauthorize_account_id.clone(),
            key: uuid::Uuid::new_v4().simple().to_string(),
            credentials: Mutex::new(credentials_template.clone()),
            sms: automatic_sms::AutomaticSms::new(
                flow_id.clone(),
                window_label.clone(),
                email.clone(),
                emit_progress,
                excluded_routes.clone(),
            ),
            finished,
        });

        {
            let mut inner = session.inner.lock().unwrap();
            if inner.cancelled {
                if emit_progress {
                    automatic_sms::progress(app, &flow_id, &email, "cancelled", None, None, None);
                }
                return FlowOutcome::Cancelled {
                    email,
                    order_warning: None,
                };
            }
            inner
                .flows
                .insert(flow.window_label.clone(), Arc::clone(&flow));
            inner.flow_order.push(flow.window_label.clone());
        }

        if emit_progress {
            automatic_sms::progress(app, &flow.id, &flow.email, "waiting", None, None, None);
        }

        let outcome = login_window(
            app,
            session,
            window_build_lock,
            &flow,
            receiver,
            prepared,
            pending.expires_at,
            position,
            index,
            total,
        )
        .await;

        session.remove_flow(&flow.window_label);

        if matches!(outcome, WindowOutcome::RestartForSmsTimeout) {
            if session.is_cancelled() {
                let order_warning = flow.sms.complete(app, false).await.err();
                if emit_progress {
                    automatic_sms::progress(
                        app,
                        &flow.id,
                        &flow.email,
                        "cancelled",
                        None,
                        None,
                        None,
                    );
                }
                return FlowOutcome::Cancelled {
                    email,
                    order_warning,
                };
            }
            match flow.sms.cancel_for_restart(app).await {
                Ok(next_excluded) => {
                    excluded_routes = next_excluded;
                    if session.is_cancelled() {
                        if emit_progress {
                            automatic_sms::progress(
                                app,
                                &flow.id,
                                &flow.email,
                                "cancelled",
                                None,
                                None,
                                None,
                            );
                        }
                        return FlowOutcome::Cancelled {
                            email,
                            order_warning: None,
                        };
                    }
                    continue;
                }
                Err(error) => {
                    if emit_progress {
                        automatic_sms::progress(
                            app,
                            &flow.id,
                            &flow.email,
                            "failed",
                            None,
                            None,
                            Some(&error),
                        );
                    }
                    return FlowOutcome::Failed {
                        email,
                        error,
                        order_warning: None,
                    };
                }
            }
        }

        let result = match outcome {
            WindowOutcome::Callback(callback_url) => {
                if emit_progress {
                    automatic_sms::progress(
                        app,
                        &flow.id,
                        &flow.email,
                        "importing",
                        None,
                        None,
                        None,
                    );
                }
                let import_result = async {
                    let tokens =
                        auth::complete_oauth_callback_login(&pending, &callback_url).await?;
                    if let Some(account_id) = flow.reauthorize_account_id.as_deref() {
                        account_service::reauthorize_account_under_auth_lock(
                            app, state, account_id, tokens,
                        )
                        .await
                    } else {
                        let serialized = serde_json::to_string(&tokens)
                            .map_err(|error| format!("序列化 OAuth 登录结果失败: {error}"))?;
                        account_service::import_auth_json_accounts_under_auth_lock(
                            app,
                            state,
                            vec![AuthJsonImportInput {
                                source: flow.email.clone(),
                                content: serialized,
                                label: None,
                            }],
                        )
                        .await
                    }
                }
                .await;
                match import_result {
                    Ok(imported) => {
                        if emit_progress {
                            if imported.imported_count + imported.updated_count > 0 {
                                automatic_sms::progress(
                                    app,
                                    &flow.id,
                                    &flow.email,
                                    "succeeded",
                                    None,
                                    None,
                                    None,
                                );
                            } else {
                                let first_error = imported
                                    .failures
                                    .first()
                                    .map(|failure| failure.error.as_str());
                                automatic_sms::progress(
                                    app,
                                    &flow.id,
                                    &flow.email,
                                    "failed",
                                    None,
                                    None,
                                    first_error,
                                );
                            }
                        }
                        Ok(Some(imported))
                    }
                    Err(error) => {
                        if emit_progress {
                            automatic_sms::progress(
                                app,
                                &flow.id,
                                &flow.email,
                                "failed",
                                None,
                                None,
                                Some(&error),
                            );
                        }
                        Err(error)
                    }
                }
            }
            WindowOutcome::Closed => {
                if emit_progress {
                    automatic_sms::progress(
                        app,
                        &flow.id,
                        &flow.email,
                        "cancelled",
                        None,
                        None,
                        None,
                    );
                }
                Ok(None)
            }
            WindowOutcome::Error(error) => {
                if emit_progress {
                    automatic_sms::progress(
                        app,
                        &flow.id,
                        &flow.email,
                        "failed",
                        None,
                        None,
                        Some(&error),
                    );
                }
                Err(error)
            }
            WindowOutcome::RestartForSmsTimeout => unreachable!(),
        };

        let imported = result
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .is_some_and(|result| result.imported_count + result.updated_count > 0);
        let order_warning = flow.sms.complete(app, imported).await.err();

        return match result {
            Ok(Some(result)) => FlowOutcome::Imported {
                email,
                result,
                order_warning,
            },
            Ok(None) => FlowOutcome::Cancelled {
                email,
                order_warning,
            },
            Err(error) => FlowOutcome::Failed {
                email,
                error,
                order_warning,
            },
        };
    }
}

fn aggregate_batch_outcomes(
    outcomes: Vec<FlowOutcome>,
) -> Result<Option<CredentialImportResult>, String> {
    if outcomes.len() == 1 {
        return match outcomes.into_iter().next().unwrap() {
            FlowOutcome::Imported {
                result,
                order_warning,
                ..
            } => Ok(Some(CredentialImportResult {
                imported: result,
                order_warning,
            })),
            FlowOutcome::Cancelled { order_warning, .. } => order_warning.map_or(Ok(None), Err),
            FlowOutcome::Failed {
                error,
                order_warning,
                ..
            } => Err(order_warning
                .map_or_else(|| error.clone(), |warning| format!("{error}。{warning}"))),
        };
    }

    let mut imported_count = 0usize;
    let mut updated_count = 0usize;
    let mut failures = Vec::new();
    let mut warnings = Vec::new();

    for outcome in outcomes {
        match outcome {
            FlowOutcome::Imported {
                result,
                order_warning,
                ..
            } => {
                imported_count += result.imported_count;
                updated_count += result.updated_count;
                failures.extend(result.failures);
                if let Some(warning) = order_warning {
                    warnings.push(warning);
                }
            }
            FlowOutcome::Cancelled { order_warning, .. } => {
                if let Some(warning) = order_warning {
                    warnings.push(warning);
                }
            }
            FlowOutcome::Failed {
                email,
                error,
                order_warning,
            } => {
                failures.push(ImportAccountFailure {
                    source: email,
                    error,
                });
                if let Some(warning) = order_warning {
                    warnings.push(warning);
                }
            }
        }
    }

    let order_warning = (!warnings.is_empty()).then(|| warnings.join("；"));
    let total_count = imported_count + updated_count + failures.len();
    if total_count == 0 {
        return order_warning.map_or(Ok(None), Err);
    }

    Ok(Some(CredentialImportResult {
        imported: ImportAccountsResult {
            total_count,
            imported_count,
            updated_count,
            failures,
        },
        order_warning,
    }))
}

async fn execute_login_batch(
    app: &AppHandle,
    state: &AppState,
    session: &LoginSession,
    items: Vec<BatchLoginItem>,
    emit_progress: bool,
) -> Result<Vec<FlowOutcome>, String> {
    let total = items.len();
    let (origin_x, origin_y, screen_w, screen_h) = monitor_bounds(app);
    let positions = window_positions(total, origin_x, origin_y, screen_w, screen_h);

    let mut tasks_setup = Vec::with_capacity(total);
    let mut active_ids = HashSet::with_capacity(total);

    for (index, item) in items.into_iter().enumerate() {
        let flow_id = uuid::Uuid::new_v4().simple().to_string();
        let attempt_id = flow_id.clone();
        active_ids.insert(attempt_id.clone());
        tasks_setup.push((flow_id, attempt_id, item, positions[index], index));
    }

    #[cfg(not(target_os = "macos"))]
    if let Ok(root) = login_profiles_root(app) {
        cleanup_stale_profiles_async(root, active_ids);
    }

    let window_build_lock = tokio::sync::Mutex::new(());
    let futures = tasks_setup
        .into_iter()
        .map(|(flow_id, attempt_id, item, position, index)| {
            run_single_flow(
                app,
                state,
                session,
                &window_build_lock,
                flow_id,
                attempt_id,
                item,
                emit_progress,
                position,
                index,
                total,
            )
        });

    Ok(join_all(futures).await)
}

fn contains_http_401(text: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_digit())
        .any(|part| part == "401")
}

pub(crate) fn is_deactivated_account_error(text: &str) -> bool {
    let normalized = text.to_ascii_lowercase();
    text.contains("账号被封禁")
        || normalized.contains("your openai account has been deactivated")
        || normalized.contains("account has been deactivated")
        || normalized.contains("account deactivated")
        || normalized.contains("deactivated_user")
        || (normalized.contains("deactivated") && normalized.contains("check your email"))
}

pub(crate) fn is_401_auth_error(text: &str) -> bool {
    if is_deactivated_account_error(text) {
        return false;
    }
    let normalized = text.to_ascii_lowercase();
    contains_http_401(text)
        || normalized.contains("unauthorized")
        || text.contains("授权快照已失效")
        || text.contains("登录令牌已过期")
}

fn is_account_401_auth_expired(account: &AccountSummary) -> bool {
    if matches!(account.source_kind, AccountSourceKind::Relay) {
        return false;
    }
    let errors = [
        account.usage_error.as_deref(),
        account.auth_refresh_error.as_deref(),
    ];
    if errors
        .into_iter()
        .flatten()
        .any(is_deactivated_account_error)
    {
        return false;
    }
    errors.into_iter().flatten().any(is_401_auth_error)
}

fn account_email_for_relogin(account: &AccountSummary) -> Option<String> {
    if let Some(email) = account
        .email
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(email.to_owned());
    }
    let label = account.label.trim();
    if label.contains('@') {
        Some(label.to_owned())
    } else {
        None
    }
}

fn collect_expired_relogin_targets(
    summaries: &[AccountSummary],
) -> (Vec<AutoReloginTarget>, Vec<String>) {
    let mut expired = Vec::new();
    let mut seen_expired = HashSet::new();
    let mut healthy = Vec::new();
    for account in summaries {
        if matches!(account.source_kind, AccountSourceKind::Relay) {
            continue;
        }
        let Some(email) = account_email_for_relogin(account) else {
            continue;
        };
        let normalized = email.to_ascii_lowercase();
        if is_account_401_auth_expired(account) {
            if seen_expired.insert(normalized.clone()) {
                expired.push(AutoReloginTarget {
                    account_id: account.id.clone(),
                    email,
                    normalized_email: normalized,
                });
            }
        } else {
            healthy.push(normalized);
        }
    }
    healthy.retain(|email| !seen_expired.contains(email));
    (expired, healthy)
}

fn parse_credential_map(content: &str) -> HashMap<String, Credentials> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(credentials) = Credentials::parse(trimmed) {
            map.insert(credentials.account_email.to_ascii_lowercase(), credentials);
        }
    }
    map
}

fn sync_config_fingerprint_locked(
    inner: &mut SessionInner,
    fingerprint: Option<credentials_config::ConfigFingerprint>,
) {
    if inner.last_config_fingerprint != fingerprint {
        inner.last_config_fingerprint = fingerprint;
        inner.paused_auto_emails.clear();
        inner.missing_config_emails.clear();
    }
}

fn enqueue_or_start_auto_relogin(
    app: &AppHandle,
    targets: Vec<AutoReloginTarget>,
    healthy_emails: Vec<String>,
    reset_paused: bool,
) {
    let session = app.state::<LoginSession>();
    if targets.is_empty() {
        if session.has_paused_or_missing.load(Ordering::Relaxed) && !healthy_emails.is_empty() {
            let mut inner = session.inner.lock().unwrap();
            for email in healthy_emails {
                inner.paused_auto_emails.remove(&email);
            }
            session.sync_paused_flag(&inner);
        }
        return;
    }

    let fingerprint = if reset_paused {
        None
    } else {
        credentials_config::path(app)
            .ok()
            .and_then(|path| credentials_config::fingerprint(&path))
    };

    let to_spawn: Vec<AutoReloginTarget> = {
        let mut inner = session.inner.lock().unwrap();
        for email in healthy_emails {
            inner.paused_auto_emails.remove(&email);
        }
        if reset_paused {
            inner.paused_auto_emails.clear();
            inner.missing_config_emails.clear();
        } else {
            sync_config_fingerprint_locked(&mut inner, fingerprint);
        }

        let eligible: Vec<AutoReloginTarget> = targets
            .into_iter()
            .filter(|target| {
                !inner.paused_auto_emails.contains(&target.normalized_email)
                    && !inner
                        .in_flight_auto_emails
                        .contains(&target.normalized_email)
                    && !inner
                        .pending_auto_targets
                        .contains_key(&target.normalized_email)
                    && (reset_paused
                        || !inner
                            .missing_config_emails
                            .contains(&target.normalized_email))
            })
            .collect();

        session.sync_paused_flag(&inner);

        if eligible.is_empty() {
            return;
        }

        if inner.active {
            for target in eligible {
                inner
                    .pending_auto_targets
                    .insert(target.normalized_email.clone(), target);
            }
            return;
        }

        for target in &eligible {
            inner
                .in_flight_auto_emails
                .insert(target.normalized_email.clone());
        }
        eligible
    };

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_auto_relogin_task(app_handle, to_spawn).await;
    });
}

pub(crate) fn trigger_auto_relogin_from_summaries(
    app: &AppHandle,
    summaries: &[AccountSummary],
    is_manual_refresh: bool,
) {
    let (expired, healthy) = collect_expired_relogin_targets(summaries);
    enqueue_or_start_auto_relogin(app, expired, healthy, is_manual_refresh);
}

pub(crate) fn trigger_auto_relogin_for_proxy_401(
    app: &AppHandle,
    account_id: String,
    email: String,
) {
    let trimmed = email.trim();
    if trimmed.is_empty() {
        return;
    }
    let target = AutoReloginTarget {
        account_id,
        email: trimmed.to_owned(),
        normalized_email: trimmed.to_ascii_lowercase(),
    };
    enqueue_or_start_auto_relogin(app, vec![target], Vec::new(), false);
}

fn spawn_pending_auto_relogin_if_any(app: &AppHandle) {
    let session = app.state::<LoginSession>();
    let targets = session.take_pending_auto_targets();
    if targets.is_empty() {
        return;
    }
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_auto_relogin_task(app_handle, targets).await;
    });
}

async fn run_auto_relogin_task(app: AppHandle, mut batch_targets: Vec<AutoReloginTarget>) {
    loop {
        if batch_targets.is_empty() {
            break;
        }
        let batch_emails: Vec<String> = batch_targets
            .iter()
            .map(|target| target.normalized_email.clone())
            .collect();
        let mut in_flight_guard = InFlightAutoGuard::new(app.clone(), batch_emails);

        let Ok(config_path) = credentials_config::path(&app) else {
            break;
        };
        let loaded = tauri::async_runtime::spawn_blocking(move || {
            let fp = credentials_config::fingerprint(&config_path);
            let config = credentials_config::load_from_path(&config_path);
            (fp, config)
        })
        .await;
        let Ok((fp, Ok(config))) = loaded else {
            break;
        };

        let mut cred_map = parse_credential_map(&config.content);
        let mut matched: Vec<(AutoReloginTarget, Credentials)> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for target in batch_targets {
            if let Some(credentials) = cred_map.remove(&target.normalized_email) {
                matched.push((target, credentials));
            } else {
                missing.push(target.normalized_email);
            }
        }

        let session = app.state::<LoginSession>();
        let run_items: Option<Vec<BatchLoginItem>> = {
            let mut inner = session.inner.lock().unwrap();
            inner.last_config_fingerprint = fp;
            for email in &missing {
                inner.missing_config_emails.insert(email.clone());
                inner.in_flight_auto_emails.remove(email);
            }
            session.sync_paused_flag(&inner);

            if matched.is_empty() {
                None
            } else if inner.active {
                for (target, _) in matched {
                    inner.in_flight_auto_emails.remove(&target.normalized_email);
                    inner
                        .pending_auto_targets
                        .entry(target.normalized_email.clone())
                        .or_insert(target);
                }
                None
            } else {
                inner.active = true;
                inner.cancelled = false;
                inner.flows.clear();
                inner.flow_order.clear();
                Some(
                    matched
                        .into_iter()
                        .map(|(target, credentials)| BatchLoginItem {
                            credentials,
                            reauthorize_account_id: Some(target.account_id),
                        })
                        .collect(),
                )
            }
        };

        let Some(run_items) = run_items else {
            in_flight_guard.disarm();
            break;
        };

        let state = app.state::<AppState>();
        let (batch_result, was_cancelled) = {
            let _session_guard = SessionGuard(session.inner());
            let batch_result =
                execute_login_batch(&app, state.inner(), session.inner(), run_items, false).await;
            let was_cancelled = session.is_cancelled();
            (batch_result, was_cancelled)
        };

        let mut updated_count = 0usize;
        let mut failed_count = 0usize;
        let mut cancelled_count = 0usize;
        let mut updated_emails = Vec::new();
        let mut errors = Vec::new();

        match batch_result {
            Ok(outcomes) => {
                let mut inner = session.inner.lock().unwrap();
                for outcome in outcomes {
                    match outcome {
                        FlowOutcome::Imported {
                            email,
                            result,
                            order_warning,
                        } => {
                            let normalized = email.trim().to_ascii_lowercase();
                            inner.in_flight_auto_emails.remove(&normalized);
                            if result.imported_count + result.updated_count > 0 {
                                inner.paused_auto_emails.remove(&normalized);
                                updated_count += result.imported_count + result.updated_count;
                                updated_emails.push(email);
                            } else {
                                inner.paused_auto_emails.insert(normalized);
                                failed_count += 1;
                                if let Some(failure) = result.failures.first() {
                                    errors.push(format!("{}: {}", failure.source, failure.error));
                                }
                            }
                            if let Some(warning) = order_warning {
                                errors.push(warning);
                            }
                        }
                        FlowOutcome::Cancelled {
                            email,
                            order_warning,
                        } => {
                            let normalized = email.trim().to_ascii_lowercase();
                            inner.in_flight_auto_emails.remove(&normalized);
                            inner.paused_auto_emails.insert(normalized);
                            cancelled_count += 1;
                            if let Some(warning) = order_warning {
                                errors.push(warning);
                            }
                        }
                        FlowOutcome::Failed {
                            email,
                            error,
                            order_warning,
                        } => {
                            let normalized = email.trim().to_ascii_lowercase();
                            inner.in_flight_auto_emails.remove(&normalized);
                            inner.paused_auto_emails.insert(normalized);
                            failed_count += 1;
                            errors.push(format!("{email}: {error}"));
                            if let Some(warning) = order_warning {
                                errors.push(warning);
                            }
                        }
                    }
                }
                if was_cancelled {
                    inner.pending_auto_targets.clear();
                }
                session.sync_paused_flag(&inner);
            }
            Err(error) => {
                let mut inner = session.inner.lock().unwrap();
                for email in &in_flight_guard.emails {
                    inner.in_flight_auto_emails.remove(email);
                    inner.paused_auto_emails.insert(email.clone());
                }
                failed_count = in_flight_guard.emails.len().max(1);
                errors.push(error);
                session.sync_paused_flag(&inner);
            }
        }
        in_flight_guard.disarm();

        if updated_count > 0 {
            account_service::invalidate_usage_refresh_cache(state.inner()).await;
            if let Ok(summaries) =
                account_service::list_accounts_internal(&app, state.inner()).await
            {
                let _ = crate::tray::update_usage_surfaces_snapshot(&app, &summaries);
                let _ = app.emit(crate::PERIODIC_USAGE_REFRESHED_EVENT, &summaries);
            }
        }

        if updated_count > 0 || failed_count > 0 {
            let payload = AutoReloginFinishedEvent {
                updated_count,
                failed_count,
                cancelled_count,
                emails: updated_emails,
                error: (!errors.is_empty()).then(|| errors.join("；")),
            };
            let _ = app.emit_to("main", AUTO_RELOGIN_FINISHED_EVENT, payload);
        }

        if was_cancelled {
            break;
        }

        batch_targets = session.take_pending_auto_targets();
    }
}

#[tauri::command]
pub(crate) async fn login_with_credentials(
    app: AppHandle,
    state: State<'_, AppState>,
    session: State<'_, LoginSession>,
    credentials: String,
) -> Result<Option<CredentialImportResult>, String> {
    let accounts = Credentials::parse_many(&credentials)?;
    drop(credentials);

    {
        let mut inner = session.inner.lock().unwrap();
        if inner.active {
            return Err(BUSY_ERROR.into());
        }
        inner.active = true;
        inner.cancelled = false;
        inner.flows.clear();
        inner.flow_order.clear();
    }

    let items: Vec<BatchLoginItem> = accounts
        .into_iter()
        .map(|credentials| BatchLoginItem {
            credentials,
            reauthorize_account_id: None,
        })
        .collect();

    let (batch_result, was_cancelled) = {
        let _session_guard = SessionGuard(&session);
        let result = execute_login_batch(&app, state.inner(), &session, items, true).await;
        let was_cancelled = session.is_cancelled();
        (result, was_cancelled)
    };

    let outcomes = batch_result?;
    {
        let mut inner = session.inner.lock().unwrap();
        for outcome in &outcomes {
            if let FlowOutcome::Imported { email, result, .. } = outcome {
                if result.imported_count + result.updated_count > 0 {
                    inner
                        .paused_auto_emails
                        .remove(&email.trim().to_ascii_lowercase());
                }
            }
        }
        session.sync_paused_flag(&inner);
    }

    crate::restore_main_window(&app);

    let aggregated = aggregate_batch_outcomes(outcomes);
    if aggregated
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .is_some_and(|result| result.imported.imported_count + result.imported.updated_count > 0)
    {
        account_service::invalidate_usage_refresh_cache(state.inner()).await;
        let _ = crate::tray::refresh_usage_surfaces_snapshot(&app);
    }
    if !was_cancelled {
        spawn_pending_auto_relogin_if_any(&app);
    }
    aggregated
}

#[tauri::command]
pub(crate) async fn load_credential_config(
    app: AppHandle,
) -> Result<credentials_config::CredentialConfig, String> {
    let path = credentials_config::path(&app)?;
    tauri::async_runtime::spawn_blocking(move || credentials_config::load_from_path(&path))
        .await
        .map_err(|error| format!("无法读取账号配置文件: {error}"))?
}

#[tauri::command]
pub(crate) async fn save_credential_config(
    app: AppHandle,
    session: State<'_, LoginSession>,
    content: String,
) -> Result<credentials_config::CredentialConfig, String> {
    let path = credentials_config::path(&app)?;
    let saved =
        tauri::async_runtime::spawn_blocking(move || credentials_config::save_to_path(&path, &content))
            .await
            .map_err(|error| format!("无法保存账号配置文件: {error}"))??;
    session.reset_auto_relogin_config_state();
    Ok(saved)
}

#[tauri::command]
pub(crate) async fn open_credential_config(app: AppHandle) -> Result<String, String> {
    let path = credentials_config::path(&app)?;
    tauri::async_runtime::spawn_blocking(move || credentials_config::open_path(&path))
        .await
        .map_err(|error| format!("无法打开账号配置文件: {error}"))?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SmsConfigStatus {
    provider: sms_provider::SmsProvider,
    smspool_saved: bool,
    smspool_config_path: String,
    fivesim_saved: Option<bool>,
}

fn fivesim_saved_status(app: &AppHandle) -> Result<Option<bool>, String> {
    #[cfg(windows)]
    return Ok(Some(fivesim_config::path(app)?.is_file()));
    #[cfg(not(windows))]
    {
        let _ = app;
        Ok(None)
    }
}

fn build_sms_config_status(
    app: &AppHandle,
    path: &std::path::Path,
    config: &smspool_config::FileConfig,
) -> Result<SmsConfigStatus, String> {
    Ok(SmsConfigStatus {
        provider: config.provider,
        smspool_saved: !config.api_key.is_empty(),
        smspool_config_path: path.to_string_lossy().into_owned(),
        fivesim_saved: fivesim_saved_status(app)?,
    })
}

#[tauri::command]
pub(crate) async fn load_sms_config(app: AppHandle) -> Result<SmsConfigStatus, String> {
    let path = smspool_config::path(&app)?;
    let path_for_load = path.clone();
    let config = tauri::async_runtime::spawn_blocking(move || {
        smspool_config::load_from_path(&path_for_load)
    })
    .await
    .map_err(|error| format!("无法读取 SMSPool 配置文件: {error}"))??;
    build_sms_config_status(&app, &path, &config)
}

#[tauri::command]
pub(crate) async fn set_sms_provider(
    app: AppHandle,
    provider: sms_provider::SmsProvider,
) -> Result<SmsConfigStatus, String> {
    let path = smspool_config::path(&app)?;
    let path_for_save = path.clone();
    let config = tauri::async_runtime::spawn_blocking(move || {
        smspool_config::set_provider(&path_for_save, provider)
    })
    .await
    .map_err(|error| format!("无法保存接码平台配置: {error}"))??;
    build_sms_config_status(&app, &path, &config)
}

#[tauri::command]
pub(crate) async fn save_smspool_key(
    app: AppHandle,
    api_key: String,
) -> Result<SmsConfigStatus, String> {
    let path = smspool_config::path(&app)?;
    let path_for_save = path.clone();
    let config = tauri::async_runtime::spawn_blocking(move || {
        smspool_config::save_api_key(&path_for_save, &api_key)
    })
    .await
    .map_err(|error| format!("无法保存 SMSPool 配置文件: {error}"))??;
    build_sms_config_status(&app, &path, &config)
}

#[tauri::command]
pub(crate) async fn open_smspool_config(app: AppHandle) -> Result<String, String> {
    let path = smspool_config::path(&app)?;
    tauri::async_runtime::spawn_blocking(move || smspool_config::open_path(&path))
        .await
        .map_err(|error| format!("无法打开 SMSPool 配置文件: {error}"))?
}

#[tauri::command]
pub(crate) async fn read_smspool_order(
    app: AppHandle,
    api_key: String,
    order_id: String,
) -> Result<sms_provider::OrderSummary, String> {
    let trimmed = api_key.trim().to_string();
    let key = if trimmed.is_empty() {
        let path = smspool_config::path(&app)?;
        tauri::async_runtime::spawn_blocking(move || smspool_config::load_api_key(&path))
            .await
            .map_err(|error| format!("无法读取 SMSPool 配置文件: {error}"))??
    } else {
        trimmed
    };
    smspool::read_order(&key, &order_id).await
}

#[tauri::command]
pub(crate) async fn fivesim_token_saved(app: AppHandle) -> Result<Option<bool>, String> {
    fivesim_saved_status(&app)
}

#[tauri::command]
pub(crate) async fn save_fivesim_token(app: AppHandle, token: String) -> Result<(), String> {
    #[cfg(windows)]
    return fivesim_config::save(&fivesim_config::path(&app)?, token.trim());
    #[cfg(not(windows))]
    {
        let _ = (app, token);
        Err("当前平台仅支持手动输入 5SIM Token".into())
    }
}

#[tauri::command]
pub(crate) async fn read_fivesim_order(
    app: AppHandle,
    token: String,
    order_id: String,
) -> Result<sms_provider::OrderSummary, String> {
    #[cfg(windows)]
    let token = if token.is_empty() {
        fivesim_config::load(&fivesim_config::path(&app)?)?
    } else {
        token
    };
    #[cfg(not(windows))]
    let _ = app;
    fivesim::read_order(&token, &order_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_result_preserves_import_fields_and_surfaces_order_warning() {
        let result = CredentialImportResult {
            imported: ImportAccountsResult {
                total_count: 1,
                imported_count: 1,
                updated_count: 0,
                failures: Vec::new(),
            },
            order_warning: Some("synthetic order warning".into()),
        };
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["importedCount"], 1);
        assert_eq!(value["orderWarning"], "synthetic order warning");
        assert!(value.get("imported").is_none());
    }

    #[test]
    fn preserves_password_and_allows_fresh_totp() {
        let mut data = Credentials::parse(" me@example.org---- a----b! ----MZXW6=== ").unwrap();
        assert_eq!(data.account_email, "me@example.org");
        assert_eq!(
            data.value_for(Field::Email).as_deref(),
            Some("me@example.org")
        );
        assert_eq!(
            data.value_for(Field::Password).as_deref(),
            Some(" a----b! ")
        );
        assert!(data.value_for(Field::Password).is_none());
        assert_eq!(data.value_for(Field::Totp).unwrap().len(), 6);
        assert!(data.value_for(Field::Totp).is_none());
        assert!(data.current_code().is_some());
    }

    #[test]
    fn parses_multiple_credential_lines_and_special_password_characters() {
        let input = "\n  first.user@example.test----Fixture-Only^%#----JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP  \r\n\r\nsecond@example.org----p----w----GEZDGNBVGY3TQOJQ\n";
        let mut batch = Credentials::parse_many(input).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].account_email, "first.user@example.test");
        assert_eq!(
            batch[0].value_for(Field::Password).as_deref(),
            Some("Fixture-Only^%#")
        );
        assert_eq!(batch[0].value_for(Field::Totp).unwrap().len(), 6);
        assert_eq!(batch[1].account_email, "second@example.org");
        assert_eq!(
            batch[1].value_for(Field::Password).as_deref(),
            Some("p----w")
        );
    }

    #[test]
    fn invalid_credentials_do_not_appear_in_errors() {
        for line in [
            "a----private",
            "a----private----?",
            "a----private----MZXW6\nb----pw----MZXW6",
        ] {
            assert!(!Credentials::parse(line).err().unwrap().contains("private"));
        }
        let batch_err = Credentials::parse_many("ok@example.org----pw----MZXW6\nbad----secret-leak----?")
            .err()
            .unwrap();
        assert!(batch_err.contains("第 2 行"));
        assert!(!batch_err.contains("secret-leak"));
    }

    #[test]
    fn callback_requires_the_exact_redirect_origin_and_path() {
        let redirect = Url::parse("http://localhost:1455/auth/callback").unwrap();
        assert!(is_callback(
            &redirect.join("?code=test&state=state").unwrap(),
            &redirect
        ));
        for other in [
            "http://localhost:1456/auth/callback",
            "http://localhost:1455/auth/callback/more",
            "https://example.org/auth/callback",
        ] {
            assert!(!is_callback(&Url::parse(other).unwrap(), &redirect));
        }
    }

    #[test]
    fn login_window_label_matches_legacy_and_concurrent_windows() {
        assert!(is_login_window_label(WINDOW_LABEL));
        assert!(is_login_window_label("codex-account-login-abc123"));
        assert!(!is_login_window_label("main"));
        assert!(!is_login_window_label("codex-account-login2"));
    }

    #[test]
    fn window_positions_spread_concurrent_windows_inside_screen() {
        assert_eq!(window_positions(1, 0.0, 0.0, 1920.0, 1080.0), vec![None]);
        let three = window_positions(3, 0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(three.len(), 3);
        let xs: Vec<f64> = three.iter().map(|pos| pos.unwrap().0).collect();
        assert!(xs[0] < xs[1] && xs[1] < xs[2]);
        for pos in window_positions(8, 100.0, 50.0, 1920.0, 1080.0) {
            let (x, y) = pos.unwrap();
            assert!(x >= 100.0 && x + WINDOW_WIDTH <= 100.0 + 1920.0);
            assert!(y >= 50.0 && y + WINDOW_HEIGHT <= 50.0 + 1080.0);
        }
    }

    #[test]
    fn aggregates_batch_outcomes_across_success_failure_and_cancel() {
        let aggregated = aggregate_batch_outcomes(vec![
            FlowOutcome::Imported {
                email: "ok@example.org".into(),
                result: ImportAccountsResult {
                    total_count: 1,
                    imported_count: 1,
                    updated_count: 0,
                    failures: Vec::new(),
                },
                order_warning: None,
            },
            FlowOutcome::Failed {
                email: "bad@example.org".into(),
                error: "OAuth timeout".into(),
                order_warning: Some("order 42 failed".into()),
            },
            FlowOutcome::Cancelled {
                email: "cancel@example.org".into(),
                order_warning: None,
            },
        ])
        .unwrap()
        .unwrap();

        assert_eq!(aggregated.imported.total_count, 2);
        assert_eq!(aggregated.imported.imported_count, 1);
        assert_eq!(aggregated.imported.updated_count, 0);
        assert_eq!(aggregated.imported.failures.len(), 1);
        assert_eq!(aggregated.imported.failures[0].source, "bad@example.org");
        assert_eq!(
            aggregated.order_warning.as_deref(),
            Some("order 42 failed")
        );

        let all_cancelled = aggregate_batch_outcomes(vec![
            FlowOutcome::Cancelled {
                email: "a@example.org".into(),
                order_warning: None,
            },
            FlowOutcome::Cancelled {
                email: "b@example.org".into(),
                order_warning: None,
            },
        ])
        .unwrap();
        assert!(all_cancelled.is_none());
    }

    fn summary_with_errors(
        id: &str,
        email: Option<&str>,
        source_kind: AccountSourceKind,
        usage_error: Option<&str>,
        auth_refresh_error: Option<&str>,
    ) -> AccountSummary {
        AccountSummary {
            id: id.into(),
            label: email.unwrap_or(id).into(),
            source_kind,
            email: email.map(str::to_owned),
            account_key: id.into(),
            account_id: id.into(),
            plan_type: Some("plus".into()),
            subscription_active_until: None,
            api_base_url: None,
            model_name: None,
            balance_text: None,
            profile_auth_ready: true,
            profile_config_ready: true,
            profile_integrity_error: None,
            profile_last_validated_at: None,
            profile_last_validation_error: None,
            added_at: 1,
            updated_at: 1,
            usage: None,
            usage_error: usage_error.map(str::to_owned),
            auth_refresh_blocked: auth_refresh_error.is_some(),
            auth_refresh_error: auth_refresh_error.map(str::to_owned),
            api_proxy_enabled: true,
            is_current: false,
        }
    }

    #[test]
    fn detects_only_401_and_auth_expired_chatgpt_accounts() {
        assert!(is_account_401_auth_expired(&summary_with_errors(
            "1",
            Some("a@icloud.com"),
            AccountSourceKind::Chatgpt,
            Some("401：保存的授权快照已失效，请重新登录"),
            None,
        )));
        assert!(is_account_401_auth_expired(&summary_with_errors(
            "2",
            Some("b@icloud.com"),
            AccountSourceKind::Chatgpt,
            Some("请求用量接口失败: https://chatgpt.com/backend-api/wham/usage -> 401 Unauthorized: invalid"),
            None,
        )));
        assert!(is_account_401_auth_expired(&summary_with_errors(
            "3",
            Some("c@icloud.com"),
            AccountSourceKind::Chatgpt,
            None,
            Some("工具保存的授权快照已失效，请重新登录授权。"),
        )));
        assert!(is_account_401_auth_expired(&summary_with_errors(
            "4",
            Some("d@icloud.com"),
            AccountSourceKind::Chatgpt,
            Some("用量刷新失败：登录令牌已过期，请刷新用量或切换账号重新校验。"),
            None,
        )));

        // Non-401, banned accounts, kicked workspaces, and relay accounts must not trigger.
        for account in [
            summary_with_errors(
                "5",
                Some("banned@icloud.com"),
                AccountSourceKind::Chatgpt,
                Some("账号被封禁，请检查邮箱"),
                Some("401: account has been deactivated"),
            ),
            summary_with_errors(
                "6",
                Some("kicked@icloud.com"),
                AccountSourceKind::Chatgpt,
                Some("该账号已被踢出 team 组织，请重新授权后再刷新。"),
                None,
            ),
            summary_with_errors(
                "7",
                Some("rate@icloud.com"),
                AccountSourceKind::Chatgpt,
                Some("请求用量接口失败: 429 Too Many Requests"),
                None,
            ),
            summary_with_errors(
                "8",
                Some("code@icloud.com"),
                AccountSourceKind::Chatgpt,
                Some("COM error 0x80040154"),
                None,
            ),
            summary_with_errors(
                "9",
                Some("relay@icloud.com"),
                AccountSourceKind::Relay,
                Some("HTTP 401 Unauthorized"),
                None,
            ),
        ] {
            assert!(!is_account_401_auth_expired(&account), "unexpected match for {}", account.id);
        }
    }

    #[test]
    fn collects_deduped_expired_targets_and_parses_config_map_leniently() {
        let summaries = vec![
            summary_with_errors(
                "id-1",
                Some("Alice@iCloud.com"),
                AccountSourceKind::Chatgpt,
                Some("401：保存的授权快照已失效，请重新登录"),
                None,
            ),
            summary_with_errors(
                "id-2",
                Some("alice@icloud.com"),
                AccountSourceKind::Chatgpt,
                Some("401 Unauthorized"),
                None,
            ),
            summary_with_errors(
                "id-3",
                Some("healthy@icloud.com"),
                AccountSourceKind::Chatgpt,
                None,
                None,
            ),
        ];
        let (expired, healthy) = collect_expired_relogin_targets(&summaries);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].account_id, "id-1");
        assert_eq!(expired[0].normalized_email, "alice@icloud.com");
        assert_eq!(healthy, vec!["healthy@icloud.com"]);

        let map = parse_credential_map(
            "\u{feff}Alice@iCloud.com----p@ss^%#----MZXW6===\nbroken-line-without-separator\n\nbob@icloud.com----p----w----GEZDGNBVGY3TQOJQ\n",
        );
        assert_eq!(map.len(), 2);
        assert!(map.contains_key("alice@icloud.com"));
        assert!(map.contains_key("bob@icloud.com"));
    }

    #[test]
    fn config_fingerprint_change_clears_paused_and_missing_caches() {
        let dir = std::env::temp_dir().join(format!("codex-auto-relogin-{}", uuid::Uuid::new_v4()));
        let path = dir.join("credential-accounts.txt");
        credentials_config::save_to_path(&path, "a@icloud.com----pw----MZXW6===\n").unwrap();
        let fp1 = credentials_config::fingerprint(&path);

        let mut inner = SessionInner::default();
        sync_config_fingerprint_locked(&mut inner, fp1.clone());
        inner.paused_auto_emails.insert("a@icloud.com".into());
        inner.missing_config_emails.insert("b@icloud.com".into());

        // Same fingerprint keeps paused/missing state intact.
        sync_config_fingerprint_locked(&mut inner, fp1);
        assert!(inner.paused_auto_emails.contains("a@icloud.com"));
        assert!(inner.missing_config_emails.contains("b@icloud.com"));

        // Modifying the config file changes length/fingerprint and resets both caches.
        credentials_config::save_to_path(
            &path,
            "a@icloud.com----newpw----MZXW6===\nb@icloud.com----pw2----GEZDGNBVGY3TQOJQ\n",
        )
        .unwrap();
        let fp2 = credentials_config::fingerprint(&path);
        sync_config_fingerprint_locked(&mut inner, fp2);
        assert!(inner.paused_auto_emails.is_empty());
        assert!(inner.missing_config_emails.is_empty());

        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
