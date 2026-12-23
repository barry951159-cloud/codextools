use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use reqwest::{
    header::{ACCEPT, ETAG, IF_NONE_MATCH},
    redirect, Client, RequestBuilder, StatusCode,
};
use serde::{de, Deserialize, Deserializer};
use tokio::sync::{Mutex, OnceCell};

use super::sms_provider::{CancelOutcome, OrderSummary, PhoneTarget, SmsOrder, SmsProvider};

const API_BASE: &str = "https://api.smspool.net";
const OPENAI_SERVICE_ID: &str = "671";
const PRICES_CACHE_TTL: Duration = Duration::from_secs(15);
const DEFAULT_ORDER_TTL_SECS: i64 = 1200;
const NO_FREE_PHONES_ERROR: &str = "SMSPool 暂无可用的 OpenAI 号码";

fn de_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

fn de_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    })
}

fn de_opt_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    })
}

fn de_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(n)) => n.as_f64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    })
}

fn de_u64<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    de_opt_u64(deserializer)?.ok_or_else(|| de::Error::custom("expected u64"))
}

#[derive(Debug, Clone)]
struct CountryMeta {
    iso: Option<String>,
    prefix: Option<String>,
}

#[derive(Deserialize)]
struct RawCountry {
    #[serde(rename = "ID", deserialize_with = "de_u64")]
    id: u64,
    #[serde(default, deserialize_with = "de_opt_string")]
    short_name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    cc: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(super) struct RawStockEntry {
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub country: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    pub country_name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub pool: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub stock: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub price: Option<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StockListResponse {
    Nested(Vec<Vec<RawStockEntry>>),
    Flat(Vec<RawStockEntry>),
}

impl StockListResponse {
    fn into_entries(self) -> Vec<RawStockEntry> {
        match self {
            Self::Nested(groups) => groups.into_iter().flatten().collect(),
            Self::Flat(entries) => entries,
        }
    }
}

#[derive(Clone, Deserialize)]
pub(super) struct RawSuccessRate {
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub country_id: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub country: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    pub short_name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub success_rate: Option<f64>,
}

impl RawSuccessRate {
    fn id(&self) -> Option<u64> {
        self.country_id.or(self.country)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CandidateRoute {
    pub country_id: u64,
    pub pool_id: u64,
    pub iso: Option<String>,
    pub cost: f64,
    pub stock: u64,
    pub rate: Option<f64>,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    #[serde(default, deserialize_with = "de_opt_u64")]
    success: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    message: Option<String>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    error_type: Option<String>,
}

#[derive(Deserialize)]
struct PurchaseResponse {
    #[serde(default, deserialize_with = "de_opt_u64")]
    success: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    order_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    number: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    cc: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    phonenumber: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pool: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    expiration: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    expires_in: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cost: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    cost_in_cents: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    message: Option<String>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    error_type: Option<String>,
}

#[derive(Deserialize)]
struct CheckResponse {
    #[serde(default, deserialize_with = "de_opt_u64")]
    status: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    sms: Option<String>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    expiration: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    time_left: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    success: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    message: Option<String>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    error_type: Option<String>,
}

#[derive(Deserialize)]
struct HistoryItem {
    #[serde(default, deserialize_with = "de_opt_string")]
    order_code: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    phonenumber: Option<String>,
}

enum BuyError {
    NoFreePhones,
    Other(String),
}

struct CachedCatalog {
    fetched_at: Instant,
    routes: Vec<CandidateRoute>,
    stock_etag: Option<String>,
    stock_entries: Vec<RawStockEntry>,
}

pub(super) struct Api {
    client: Client,
    base: String,
    countries: OnceCell<HashMap<u64, CountryMeta>>,
    catalog_cache: Mutex<Option<CachedCatalog>>,
}

pub(super) fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
}

pub(super) fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Api> = OnceLock::new();
    if let Some(api) = API.get() {
        return Ok(api);
    }
    let client = client_builder()
        .build()
        .map_err(|_| "无法初始化 SMSPool 连接")?;
    Ok(API.get_or_init(|| Api::new(client, API_BASE)))
}

fn normalize_phone(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('+') || trimmed.is_empty() {
        trimmed.to_string()
    } else {
        format!("+{trimmed}")
    }
}

fn normalize_prefix(cc: Option<&str>) -> Option<String> {
    let digits = cc?.trim().trim_start_matches('+');
    (!digits.is_empty()).then(|| format!("+{digits}"))
}

fn status_name(status: u64) -> &'static str {
    match status {
        1 => "PENDING",
        2 => "EXPIRED",
        3 => "COMPLETED",
        4 => "RESEND",
        5 => "CANCELLED",
        6 => "REFUNDED",
        7 => "PROCESSING",
        8 => "ACTIVATING",
        _ => "UNKNOWN",
    }
}

fn is_pending_status(status: u64) -> bool {
    matches!(status, 1 | 4 | 7 | 8)
}

fn extract_check_code(status: u64, sms: Option<String>) -> Option<String> {
    let code = sms?.trim().to_string();
    if code.is_empty() || (status != 3 && code == "0") {
        None
    } else {
        Some(code)
    }
}

fn is_out_of_stock_error(error_type: Option<&str>, message: Option<&str>) -> bool {
    if matches!(
        error_type,
        Some("OUT_OF_STOCK" | "PRICE_NOT_FOUND" | "INVALID_POOL")
    ) {
        return true;
    }
    message.is_some_and(|text| {
        let lower = text.to_ascii_lowercase();
        lower.contains("available phone number")
            || lower.contains("out of stock")
            || lower.contains("no stock")
            || lower.contains("suitable pool")
    })
}

fn is_balance_error(error_type: Option<&str>, message: Option<&str>) -> bool {
    if matches!(error_type, Some("BALANCE_ERROR")) {
        return true;
    }
    message.is_some_and(|text| text.to_ascii_lowercase().contains("insufficient balance"))
}

fn is_cancel_cooldown_message(message: Option<&str>) -> bool {
    message.is_some_and(|text| text.to_ascii_lowercase().contains("cannot be cancelled yet"))
}

fn map_api_error(status: StatusCode, envelope: Option<&ApiErrorEnvelope>, action: &str) -> String {
    let error_type = envelope.and_then(|e| e.error_type.as_deref());
    let message = envelope.and_then(|e| e.message.as_deref());
    match error_type {
        Some("INVALID_KEY") => return "请检查 SMSPool API Key".into(),
        Some("API_KEY_SCOPE") => return "SMSPool API Key 权限不足或 IP 未授权".into(),
        Some("BALANCE_ERROR") => return "SMSPool 余额不足".into(),
        Some("RATE_LIMITED") => return "SMSPool 请求过于频繁，请稍后再试".into(),
        Some("OUT_OF_STOCK" | "PRICE_NOT_FOUND" | "INVALID_POOL") => {
            return NO_FREE_PHONES_ERROR.into();
        }
        _ => {}
    }
    if is_balance_error(error_type, message) {
        return "SMSPool 余额不足".into();
    }
    if is_out_of_stock_error(error_type, message) {
        return NO_FREE_PHONES_ERROR.into();
    }
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "请检查 SMSPool API Key".into(),
        StatusCode::NOT_FOUND => "未找到该 SMSPool 订单".into(),
        StatusCode::PAYMENT_REQUIRED => "SMSPool 余额不足".into(),
        StatusCode::TOO_MANY_REQUESTS => "SMSPool 请求过于频繁，请稍后再试".into(),
        _ => format!("SMSPool {action}失败 (HTTP {})", status.as_u16()),
    }
}

