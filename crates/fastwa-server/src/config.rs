use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use axum::http::Uri;
use fastwa_core::port::Redacted;
use fastwa_core::sessions::{DEFAULT_CONCURRENT_STARTS, DEFAULT_START_DEADLINE};
use fastwa_store::MasterKey;
use tracing::level_filters::LevelFilter;
use zeroize::Zeroizing;

pub const CONNECTION_DRAIN: Duration = Duration::from_secs(30);
pub const SESSION_CLOSE: Duration = Duration::from_secs(10);

pub const DEFAULT_BIND: &str = "0.0.0.0:3000";
const DEFAULT_METRICS_BIND: &str = "0.0.0.0:9090";
const DEFAULT_DATA_DIR: &str = "/data";
const DEFAULT_MAX_BODY_BYTES: usize = 1_048_576;
const DEFAULT_MAX_MEDIA_BYTES: u64 = 25 * 1024 * 1024;
const DEFAULT_SPOOL_QUOTA_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const DEFAULT_FILES_LIFETIME_SECONDS: u64 = 600;
const DEFAULT_MEDIA_DOWNLOAD_TIMEOUT_SECONDS: u64 = 120;
pub const MIN_ADMIN_KEY_LENGTH: usize = 32;
const DEFAULT_BASE_URL: &str = "http://localhost:3000";
const DEFAULT_FFMPEG_PATH: &str = "/usr/local/bin/ffmpeg";
const DEFAULT_SCRATCH_DIR: &str = "/scratch";
const DEFAULT_RATE_PER_SECOND: u32 = 100;
const DEFAULT_RATE_BURST: u32 = 200;
const DEFAULT_AUDIT_RETENTION_DAYS: u64 = 90;
const SECONDS_PER_DAY: u64 = 86_400;
const MASTER_KEY_BYTES: usize = 32;
const SECRET_FILE_MAX_BYTES: u64 = 4096;
#[cfg(unix)]
const GROUP_AND_OTHERS: u32 = 0o077;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{name} is required")]
    Missing { name: &'static str },
    #[error("{name} is not valid: {reason}")]
    Invalid {
        name: &'static str,
        reason: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AllowedHost {
    host: String,
    port: Option<u16>,
}

const METADATA_ADDRESSES: [IpAddr; 4] = [
    IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
    IpAddr::V4(Ipv4Addr::new(192, 0, 0, 192)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)),
];

fn is_internal_only(ip: IpAddr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || METADATA_ADDRESSES.contains(&ip)
        || match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.is_broadcast(),
            IpAddr::V6(v6) => v6.is_unicast_link_local(),
        }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookAllow(Vec<AllowedHost>);

impl WebhookAllow {
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let invalid = |reason| ConfigError::Invalid {
            name: "FASTWA_WEBHOOK_ALLOW",
            reason,
        };
        let mut hosts = Vec::new();
        for entry in text.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            if entry.contains("://") || entry.contains('/') || entry.contains('@') {
                return Err(invalid("entries are host or host:port, not URLs"));
            }
            let (host, port) = match entry.rsplit_once(':') {
                Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => (
                    host,
                    Some(port.parse().map_err(|_| invalid("port is out of range"))?),
                ),
                _ => (entry, None),
            };
            if host.is_empty() {
                return Err(invalid("an entry has no host"));
            }
            hosts.push(AllowedHost {
                host: host.to_ascii_lowercase(),
                port,
            });
        }
        Ok(Self(hosts))
    }

    #[must_use]
    pub fn permits_address(&self, address: SocketAddr) -> bool {
        let ip = address.ip().to_canonical();
        if !is_internal_only(ip) {
            return true;
        }
        let text = ip.to_string();
        self.0.iter().any(|allowed| {
            allowed.host == text && allowed.port.is_none_or(|port| port == address.port())
        })
    }

    #[must_use]
    pub fn permits(&self, url: &str) -> bool {
        let Ok(uri) = url.parse::<Uri>() else {
            return false;
        };
        let default_port = match uri.scheme_str() {
            Some("http") => 80,
            Some("https") => 443,
            _ => return false,
        };
        let Some(authority) = uri.authority() else {
            return false;
        };
        if authority.as_str().contains('@') {
            return false;
        }
        let host = authority.host().to_ascii_lowercase();
        let port = authority.port_u16().unwrap_or(default_port);
        self.0
            .iter()
            .any(|allowed| allowed.host == host && allowed.port.is_none_or(|p| p == port))
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub metrics_bind: SocketAddr,
    pub data_dir: PathBuf,
    pub admin_key: Redacted,
    pub master_key: Option<Redacted>,
    pub webhook_allow: WebhookAllow,
    pub max_body_bytes: usize,
    pub max_media_bytes: u64,
    pub spool_quota_bytes: u64,
    pub files_lifetime: Duration,
    pub base_url: String,
    pub ffmpeg_path: PathBuf,
    pub scratch_dir: PathBuf,
    pub rate_per_second: u32,
    pub rate_burst: u32,
    pub send_rate_per_second: u32,
    pub send_burst: u32,
    pub concurrent_starts: usize,
    pub start_deadline: Duration,
    pub media_download_timeout: Duration,
    pub signal_cache_bytes: Option<usize>,
    pub audit_retention: Duration,
    pub resend_pending: bool,
    pub worker_id: Option<String>,
    pub log_level: LevelFilter,
    pub loose_secret_files: Vec<&'static str>,
}

