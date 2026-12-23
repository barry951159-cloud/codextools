use reqwest::{header::ACCEPT, redirect, Client, RequestBuilder, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OnceCell};

use super::sms_provider::{OrderSummary, PhoneTarget, SmsOrder, SmsProvider};

const PRICES_CACHE_TTL: Duration = Duration::from_secs(15);
const NO_FREE_PHONES_ERROR: &str = "5SIM 暂无可用的 OpenAI 号码";

#[derive(Deserialize)]
struct Order {
    phone: String,
    status: String,
    sms: Option<Vec<Sms>>,
}

#[derive(Clone, Deserialize)]
struct Sms {
    code: Option<String>,
    created_at: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Activation {
    pub id: u64,
    pub phone: String,
    pub price: f64,
    pub expires: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub operator: String,
    status: String,
    sms: Option<Vec<Sms>>,
}

#[derive(Debug, Clone)]
pub(super) struct CountryMeta {
    pub iso: Option<String>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PriceEntry {
    pub cost: f64,
    pub count: u64,
    #[serde(default)]
    pub rate: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CandidateRoute {
    pub country: String,
    pub operator: String,
    pub cost: f64,
    pub count: u64,
    pub rate: Option<f64>,
}

#[derive(Deserialize)]
struct PricesResponse {
    #[serde(default)]
    openai: HashMap<String, HashMap<String, PriceEntry>>,
}

#[derive(Deserialize)]
struct RawCountry {
    #[serde(default)]
    iso: HashMap<String, serde_json::Value>,
    #[serde(default)]
    prefix: HashMap<String, serde_json::Value>,
}

enum BuyError {
    NoFreePhones,
    Other(String),
}

fn latest_code(sms: &[Sms]) -> Option<String> {
    sms.iter()
        .filter_map(|sms| {
            Some((
                &sms.created_at,
                sms.code.as_ref().filter(|code| !code.is_empty())?,
            ))
        })
        .max_by(|a, b| a.0.cmp(b.0))
        .map(|(_, code)| code.clone())
}

impl Order {
    fn summary(self) -> OrderSummary {
        OrderSummary {
            code: latest_code(self.sms.as_deref().unwrap_or_default()),
            phone: self.phone,
            status: self.status,
        }
    }
}

impl Activation {
    pub(super) fn code(&self) -> Option<String> {
        latest_code(self.sms.as_deref().unwrap_or_default())
    }

    pub(super) fn pending(&self) -> bool {
        !matches!(
            self.status.as_str(),
            "FINISHED" | "CANCELED" | "TIMEOUT" | "BANNED"
        )
    }

    pub(super) fn into_sms_order(self) -> Result<SmsOrder, String> {
        let expires_at =
            time::OffsetDateTime::parse(&self.expires, &time::format_description::well_known::Rfc3339)
                .map_err(|_| "无法读取 5SIM 订单到期时间")?
                .unix_timestamp();
        let code = self.code();
        let pending = self.pending();
        Ok(SmsOrder {
            provider: SmsProvider::Fivesim,
            id: self.id.to_string(),
            phone: self.phone,
            price: self.price,
            expires_at,
            country: self.country,
            operator: self.operator,
            code,
            pending,
        })
    }
}

struct CachedPrices {
    fetched_at: Instant,
    routes: Vec<CandidateRoute>,
}

pub(super) struct Api {
    pub(super) client: Client,
    pub(super) base: String,
    guest_base: String,
    countries: OnceCell<HashMap<String, CountryMeta>>,
    prices_cache: Mutex<Option<CachedPrices>>,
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
        .map_err(|_| "无法初始化 5SIM 连接")?;
    Ok(API.get_or_init(|| Api::new(client, "https://5sim.net/v1")))
}

pub(super) fn rank_openai_candidates(
    prices: &HashMap<String, HashMap<String, PriceEntry>>,
    excluded: &HashSet<(String, String)>,
) -> Vec<CandidateRoute> {
    let mut routes = Vec::new();
    for (country, operators) in prices {
        for (operator, entry) in operators {
            if entry.count == 0 || !entry.cost.is_finite() || entry.cost <= 0.0 {
                continue;
            }
            if excluded.contains(&(country.clone(), operator.clone())) {
                continue;
            }
            routes.push(CandidateRoute {
                country: country.clone(),
                operator: operator.clone(),
                cost: entry.cost,
                count: entry.count,
                rate: entry.rate,
            });
        }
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
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.country.cmp(&b.country))
            .then_with(|| a.operator.cmp(&b.operator))
    });
    routes
}

fn normalize_phone(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('+') || trimmed.is_empty() {
        trimmed.to_string()
    } else {
        format!("+{trimmed}")
    }
}

fn parse_countries(raw: HashMap<String, RawCountry>) -> HashMap<String, CountryMeta> {
    raw.into_iter()
        .map(|(name, value)| {
            let iso = value
                .iso
                .keys()
                .next()
                .map(|code| code.trim().to_ascii_uppercase())
                .filter(|code| !code.is_empty());
            let prefix = value
                .prefix
                .keys()
                .next()
                .map(|code| code.trim().to_string())
                .filter(|code| !code.is_empty());
            (name, CountryMeta { iso, prefix })
        })
        .collect()
}

impl Api {
    pub(super) fn new(client: Client, v1_base: &str) -> Self {
        let trimmed = v1_base.trim_end_matches('/');
        Self {
            client,
            base: format!("{trimmed}/user"),
            guest_base: format!("{trimmed}/guest"),
            countries: OnceCell::new(),
            prices_cache: Mutex::new(None),
        }
    }

