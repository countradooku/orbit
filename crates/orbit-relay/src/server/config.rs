//! `relay.toml`: where to listen, which hosts may publish, and the push
//! services' credentials. See `docs/RELAY.md` for an example.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// `ip:port`.
    pub listen: String,
    /// Where the relay keeps what it holds (`relay-state.json`).
    pub data: PathBuf,
    /// Hosts allowed to publish, open boxes and claim guest links.
    pub hosts: Vec<HostEntry>,
    pub apns: Option<ApnsConfig>,
    pub fcm: Option<FcmConfig>,
    /// Forward to UnifiedPush endpoints (on by default; they need no
    /// credentials).
    pub unifiedpush: bool,
    /// Most deliveries held per host.
    pub max_held: usize,
    /// Days a delivery is held before it is dropped.
    pub hold_days: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8790".into(),
            data: PathBuf::from("relay-data"),
            hosts: Vec::new(),
            apns: None,
            fcm: None,
            unifiedpush: true,
            max_held: 500,
            hold_days: 7,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostEntry {
    /// For the operator's own reference ("studio mac").
    pub name: String,
    /// Hex SHA-256 of the host's token (`orbit-relay new-token` prints it).
    pub token_sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApnsConfig {
    /// The Apple developer team id.
    pub team_id: String,
    /// The key's id (from the developer site).
    pub key_id: String,
    /// The `.p8` file.
    pub key_file: Option<PathBuf>,
    /// The `.p8` text itself, instead of a file (an environment's secret).
    pub key_pem: Option<String>,
    /// Override for tests: `https://api.push.apple.com` otherwise.
    pub endpoint: Option<String>,
    pub sandbox_endpoint: Option<String>,
}

impl ApnsConfig {
    pub fn key_pem(&self) -> Result<String, String> {
        match (&self.key_pem, &self.key_file) {
            (Some(pem), _) => Ok(pem.clone()),
            (None, Some(file)) => std::fs::read_to_string(file).map_err(|e| format!("couldn't read {}: {e}", file.display())),
            (None, None) => Err("[apns] needs key_file or key_pem".into()),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FcmConfig {
    /// The Firebase service account's JSON key file.
    pub service_account_file: Option<PathBuf>,
    /// Its JSON text itself, instead of a file.
    pub service_account_json: Option<String>,
    /// Overrides for tests.
    pub endpoint: Option<String>,
    pub token_uri: Option<String>,
}

impl FcmConfig {
    pub fn service_account_json(&self) -> Result<String, String> {
        match (&self.service_account_json, &self.service_account_file) {
            (Some(json), _) => Ok(json.clone()),
            (None, Some(file)) => std::fs::read_to_string(file).map_err(|e| format!("couldn't read {}: {e}", file.display())),
            (None, None) => Err("[fcm] needs service_account_file or service_account_json".into()),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("relay.toml: {e}"))
    }

    /// Reads the file, then applies the environment: `ORBIT_RELAY_LISTEN`,
    /// `ORBIT_RELAY_DATA`, `ORBIT_RELAY_HOST_TOKENS` (comma-separated
    /// SHA-256 digests, added to the file's), `ORBIT_RELAY_APNS_KEY` (the
    /// `.p8` text) and `ORBIT_RELAY_FCM_SERVICE_ACCOUNT` (the JSON text),
    /// for containers that pass secrets as variables.
    pub fn load(path: Option<&std::path::Path>) -> Result<Self, String> {
        let mut config = match path {
            Some(path) => Self::parse(&std::fs::read_to_string(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?)?,
            None => Self::default(),
        };
        if let Ok(listen) = std::env::var("ORBIT_RELAY_LISTEN") {
            config.listen = listen;
        }
        if let Ok(data) = std::env::var("ORBIT_RELAY_DATA") {
            config.data = data.into();
        }
        if let Ok(tokens) = std::env::var("ORBIT_RELAY_HOST_TOKENS") {
            for digest in tokens.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                config.hosts.push(HostEntry { name: "env".into(), token_sha256: digest.to_owned() });
            }
        }
        if let Ok(pem) = std::env::var("ORBIT_RELAY_APNS_KEY")
            && let Some(apns) = config.apns.as_mut()
        {
            apns.key_pem = Some(pem);
        }
        if let Ok(json) = std::env::var("ORBIT_RELAY_FCM_SERVICE_ACCOUNT") {
            config.fcm.get_or_insert_with(FcmConfig::default).service_account_json = Some(json);
        }
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        for host in &self.hosts {
            if host.token_sha256.len() != 64 || !host.token_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("host “{}”: token_sha256 must be 64 hex digits", host.name));
            }
        }
        if let Some(apns) = &self.apns
            && (apns.team_id.is_empty() || apns.key_id.is_empty())
        {
            return Err("[apns] needs team_id and key_id".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_file() {
        let config = Config::parse(
            r#"
listen = "127.0.0.1:9000"
data = "/var/lib/orbit-relay"
hold_days = 3

[[hosts]]
name = "studio"
token_sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

[apns]
team_id = "ABCDE12345"
key_id = "KEY1234567"
key_file = "/secrets/AuthKey.p8"

[fcm]
service_account_file = "/secrets/firebase.json"
"#,
        )
        .unwrap();
        assert_eq!(config.listen, "127.0.0.1:9000");
        assert_eq!(config.hosts.len(), 1);
        assert_eq!(config.hold_days, 3);
        assert!(config.unifiedpush);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_typos_and_bad_digests() {
        assert!(Config::parse("lisen = \"x\"").is_err());
        let config = Config::parse("[[hosts]]\nname = \"a\"\ntoken_sha256 = \"abc\"").unwrap();
        assert!(config.validate().is_err());
        let config = Config::parse("[apns]\nkey_file = \"k\"").unwrap();
        assert!(config.validate().is_err());
    }
}