#[must_use]
pub fn master_key_from_hex(text: &str) -> Option<MasterKey> {
    if text.len() != MASTER_KEY_BYTES * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = Zeroizing::new([0_u8; MASTER_KEY_BYTES]);
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(MasterKey::from_bytes(*bytes))
}

fn parsed<T: FromStr>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
) -> Result<T, ConfigError> {
    let text = lookup(name).unwrap_or_else(|| default.to_owned());
    text.trim().parse().map_err(|_| ConfigError::Invalid {
        name,
        reason: "unreadable value",
    })
}

fn positive<T: FromStr + Default + PartialEq>(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
) -> Result<T, ConfigError> {
    let value: T = parsed(lookup, name, default)?;
    if value == T::default() {
        return Err(ConfigError::Invalid {
            name,
            reason: "must be at least 1",
        });
    }
    Ok(value)
}

fn read_secret_file(
    path: &str,
    file_name: &'static str,
    loose: &mut Vec<&'static str>,
) -> Result<Zeroizing<Vec<u8>>, ConfigError> {
    let invalid = |reason| ConfigError::Invalid {
        name: file_name,
        reason,
    };
    let metadata = std::fs::metadata(path).map_err(|_| invalid("the file cannot be read"))?;
    if !metadata.is_file() {
        return Err(invalid("the path is not a regular file"));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & GROUP_AND_OTHERS != 0 {
        loose.push(file_name);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    File::open(path)
        .and_then(|file| file.take(SECRET_FILE_MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| invalid("the file cannot be read"))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > SECRET_FILE_MAX_BYTES {
        return Err(invalid("the file is larger than 4096 bytes"));
    }
    Ok(bytes)
}

fn secret(
    lookup: &impl Fn(&str) -> Option<String>,
    names: &[&str],
    file_name: &'static str,
    loose: &mut Vec<&'static str>,
) -> Result<Option<Zeroizing<String>>, ConfigError> {
    let invalid = |reason| ConfigError::Invalid {
        name: file_name,
        reason,
    };
    if let Some(path) = lookup(file_name).filter(|path| !path.trim().is_empty()) {
        let bytes = read_secret_file(path.trim(), file_name, loose)?;
        let text = Zeroizing::new(
            String::from_utf8(bytes.to_vec()).map_err(|_| invalid("the file is not text"))?,
        );
        let value = text.trim_end();
        if value.is_empty() {
            return Err(invalid("the file is empty"));
        }
        return Ok(Some(Zeroizing::new(value.to_owned())));
    }
    Ok(names
        .iter()
        .find_map(|name| lookup(name).filter(|value| !value.trim().is_empty()))
        .map(Zeroizing::new))
}

fn master_key_secret(
    lookup: &impl Fn(&str) -> Option<String>,
    loose: &mut Vec<&'static str>,
) -> Result<Option<Zeroizing<String>>, ConfigError> {
    let key = secret(
        lookup,
        &["FASTWA_MASTER_KEY"],
        "FASTWA_MASTER_KEY_FILE",
        loose,
    )?;
    if let Some(text) = &key
        && master_key_from_hex(text.trim()).is_none()
    {
        return Err(ConfigError::Invalid {
            name: "FASTWA_MASTER_KEY",
            reason: "expected 64 hex characters",
        });
    }
    Ok(key)
}

fn admin_key_secret(
    lookup: &impl Fn(&str) -> Option<String>,
    loose_secret_files: &mut Vec<&'static str>,
) -> Result<Zeroizing<String>, ConfigError> {
    let admin_key = secret(
        lookup,
        &["WAHA_API_KEY", "WHATSAPP_API_KEY"],
        "WAHA_API_KEY_FILE",
        loose_secret_files,
    )?
    .ok_or(ConfigError::Missing {
        name: "WAHA_API_KEY",
    })?;
    if admin_key.trim().chars().count() < MIN_ADMIN_KEY_LENGTH {
        return Err(ConfigError::Invalid {
            name: "WAHA_API_KEY",
            reason: "must be at least 32 characters",
        });
    }
    Ok(admin_key)
}

impl Config {
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let non_empty = |name: &str| lookup(name).filter(|value| !value.trim().is_empty());
        let mut loose_secret_files = Vec::new();
        let admin_key = admin_key_secret(&lookup, &mut loose_secret_files)?;
        let master_key = master_key_secret(&lookup, &mut loose_secret_files)?;
        Ok(Self {
            bind: parsed(&lookup, "FASTWA_BIND", DEFAULT_BIND)?,
            metrics_bind: parsed(&lookup, "FASTWA_METRICS_BIND", DEFAULT_METRICS_BIND)?,
            data_dir: PathBuf::from(
                non_empty("FASTWA_DATA_DIR").unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned()),
            ),
            admin_key: Redacted::new(admin_key.trim().to_owned()),
            master_key: master_key.map(|text| Redacted::new(text.trim().to_owned())),
            webhook_allow: WebhookAllow::parse(
                &lookup("FASTWA_WEBHOOK_ALLOW").unwrap_or_default(),
            )?,
            max_body_bytes: positive(
                &lookup,
                "FASTWA_MAX_BODY_BYTES",
                &DEFAULT_MAX_BODY_BYTES.to_string(),
            )?,
            max_media_bytes: positive(
                &lookup,
                "FASTWA_MAX_MEDIA_BYTES",
                &DEFAULT_MAX_MEDIA_BYTES.to_string(),
            )?,
            spool_quota_bytes: positive(
                &lookup,
                "FASTWA_SPOOL_QUOTA_BYTES",
                &DEFAULT_SPOOL_QUOTA_BYTES.to_string(),
            )?,
            files_lifetime: Duration::from_secs(positive(
                &lookup,
                "WHATSAPP_FILES_LIFETIME",
                &DEFAULT_FILES_LIFETIME_SECONDS.to_string(),
            )?),
            base_url: non_empty("WAHA_BASE_URL")
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
                .trim()
                .trim_end_matches('/')
                .to_owned(),
            ffmpeg_path: PathBuf::from(
                non_empty("FASTWA_FFMPEG_PATH").unwrap_or_else(|| DEFAULT_FFMPEG_PATH.to_owned()),
            ),
            scratch_dir: PathBuf::from(
                non_empty("FASTWA_SCRATCH_DIR").unwrap_or_else(|| DEFAULT_SCRATCH_DIR.to_owned()),
            ),
            rate_per_second: positive(
                &lookup,
                "FASTWA_RATE_LIMIT_PER_SECOND",
                &DEFAULT_RATE_PER_SECOND.to_string(),
            )?,
            rate_burst: positive(
                &lookup,
                "FASTWA_RATE_LIMIT_BURST",
                &DEFAULT_RATE_BURST.to_string(),
            )?,
            send_rate_per_second: positive(&lookup, "FASTWA_SEND_RATE_PER_SECOND", "5")?,
            send_burst: positive(&lookup, "FASTWA_SEND_BURST", "20")?,
            concurrent_starts: positive(
                &lookup,
                "FASTWA_CONCURRENT_STARTS",
                &DEFAULT_CONCURRENT_STARTS.to_string(),
            )?,
            start_deadline: Duration::from_secs(positive(
                &lookup,
                "FASTWA_START_DEADLINE_SECONDS",
                &DEFAULT_START_DEADLINE.as_secs().to_string(),
            )?),
            media_download_timeout: Duration::from_secs(positive(
                &lookup,
                "FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS",
                &DEFAULT_MEDIA_DOWNLOAD_TIMEOUT_SECONDS.to_string(),
            )?),
            signal_cache_bytes: match non_empty("FASTWA_SIGNAL_CACHE_BYTES") {
                Some(_) => Some(positive(&lookup, "FASTWA_SIGNAL_CACHE_BYTES", "1")?),
                None => None,
            },
            audit_retention: Duration::from_secs(
                positive::<u64>(
                    &lookup,
                    "FASTWA_AUDIT_RETENTION_DAYS",
                    &DEFAULT_AUDIT_RETENTION_DAYS.to_string(),
                )?
                .saturating_mul(SECONDS_PER_DAY),
            ),
            resend_pending: parsed(&lookup, "FASTWA_RESEND_PENDING", "false")?,
            worker_id: non_empty("WAHA_WORKER_ID"),
            log_level: parsed(&lookup, "FASTWA_LOG_LEVEL", "info")?,
            loose_secret_files,
        })
    }

    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }
}