pub(super) fn rank_openai_candidates(
    stock_entries: &[RawStockEntry],
    success_rates: &[RawSuccessRate],
    excluded: &HashSet<(String, String)>,
) -> Vec<CandidateRoute> {
    let rate_by_country: HashMap<u64, (&Option<String>, Option<f64>)> = success_rates
        .iter()
        .filter_map(|item| {
            let id = item.id()?;
            Some((id, (&item.short_name, item.success_rate)))
        })
        .collect();

    let mut routes = Vec::new();
    for entry in stock_entries {
        let Some(country_id) = entry.country else {
            continue;
        };
        let Some(pool_id) = entry.pool else {
            continue;
        };
        let stock = entry.stock.unwrap_or(0);
        let cost = entry.price.unwrap_or(0.0);
        if stock == 0 || !cost.is_finite() || cost <= 0.0 {
            continue;
        }
        let rate_info = rate_by_country.get(&country_id);
        if entry.country_name.is_none() && rate_info.is_none() {
            continue;
        }
        if excluded.contains(&(country_id.to_string(), pool_id.to_string())) {
            continue;
        }
        let iso = rate_info
            .and_then(|(short_name, _)| short_name.as_ref())
            .map(|code| code.trim().to_ascii_uppercase())
            .filter(|code| !code.is_empty());
        let rate = rate_info.and_then(|(_, rate)| *rate);
        routes.push(CandidateRoute {
            country_id,
            pool_id,
            iso,
            cost,
            stock,
            rate,
        });
    }

    routes.sort_by(|a, b| {
        let tier = |rate: Option<f64>| match rate {
            Some(value) if value > 0.0 => 0u8,
            None => 1u8,
            Some(_) => 2u8,
        };
        tier(a.rate)
            .cmp(&tier(b.rate))
            .then_with(|| a.cost.total_cmp(&b.cost))
            .then_with(|| b.rate.unwrap_or(0.0).total_cmp(&a.rate.unwrap_or(0.0)))
            .then_with(|| b.stock.cmp(&a.stock))
            .then_with(|| a.country_id.cmp(&b.country_id))
            .then_with(|| a.pool_id.cmp(&b.pool_id))
    });
    routes
}

