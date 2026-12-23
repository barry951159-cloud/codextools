use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SmsProvider {
    #[default]
    Smspool,
    Fivesim,
}

impl SmsProvider {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Smspool => "SMSPool",
            Self::Fivesim => "5SIM",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct OrderSummary {
    pub(super) phone: String,
    pub(super) status: String,
    pub(super) code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PhoneTarget {
    pub phone: String,
    pub iso: Option<String>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct SmsOrder {
    pub provider: SmsProvider,
    pub id: String,
    pub phone: String,
    pub price: f64,
    pub expires_at: i64,
    pub country: String,
    pub operator: String,
    pub code: Option<String>,
    pub pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CancelOutcome {
    Cancelled,
    DeferredCooldown,
}

#[derive(Clone, Copy)]
pub(super) enum SmsBackend<'a> {
    Smspool(&'a super::smspool::Api),
    Fivesim(&'a super::fivesim::Api),
}

impl SmsBackend<'_> {
    pub(super) fn provider(&self) -> SmsProvider {
        match self {
            Self::Smspool(_) => SmsProvider::Smspool,
            Self::Fivesim(_) => SmsProvider::Fivesim,
        }
    }

    pub(super) async fn buy_cheapest_activation(
        &self,
        token: &str,
        excluded: &mut HashSet<(String, String)>,
        force_refresh: bool,
    ) -> Result<(SmsOrder, PhoneTarget), String> {
        match self {
            Self::Smspool(api) => {
                api.buy_cheapest_activation(token, excluded, force_refresh)
                    .await
            }
            Self::Fivesim(api) => {
                let (activation, target) = api
                    .buy_cheapest_activation(token, excluded, force_refresh)
                    .await?;
                Ok((activation.into_sms_order()?, target))
            }
        }
    }

    pub(super) async fn read_activation(
        &self,
        token: &str,
        order: &SmsOrder,
    ) -> Result<SmsOrder, String> {
        match self {
            Self::Smspool(api) => api.read_activation(token, order).await,
            Self::Fivesim(api) => {
                let id = order
                    .id
                    .parse::<u64>()
                    .map_err(|_| "无效的 5SIM 订单号".to_string())?;
                api.read_activation(token, id).await?.into_sms_order()
            }
        }
    }

    pub(super) async fn finish_activation(&self, token: &str, id: &str) -> Result<(), String> {
        match self {
            Self::Smspool(api) => api.finish_activation(token, id).await,
            Self::Fivesim(api) => {
                let id = id
                    .parse::<u64>()
                    .map_err(|_| "无效的 5SIM 订单号".to_string())?;
                api.finish_activation(token, id).await
            }
        }
    }

    pub(super) async fn cancel_activation(
        &self,
        token: &str,
        id: &str,
    ) -> Result<CancelOutcome, String> {
        match self {
            Self::Smspool(api) => api.cancel_activation(token, id).await,
            Self::Fivesim(api) => {
                let id = id
                    .parse::<u64>()
                    .map_err(|_| "无效的 5SIM 订单号".to_string())?;
                api.cancel_activation(token, id).await?;
                Ok(CancelOutcome::Cancelled)
            }
        }
    }
}
