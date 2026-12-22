use crate::auth::{auth_token_object, normalize_last_refresh_value};
use crate::models::{AccountSourceKind, StoredAccount};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct AccountExport<'a> {
    accounts: Vec<ExportAccount<'a>>,
}

#[derive(Serialize)]
#[serde(
    tag = "sourceKind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ExportAccount<'a> {
    Chatgpt {
        auth_json: ChatgptAuth<'a>,
    },
    Relay {
        auth_json: ApiAuth<'a>,
        api_base_url: Option<&'a str>,
        model_name: Option<&'a str>,
    },
}

#[derive(Serialize)]
struct ChatgptAuth<'a> {
    auth_mode: &'static str,
    tokens: Tokens<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_refresh: Option<String>,
}

#[derive(Serialize)]
struct Tokens<'a> {
    access_token: Option<&'a str>,
    id_token: Option<&'a str>,
    refresh_token: Option<&'a str>,
    account_id: &'a str,
}

#[derive(Serialize)]
struct ApiAuth<'a> {
    auth_mode: &'static str,
    #[serde(rename = "OPENAI_API_KEY")]
    api_key: Option<&'a str>,
}

impl<'a> AccountExport<'a> {
    pub(crate) fn new(accounts: impl Iterator<Item = &'a StoredAccount>) -> Self {
        Self {
            accounts: accounts.map(ExportAccount::from).collect(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.accounts.len()
    }
}

impl<'a> From<&'a StoredAccount> for ExportAccount<'a> {
    fn from(account: &'a StoredAccount) -> Self {
        match account.source_kind {
            AccountSourceKind::Chatgpt => {
                let tokens = auth_token_object(&account.auth_json);
                let token = |key: &str| tokens?.get(key)?.as_str();
                Self::Chatgpt {
                    auth_json: ChatgptAuth {
                        auth_mode: "chatgpt",
                        tokens: Tokens {
                            access_token: token("access_token"),
                            id_token: token("id_token"),
                            refresh_token: token("refresh_token"),
                            account_id: token("account_id").unwrap_or(&account.account_id),
                        },
                        last_refresh: account
                            .auth_json
                            .get("last_refresh")
                            .and_then(normalize_last_refresh_value),
                    },
                }
            }
            AccountSourceKind::Relay => Self::Relay {
                auth_json: ApiAuth {
                    auth_mode: "apikey",
                    api_key: account.api_key.as_deref(),
                },
                api_base_url: account.api_base_url.as_deref(),
                model_name: account.model_name.as_deref(),
            },
        }
    }
}
