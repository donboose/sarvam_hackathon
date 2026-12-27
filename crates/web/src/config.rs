use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use url::Url;

pub struct Config {
    pub listen: SocketAddr,
    pub dist: PathBuf,
    pub results: PathBuf,
    pub database: PathBuf,
    /// Scheme and host of the public site, exactly as browsers send it in `Origin`.
    pub origin: String,
    pub github: Option<Github>,
    pub worker_token_sha256: Option<[u8; 32]>,
    pub trusted_proxies: Vec<Network>,
    pub egress_interface: Option<String>,
    pub egress_limit: u64,
    pub mirror_url: Option<String>,
}

/// No `Debug`, so the secret cannot be logged by accident.
#[derive(Clone)]
pub struct Github {
    pub client_id: String,
    pub client_secret: String,
    pub web: String,
    pub api: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_vars(std::env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        }))
    }

    fn from_vars(vars: impl Iterator<Item = (String, String)>) -> Result<Self> {
        let mut vars: HashMap<String, String> = vars
            .filter_map(|(name, value)| {
                let name = name.strip_prefix("DOBARA_WEB_")?.to_owned();
                (!value.trim().is_empty()).then(|| (name, value.trim().to_owned()))
            })
            .collect();
        let mut take = |name: &str| vars.remove(name);

        let listen = take("LISTEN").unwrap_or_else(|| "127.0.0.1:8080".into());
        let listen = listen.parse().context("DOBARA_WEB_LISTEN")?;
        let origin = take("ORIGIN");
        if let Some(origin) = &origin {
            check_origin(origin)?;
        }
        let github = match (take("GITHUB_CLIENT_ID"), take("GITHUB_CLIENT_SECRET")) {
            (Some(client_id), Some(client_secret)) => {
                ensure!(origin.is_some(), "login needs DOBARA_WEB_ORIGIN");
                Some(Github {
                    client_id,
                    client_secret,
                    web: "https://github.com".into(),
                    api: "https://api.github.com".into(),
                })
            }
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => {
                bail!("set both DOBARA_WEB_GITHUB_CLIENT_ID and _CLIENT_SECRET, or neither")
            }
        };
        let mirror_url = take("MIRROR_URL");
        if let Some(mirror) = &mirror_url {
            let url = Url::parse(mirror).context("DOBARA_WEB_MIRROR_URL")?;
            ensure!(
                url.scheme() == "https",
                "DOBARA_WEB_MIRROR_URL must be https"
            );
        }
        let egress_interface = take("EGRESS_INTERFACE");
        if let Some(name) = &egress_interface {
            ensure!(
                !name.starts_with('.') && !name.contains('/'),
                "DOBARA_WEB_EGRESS_INTERFACE must be an interface name"
            );
        }
        let egress_limit = match take("EGRESS_LIMIT_BYTES") {
            Some(bytes) => bytes.parse().context("DOBARA_WEB_EGRESS_LIMIT_BYTES")?,
            None => 1_000_000_000,
        };
        ensure!(
            egress_limit > 0,
            "DOBARA_WEB_EGRESS_LIMIT_BYTES must not be 0"
        );

        let config = Self {
            listen,
            dist: take("DIST").unwrap_or_else(|| "dist".into()).into(),
            results: take("RESULTS")
                .unwrap_or_else(|| "results/latest.json".into())
                .into(),
            database: take("DATABASE")
                .unwrap_or_else(|| "dobara-web.sqlite".into())
                .into(),
            origin: origin.unwrap_or_default(),
            github,
            worker_token_sha256: take("WORKER_TOKEN_SHA256")
                .map(|hex| {
                    crate::secrets::parse_hash(&hex)
                        .context("DOBARA_WEB_WORKER_TOKEN_SHA256 must be 64 hex characters")
                })
                .transpose()?,
            trusted_proxies: take("TRUSTED_PROXIES")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(Network::parse)
                .collect::<Result<_>>()?,
            egress_interface,
            egress_limit,
            mirror_url,
        };
        if let Some(name) = vars.keys().next() {
            bail!("unknown setting DOBARA_WEB_{name}");
        }
        Ok(config)
    }
}

/// `https` only, except on this machine: the cookies need a secure context.
fn check_origin(origin: &str) -> Result<()> {
    let url = Url::parse(origin).context("DOBARA_WEB_ORIGIN")?;
    ensure!(
        url.origin().ascii_serialization() == origin,
        "DOBARA_WEB_ORIGIN must look like https://example.com"
    );
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && local),
        "DOBARA_WEB_ORIGIN must be https"
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    address: IpAddr,
    prefix: u8,
}

impl Network {
    pub fn parse(text: &str) -> Result<Self> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let address: IpAddr = address
            .parse()
            .with_context(|| format!("bad address {text}"))?;
        let bits = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix
                .parse()
                .with_context(|| format!("bad network {text}"))?,
            None => bits,
        };
        ensure!(prefix <= bits, "bad network {text}");
        Ok(Self { address, prefix })
    }

    pub fn contains(&self, other: IpAddr) -> bool {
        match (self.address, other) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let shift = 32 - u32::from(self.prefix);
                (u32::from(a) ^ u32::from(b))
                    .checked_shr(shift)
                    .unwrap_or(0)
                    == 0
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let shift = 128 - u32::from(self.prefix);
                (u128::from(a) ^ u128::from(b))
                    .checked_shr(shift)
                    .unwrap_or(0)
                    == 0
            }
            (IpAddr::V4(_), IpAddr::V6(_)) | (IpAddr::V6(_), IpAddr::V4(_)) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Config> {
        Config::from_vars(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())))
    }

    #[test]
    fn read_only_by_default() {
        let config = load(&[]).unwrap();
        assert!(config.github.is_none() && config.worker_token_sha256.is_none());
        assert_eq!(config.egress_limit, 1_000_000_000);
    }

    #[test]
    fn refuses_bad_settings() {
        for (name, value) in [
            ("DOBARA_WEB_GITHUB_CLIENT_ID", "id"),
            ("DOBARA_WEB_ORIGIN", "http://example.com"),
            ("DOBARA_WEB_ORIGIN", "https://example.com/"),
            ("DOBARA_WEB_MIRROR_URL", "javascript:alert(1)"),
            ("DOBARA_WEB_WORKER_TOKEN_SHA256", "abc"),
            ("DOBARA_WEB_TRUSTED_PROXIES", "10.0.0.0/33"),
            ("DOBARA_WEB_EGRESS_INTERFACE", "../../etc"),
            ("DOBARA_WEB_TYPO", "1"),
        ] {
            assert!(load(&[(name, value)]).is_err(), "{name}={value}");
        }
    }

    #[test]
    fn networks() {
        let inside =
            |net: &str, ip: &str| Network::parse(net).unwrap().contains(ip.parse().unwrap());
        assert!(inside("10.1.0.0/16", "10.1.255.1"));
        assert!(!inside("10.1.0.0/16", "10.2.0.1"));
        assert!(inside("127.0.0.1", "127.0.0.1"));
        assert!(!inside("127.0.0.1", "127.0.0.2"));
        assert!(inside("0.0.0.0/0", "8.8.8.8"));
        assert!(!inside("0.0.0.0/0", "::1"));
        assert!(inside("2400:cb00::/32", "2400:cb00:1::1"));
        assert!(!inside("2400:cb00::/32", "2400:cb01::1"));
    }
}
