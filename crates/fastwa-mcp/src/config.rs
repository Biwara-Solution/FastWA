use std::collections::HashSet;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("set {0}")]
    Missing(&'static str),
    #[error("{0} is not valid")]
    Invalid(&'static str),
}

#[derive(Clone)]
pub struct Config {
    pub base_url: String,
    pub api_key: String,
    pub bearer: Option<String>,
    pub scopes: HashSet<String>,
    pub allowed_recipients: Option<HashSet<String>>,
    pub media_dir: Option<PathBuf>,
    pub max_media_bytes: u64,
    pub bind: String,
    pub allowed_origin_hosts: Vec<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Config")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("bearer", &self.bearer.as_ref().map(|_| "<redacted>"))
            .field("scopes", &self.scopes)
            .field("allowed_recipients", &self.allowed_recipients)
            .field("media_dir", &self.media_dir)
            .field("max_media_bytes", &self.max_media_bytes)
            .field("bind", &self.bind)
            .field("allowed_origin_hosts", &self.allowed_origin_hosts)
            .finish()
    }
}

fn list(value: &str) -> impl Iterator<Item = String> + '_ {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
}

#[must_use]
pub fn recipient_key(chat: &str) -> &str {
    match chat.split_once('@') {
        Some((number, "c.us" | "s.whatsapp.net")) => number,
        _ => chat,
    }
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let var = |name: &'static str| lookup(name).filter(|value| !value.is_empty());
        let number = |name: &'static str, default: u64| {
            var(name).map_or(Ok(default), |value| {
                value.parse().map_err(|_| ConfigError::Invalid(name))
            })
        };
        let allowed_origin_hosts = ["localhost", "127.0.0.1", "[::1]"]
            .map(str::to_owned)
            .into_iter()
            .chain(list(&var("FASTWA_MCP_ALLOWED_ORIGINS").unwrap_or_default()))
            .collect();
        let api_key = var("FASTWA_API_KEY").ok_or(ConfigError::Missing("FASTWA_API_KEY"))?;
        let bearer = var("FASTWA_MCP_BEARER");
        if bearer.as_deref() == Some(api_key.as_str()) {
            return Err(ConfigError::Invalid("FASTWA_MCP_BEARER"));
        }
        Ok(Self {
            base_url: var("FASTWA_URL")
                .unwrap_or_else(|| "http://127.0.0.1:3000".to_owned())
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            bearer,
            scopes: list(
                &var("FASTWA_MCP_SCOPES").ok_or(ConfigError::Missing("FASTWA_MCP_SCOPES"))?,
            )
            .collect(),
            allowed_recipients: var("FASTWA_MCP_ALLOWED_RECIPIENTS").map(|value| {
                list(&value)
                    .map(|entry| recipient_key(&entry).to_owned())
                    .collect()
            }),
            media_dir: var("FASTWA_MCP_MEDIA_DIR").map(PathBuf::from),
            max_media_bytes: number("FASTWA_MCP_MAX_MEDIA_BYTES", 5 * 1024 * 1024)?,
            bind: var("FASTWA_MCP_BIND").unwrap_or_else(|| "127.0.0.1:3100".to_owned()),
            allowed_origin_hosts,
        })
    }
}