impl Api {
    pub(super) fn new(client: Client, base: &str) -> Self {
        Self {
            client,
            base: base.trim_end_matches('/').to_string(),
            countries: OnceCell::new(),
            catalog_cache: Mutex::new(None),
        }
    }

    fn post_form(&self, path: &str, token: Option<&str>, params: &[(&str, &str)]) -> RequestBuilder {
        let mut req = self
            .client
            .post(format!("{}/{path}", self.base))
            .timeout(Duration::from_secs(15))
            .header(ACCEPT, "application/json")
            .form(params);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        req
    }

    fn get_request(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}/{path}", self.base))
            .timeout(Duration::from_secs(15))
            .header(ACCEPT, "application/json")
    }

    async fn countries_map(&self) -> HashMap<u64, CountryMeta> {
        match self
            .countries
            .get_or_try_init(|| async {
                let response = self
                    .get_request("country/retrieve_all")
                    .send()
                    .await
                    .map_err(|_| "无法连接 SMSPool，读取国家列表失败".to_string())?;
                let status = response.status();
                let body = response
                    .text()
                    .await
                    .map_err(|_| "无法读取 SMSPool 国家列表".to_string())?;
                if status != StatusCode::OK {
                    return Err(format!("SMSPool 读取国家列表失败 (HTTP {})", status.as_u16()));
                }
                let raw: Vec<RawCountry> = serde_json::from_str(&body)
                    .map_err(|_| "无法解析 SMSPool 国家列表".to_string())?;
                let map = raw
                    .into_iter()
                    .map(|item| {
                        (
                            item.id,
                            CountryMeta {
                                iso: item
                                    .short_name
                                    .map(|code| code.to_ascii_uppercase())
                                    .filter(|code| !code.is_empty()),
                                prefix: normalize_prefix(item.cc.as_deref()),
                            },
                        )
                    })
                    .collect();
                Ok::<_, String>(map)
            })
            .await
        {
            Ok(map) => map.clone(),
            Err(error) => {
                log::warn!("读取 SMSPool 国家元数据失败: {error}");
                HashMap::new()
            }
        }
    }

    async fn fetch_stock_entries(
        &self,
        etag: Option<&str>,
    ) -> Result<(Option<Vec<RawStockEntry>>, Option<String>), String> {
        let mut req = self.post_form("sms/all_stock", None, &[("service", OPENAI_SERVICE_ID)]);
        if let Some(tag) = etag {
            req = req.header(IF_NONE_MATCH, tag);
        }
        let response = req
            .send()
            .await
            .map_err(|_| "无法连接 SMSPool，查询库存列表失败，请检查网络".to_string())?;
        let status = response.status();
        let next_etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if status == StatusCode::NOT_MODIFIED {
            return Ok((None, next_etag.or_else(|| etag.map(str::to_owned))));
        }
        let body = response
            .text()
            .await
            .map_err(|_| "无法读取 SMSPool 库存列表".to_string())?;
        if status != StatusCode::OK {
            let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
            return Err(map_api_error(status, envelope.as_ref(), "查询库存列表"));
        }
        let parsed: StockListResponse =
            serde_json::from_str(&body).map_err(|_| "无法解析 SMSPool 库存列表".to_string())?;
        Ok((Some(parsed.into_entries()), next_etag))
    }

    async fn fetch_success_rates(&self) -> Result<Vec<RawSuccessRate>, String> {
        let response = self
            .post_form(
                "request/success_rate",
                None,
                &[("service", OPENAI_SERVICE_ID)],
            )
            .send()
            .await
            .map_err(|_| "无法连接 SMSPool，查询成功率列表失败，请检查网络".to_string())?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| "无法读取 SMSPool 成功率列表".to_string())?;
        if status != StatusCode::OK {
            let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
            return Err(map_api_error(status, envelope.as_ref(), "查询成功率列表"));
        }
        serde_json::from_str(&body).map_err(|_| "无法解析 SMSPool 成功率列表".to_string())
    }

    async fn cached_openai_routes(&self, force_refresh: bool) -> Result<Vec<CandidateRoute>, String> {
        let mut cache = self.catalog_cache.lock().await;
        if !force_refresh {
            if let Some(cached) = cache.as_ref() {
                if cached.fetched_at.elapsed() < PRICES_CACHE_TTL {
                    return Ok(cached.routes.clone());
                }
            }
        }
        let previous_etag = cache.as_ref().and_then(|cached| cached.stock_etag.clone());
        let ((stock_opt, next_etag), rates) = tokio::try_join!(
            self.fetch_stock_entries(previous_etag.as_deref()),
            self.fetch_success_rates()
        )?;
        let stock_entries = match stock_opt {
            Some(entries) => entries,
            None => cache
                .as_ref()
                .map(|cached| cached.stock_entries.clone())
                .unwrap_or_default(),
        };
        let routes = rank_openai_candidates(&stock_entries, &rates, &HashSet::new());
        *cache = Some(CachedCatalog {
            fetched_at: Instant::now(),
            routes: routes.clone(),
            stock_etag: next_etag,
            stock_entries,
        });
        Ok(routes)
    }

    async fn buy_activation_route(
        &self,
        token: &str,
        candidate: &CandidateRoute,
    ) -> Result<(SmsOrder, PhoneTarget), BuyError> {
        let country_str = candidate.country_id.to_string();
        let pool_str = candidate.pool_id.to_string();
        let idempotency_key = uuid::Uuid::new_v4().to_string();
        let response = self
            .post_form(
                "purchase/sms",
                Some(token),
                &[
                    ("country", country_str.as_str()),
                    ("service", OPENAI_SERVICE_ID),
                    ("pool", pool_str.as_str()),
                    ("pricing_option", "0"),
                ],
            )
            .header("Idempotency-Key", idempotency_key)
            .send()
            .await
            .map_err(|_| {
                BuyError::Other("无法连接 SMSPool，购买结果未确认，请检查网络".into())
            })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| BuyError::Other("无法读取 SMSPool 购买结果".into()))?;
        let parsed = serde_json::from_str::<PurchaseResponse>(&body).ok();
        if status != StatusCode::OK {
            let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
            let err_type = envelope.as_ref().and_then(|e| e.error_type.as_deref());
            let err_msg = envelope.as_ref().and_then(|e| e.message.as_deref());
            if is_out_of_stock_error(err_type, err_msg) {
                return Err(BuyError::NoFreePhones);
            }
            return Err(BuyError::Other(map_api_error(
                status,
                envelope.as_ref(),
                "购买",
            )));
        }
        let parsed = parsed.ok_or_else(|| BuyError::Other("无法解析 SMSPool 订单".into()))?;
        if parsed.success == Some(0) {
            if is_out_of_stock_error(parsed.error_type.as_deref(), parsed.message.as_deref()) {
                return Err(BuyError::NoFreePhones);
            }
            let envelope = ApiErrorEnvelope {
                success: parsed.success,
                message: parsed.message,
                error_type: parsed.error_type,
            };
            return Err(BuyError::Other(map_api_error(
                status,
                Some(&envelope),
                "购买",
            )));
        }
        let order_id = parsed
            .order_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| BuyError::Other("无法解析 SMSPool 订单号".into()))?;
        let raw_phone = match (parsed.number, parsed.cc.as_deref(), parsed.phonenumber) {
            (Some(number), _, _) if !number.is_empty() => normalize_phone(&number),
            (_, Some(cc), Some(local)) => {
                normalize_phone(&format!("{}{}", cc.trim_start_matches('+'), local))
            }
            _ => return Err(BuyError::Other("无法解析 SMSPool 手机号".into())),
        };
        let mut iso = candidate.iso.clone();
        let mut prefix = normalize_prefix(parsed.cc.as_deref());
        if iso.is_none() || prefix.is_none() {
            let countries = self.countries_map().await;
            if let Some(meta) = countries.get(&candidate.country_id) {
                if iso.is_none() {
                    iso = meta.iso.clone();
                }
                if prefix.is_none() {
                    prefix = meta.prefix.clone();
                }
            }
        }
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let expires_at = parsed
            .expiration
            .or_else(|| parsed.expires_in.map(|secs| now + secs.max(0)))
            .unwrap_or(now + DEFAULT_ORDER_TTL_SECS);
        let price = parsed
            .cost
            .or_else(|| parsed.cost_in_cents.map(|cents| cents as f64 / 100.0))
            .unwrap_or(candidate.cost);
        let pool_key = parsed
            .pool
            .map(|pool| pool.to_string())
            .unwrap_or(pool_str);

        let order = SmsOrder {
            provider: SmsProvider::Smspool,
            id: order_id,
            phone: raw_phone.clone(),
            price,
            expires_at,
            country: country_str,
            operator: pool_key,
            code: None,
            pending: true,
        };
        let target = PhoneTarget {
            phone: raw_phone,
            iso,
            prefix,
        };
        Ok((order, target))
    }

    pub(super) async fn buy_cheapest_activation(
        &self,
        token: &str,
        excluded: &mut HashSet<(String, String)>,
        force_refresh: bool,
    ) -> Result<(SmsOrder, PhoneTarget), String> {
        let routes = self.cached_openai_routes(force_refresh).await?;
        let mut candidates: Vec<CandidateRoute> = routes
            .iter()
            .filter(|route| {
                !excluded.contains(&(route.country_id.to_string(), route.pool_id.to_string()))
            })
            .cloned()
            .collect();
        if candidates.is_empty() && !excluded.is_empty() {
            excluded.clear();
            candidates = self.cached_openai_routes(true).await?;
        }
        if candidates.is_empty() {
            return Err(NO_FREE_PHONES_ERROR.into());
        }

        for candidate in candidates {
            match self.buy_activation_route(token, &candidate).await {
                Ok(pair) => return Ok(pair),
                Err(BuyError::NoFreePhones) => {
                    excluded.insert((
                        candidate.country_id.to_string(),
                        candidate.pool_id.to_string(),
                    ));
                }
                Err(BuyError::Other(error)) => return Err(error),
            }
        }

        Err(NO_FREE_PHONES_ERROR.into())
    }

    async fn check_order_raw(&self, token: &str, order_id: &str) -> Result<CheckResponse, String> {
        let response = self
            .post_form("sms/check", Some(token), &[("orderid", order_id)])
            .send()
            .await
            .map_err(|_| "无法连接 SMSPool，查询结果未确认，请检查网络".to_string())?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| "无法读取 SMSPool 查询结果".to_string())?;
        if status != StatusCode::OK {
            let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
            return Err(map_api_error(status, envelope.as_ref(), "查询"));
        }
        let parsed: CheckResponse =
            serde_json::from_str(&body).map_err(|_| "无法解析 SMSPool 订单".to_string())?;
        if parsed.success == Some(0) && parsed.status.is_none() {
            let envelope = ApiErrorEnvelope {
                success: parsed.success,
                message: parsed.message,
                error_type: parsed.error_type,
            };
            return Err(map_api_error(status, Some(&envelope), "查询"));
        }
        Ok(parsed)
    }

    pub(super) async fn read_activation(
        &self,
        token: &str,
        previous: &SmsOrder,
    ) -> Result<SmsOrder, String> {
        let checked = self.check_order_raw(token, &previous.id).await?;
        let status = checked.status.unwrap_or(1);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let expires_at = checked
            .expiration
            .or_else(|| checked.time_left.map(|secs| now + secs.max(0)))
            .unwrap_or(previous.expires_at);
        let code = extract_check_code(status, checked.sms);
        Ok(SmsOrder {
            provider: SmsProvider::Smspool,
            id: previous.id.clone(),
            phone: previous.phone.clone(),
            price: previous.price,
            expires_at,
            country: previous.country.clone(),
            operator: previous.operator.clone(),
            code,
            pending: is_pending_status(status),
        })
    }

    async fn lookup_order_phone(&self, token: &str, order_id: &str) -> Option<String> {
        let response = self
            .post_form(
                "request/history",
                Some(token),
                &[("search", order_id), ("length", "5")],
            )
            .send()
            .await
            .ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let body = response.text().await.ok()?;
        let items: Vec<HistoryItem> = serde_json::from_str(&body).ok()?;
        items
            .into_iter()
            .find(|item| item.order_code.as_deref() == Some(order_id))
            .and_then(|item| item.phonenumber)
            .map(|phone| normalize_phone(&phone))
            .filter(|phone| !phone.is_empty())
    }

    pub(super) async fn read_order(
        &self,
        token: &str,
        order_id: &str,
    ) -> Result<OrderSummary, String> {
        let order_id = order_id.trim();
        if order_id.is_empty() {
            return Err("请输入 SMSPool 订单号".into());
        }
        let (checked, phone) = tokio::join!(
            self.check_order_raw(token, order_id),
            self.lookup_order_phone(token, order_id)
        );
        let checked = checked?;
        let status = checked.status.unwrap_or(1);
        Ok(OrderSummary {
            phone: phone.unwrap_or_else(|| order_id.to_string()),
            status: status_name(status).to_string(),
            code: extract_check_code(status, checked.sms),
        })
    }

    pub(super) async fn finish_activation(&self, token: &str, id: &str) -> Result<(), String> {
        let response = self
            .post_form("sms/archive", Some(token), &[("orderid", id)])
            .send()
            .await
            .map_err(|_| "无法连接 SMSPool，完成结果未确认，请检查网络".to_string())?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| "无法读取 SMSPool 完成结果".to_string())?;
        if status != StatusCode::OK {
            let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
            return Err(map_api_error(status, envelope.as_ref(), "完成"));
        }
        let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
        if let Some(env) = envelope.as_ref() {
            if env.success == Some(0) {
                return Err(map_api_error(status, Some(env), "完成"));
            }
        }
        Ok(())
    }

    pub(super) async fn cancel_activation(
        &self,
        token: &str,
        id: &str,
    ) -> Result<CancelOutcome, String> {
        let response = self
            .post_form("sms/cancel", Some(token), &[("orderid", id)])
            .send()
            .await
            .map_err(|_| "无法连接 SMSPool，取消结果未确认，请检查网络".to_string())?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| "无法读取 SMSPool 取消结果".to_string())?;
        let envelope = serde_json::from_str::<ApiErrorEnvelope>(&body).ok();
        if status != StatusCode::OK {
            if is_cancel_cooldown_message(envelope.as_ref().and_then(|e| e.message.as_deref())) {
                return Ok(CancelOutcome::DeferredCooldown);
            }
            return Err(map_api_error(status, envelope.as_ref(), "取消"));
        }
        if let Some(env) = envelope.as_ref() {
            if env.success == Some(0) {
                if is_cancel_cooldown_message(env.message.as_deref()) {
                    return Ok(CancelOutcome::DeferredCooldown);
                }
                return Err(map_api_error(status, Some(env), "取消"));
            }
        }
        Ok(CancelOutcome::Cancelled)
    }
}

pub(super) async fn read_order(token: &str, order_id: &str) -> Result<OrderSummary, String> {
    api()?.read_order(token, order_id).await
}

#[cfg(test)]
mod tests;