    fn request(&self, token: &str, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}/{path}", self.base))
            .timeout(Duration::from_secs(15))
            .bearer_auth(token)
            .header(ACCEPT, "application/json")
    }

    fn guest_request(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}/{path}", self.guest_base))
            .timeout(Duration::from_secs(15))
            .header(ACCEPT, "application/json")
    }

    async fn guest_json<T: DeserializeOwned>(&self, path: &str, action: &str) -> Result<T, String> {
        let response = self
            .guest_request(path)
            .send()
            .await
            .map_err(|_| format!("无法连接 5SIM，{action}失败，请检查网络"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| format!("无法读取 5SIM {action}结果"))?;
        if status != StatusCode::OK {
            return Err(format!("5SIM {action}失败 (HTTP {})", status.as_u16()));
        }
        serde_json::from_str(&body).map_err(|_| format!("无法解析 5SIM {action}结果"))
    }

    async fn countries_map(&self) -> HashMap<String, CountryMeta> {
        match self
            .countries
            .get_or_try_init(|| async {
                let raw: HashMap<String, RawCountry> =
                    self.guest_json("countries", "读取国家列表").await?;
                Ok::<_, String>(parse_countries(raw))
            })
            .await
        {
            Ok(map) => map.clone(),
            Err(error) => {
                log::warn!("读取 5SIM 国家元数据失败: {error}");
                HashMap::new()
            }
        }
    }

    async fn cached_openai_routes(&self, force_refresh: bool) -> Result<Vec<CandidateRoute>, String> {
        let mut cache = self.prices_cache.lock().await;
        if !force_refresh {
            if let Some(cached) = cache.as_ref() {
                if cached.fetched_at.elapsed() < PRICES_CACHE_TTL {
                    return Ok(cached.routes.clone());
                }
            }
        }
        let response: PricesResponse = self
            .guest_json("prices?product=openai", "查询价格列表")
            .await?;
        let routes = rank_openai_candidates(&response.openai, &HashSet::new());
        *cache = Some(CachedPrices {
            fetched_at: Instant::now(),
            routes: routes.clone(),
        });
        Ok(routes)
    }

    async fn response(&self, token: &str, path: &str, action: &str) -> Result<String, String> {
        let response = self
            .request(token, path)
            .send()
            .await
            .map_err(|_| format!("无法连接 5SIM，{action}结果未确认，请检查网络"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| format!("无法读取 5SIM {action}结果"))?;
        match body.trim().to_ascii_lowercase().as_str() {
            "no free phones" => return Err(NO_FREE_PHONES_ERROR.into()),
            "not enough user balance" | "not enough balance" | "insufficient balance" => {
                return Err("5SIM 余额不足".into());
            }
            "not enough rating" => return Err("5SIM 账户评级不足".into()),
            _ => {}
        }
        match status {
            StatusCode::OK => Ok(body),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err("请检查 5SIM API Token".into()),
            StatusCode::NOT_FOUND => Err("未找到该 5SIM 订单".into()),
            StatusCode::PAYMENT_REQUIRED => Err("5SIM 余额不足".into()),
            StatusCode::TOO_MANY_REQUESTS => Err("5SIM 请求过于频繁，请稍后再试".into()),
            status => Err(format!("5SIM {action}失败 (HTTP {})", status.as_u16())),
        }
    }

    async fn order<T: DeserializeOwned>(
        &self,
        token: &str,
        path: &str,
        action: &str,
    ) -> Result<T, String> {
        let body = self.response(token, path, action).await?;
        serde_json::from_str(&body).map_err(|_| "无法解析 5SIM 订单".into())
    }

    async fn buy_activation_route(
        &self,
        token: &str,
        country: &str,
        operator: &str,
    ) -> Result<Activation, BuyError> {
        let path = format!("buy/activation/{country}/{operator}/openai");
        let body = match self.response(token, &path, "购买").await {
            Ok(body) => body,
            Err(error) if error == NO_FREE_PHONES_ERROR => return Err(BuyError::NoFreePhones),
            Err(error) => return Err(BuyError::Other(error)),
        };
        let mut order: Activation =
            serde_json::from_str(&body).map_err(|_| BuyError::Other("无法解析 5SIM 订单".into()))?;
        order.phone = normalize_phone(&order.phone);
        if order.country.is_empty() {
            order.country = country.to_string();
        }
        if order.operator.is_empty() {
            order.operator = operator.to_string();
        }
        Ok(order)
    }

    pub(super) async fn buy_cheapest_activation(
        &self,
        token: &str,
        excluded: &mut HashSet<(String, String)>,
        force_refresh: bool,
    ) -> Result<(Activation, PhoneTarget), String> {
        let routes = self.cached_openai_routes(force_refresh).await?;
        let mut candidates: Vec<CandidateRoute> = routes
            .iter()
            .filter(|route| !excluded.contains(&(route.country.clone(), route.operator.clone())))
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
            match self
                .buy_activation_route(token, &candidate.country, &candidate.operator)
                .await
            {
                Ok(order) => {
                    let countries = self.countries_map().await;
                    let meta = countries.get(&order.country);
                    let target = PhoneTarget {
                        phone: order.phone.clone(),
                        iso: meta.and_then(|item| item.iso.clone()),
                        prefix: meta.and_then(|item| item.prefix.clone()),
                    };
                    return Ok((order, target));
                }
                Err(BuyError::NoFreePhones) => {
                    excluded.insert((candidate.country, candidate.operator));
                }
                Err(BuyError::Other(error)) => return Err(error),
            }
        }

        Err(NO_FREE_PHONES_ERROR.into())
    }

    #[cfg(test)]
    pub(super) async fn buy_activation(&self, token: &str) -> Result<Activation, String> {
        self.order(token, "buy/activation/england/virtual51/openai", "购买")
            .await
    }

    pub(super) async fn read_activation(&self, token: &str, id: u64) -> Result<Activation, String> {
        self.order(token, &format!("check/{id}"), "查询").await
    }

    pub(super) async fn finish_activation(&self, token: &str, id: u64) -> Result<(), String> {
        self.response(token, &format!("finish/{id}"), "完成")
            .await?;
        Ok(())
    }

    pub(super) async fn cancel_activation(&self, token: &str, id: u64) -> Result<(), String> {
        self.response(token, &format!("cancel/{id}"), "取消")
            .await?;
        Ok(())
    }
}

#[cfg(test)]
fn order_request(token: &str, order_id: &str) -> Result<RequestBuilder, String> {
    let id = order_id.parse::<u64>().map_err(|_| "请输入数字订单号")?;
    Ok(api()?.request(token, &format!("check/{id}")))
}

pub(super) async fn read_order(token: &str, order_id: &str) -> Result<OrderSummary, String> {
    let id = order_id.parse::<u64>().map_err(|_| "请输入数字订单号")?;
    api()?
        .order::<Order>(token, &format!("check/{id}"), "查询")
        .await
        .map(Order::summary)
}

#[cfg(test)]
mod tests;
