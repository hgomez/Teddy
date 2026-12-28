use serde::Deserialize;
use serde_json::from_reader;
use std::fs::File;
use std::io::BufReader;
use thiserror::Error;

/// Minimum length of the API password, enforced at startup (D-013).
const MIN_PASSWORD_LENGTH: usize = 12;

/// Minimum length of an explicit bearer token, enforced at startup (D-015).
const MIN_TOKEN_LENGTH: usize = 16;

/// Passwords that must never be used: they are published in this repository,
/// its documentation and its packages (D-013). Comparison is case-insensitive.
const FORBIDDEN_PASSWORDS: &[&str] = &[
    "rocks",
    "teddy",
    "teddyrocks",
    "password",
    "admin",
    "secret",
    "changeme",
    "change_me",
];

/// Environment variables that override the values found in `config.json`
/// (D-014/D-015). They let a deployment keep secrets out of the conffile, e.g.
/// via a systemd `EnvironmentFile=` (mode 0600) or a secret manager. The config
/// file stays mandatory (D-013); these variables only supply the auth material.
const ENV_USER: &str = "TEDDY_USER";
const ENV_PASSWORD: &str = "TEDDY_PASSWORD";
/// Explicit bearer token (D-015): takes precedence over everything and puts
/// the daemon in token-only mode (credentials become optional).
const ENV_TOKEN: &str = "TEDDY_TOKEN";

#[derive(Debug, Error)]
pub enum ConfigurationError {
    #[error("configuration file not found")]
    FileNotFound,

    #[error("error parsing configuration file")]
    ParsingError {
        #[from]
        source: serde_json::Error, // On utilise directement l'erreur de serde_json
    },

    #[error(
        "configuration file {path} is world-accessible; it holds credentials, tighten its permissions (e.g. chmod 640 root:teddy)"
    )]
    WorldAccessible { path: String },

    #[error("invalid credentials: {reason}")]
    InvalidCredentials { reason: String },
}

#[derive(Deserialize, Clone)]
pub struct Configuration {
    #[serde(default = "Configuration::default_host")]
    pub host: String,
    #[serde(default = "Configuration::default_port")]
    pub port: u16,
    /// Optional in the file: may be supplied by `TEDDY_USER` instead (D-014).
    pub user: Option<String>,
    /// Optional in the file: may be supplied by `TEDDY_PASSWORD` instead (D-014).
    pub password: Option<String>,
    /// Optional explicit bearer token (D-015); may be supplied by `TEDDY_TOKEN`
    /// instead. When set, it is the only accepted credential and `user`/
    /// `password` become optional (token-only mode).
    pub token: Option<String>,
}

/// The effective auth material after applying environment overrides and
/// validation (D-015). Exactly one mode is active:
/// - [`Credentials::Token`]: an explicit bearer token; it is the only accepted
///   credential and `user`/`password` are irrelevant.
/// - [`Credentials::Basic`]: a username/password pair; the bearer token is
///   derived as Base64(`user:password`) and accepted bare or as `Bearer`.
#[derive(Clone)]
pub enum Credentials {
    Token(String),
    Basic { user: String, password: String },
}

impl Configuration {
    fn default_host() -> String {
        String::from("0.0.0.0")
    }

    fn default_port() -> u16 {
        3000
    }

    /// Resolve the effective auth material: `TEDDY_TOKEN`/`token` take
    /// precedence over everything, then `TEDDY_USER`/`TEDDY_PASSWORD` over the
    /// file, then the merged result is validated (D-013 fail-closed +
    /// D-014 overrides + D-015 token-only mode).
    pub fn credentials(&self) -> Result<Credentials, ConfigurationError> {
        self.credentials_with(
            std::env::var(ENV_USER).ok(),
            std::env::var(ENV_PASSWORD).ok(),
            std::env::var(ENV_TOKEN).ok(),
        )
    }

    /// Same as [`credentials`], but with explicit environment values so it can
    /// be unit-tested without touching the process environment. An explicit
    /// token (environment or file) wins over credentials and puts the daemon
    /// in token-only mode (D-015).
    pub fn credentials_with(
        &self,
        env_user: Option<String>,
        env_password: Option<String>,
        env_token: Option<String>,
    ) -> Result<Credentials, ConfigurationError> {
        // An explicit token wins over everything: token-only mode (D-015).
        let token = env_token.or_else(|| self.token.clone());
        if let Some(token) = token {
            if token.len() < MIN_TOKEN_LENGTH {
                return Err(ConfigurationError::InvalidCredentials {
                    reason: format!(
                        "token must be at least {} characters (set it in config.json or via {ENV_TOKEN})",
                        MIN_TOKEN_LENGTH
                    ),
                });
            }
            return Ok(Credentials::Token(token));
        }

        let user = env_user.or_else(|| self.user.clone()).unwrap_or_default();
        let password = env_password
            .or_else(|| self.password.clone())
            .unwrap_or_default();

        if user.is_empty() {
            return Err(ConfigurationError::InvalidCredentials {
                reason: format!("user is missing (set it in config.json or via {ENV_USER})"),
            });
        }
        if password.len() < MIN_PASSWORD_LENGTH {
            return Err(ConfigurationError::InvalidCredentials {
                reason: format!(
                    "password must be at least {} characters (set it in config.json or via {ENV_PASSWORD})",
                    MIN_PASSWORD_LENGTH
                ),
            });
        }
        if FORBIDDEN_PASSWORDS.contains(&password.to_lowercase().as_str()) {
            return Err(ConfigurationError::InvalidCredentials {
                reason: "password is a known public default and must be changed".to_owned(),
            });
        }
        if password == user {
            return Err(ConfigurationError::InvalidCredentials {
                reason: "password must not equal the user".to_owned(),
            });
        }
        Ok(Credentials::Basic { user, password })
    }
}

const CONFIG_PATH: &str = "config.json";

/// Load and parse `config.json` from the working directory, rejecting
/// world-accessible files. Fail-closed (D-013): a missing or broken file is
/// fatal. Credentials are resolved and validated separately by
/// [`Configuration::credentials`].
pub fn load_config() -> Result<Configuration, ConfigurationError> {
    load_config_from(CONFIG_PATH)
}

/// Same as [`load_config`], but reads an explicit path (used by the tests).
pub fn load_config_from(path: &str) -> Result<Configuration, ConfigurationError> {
    check_not_world_accessible(path)?;
    let file = File::open(path).map_err(|_| ConfigurationError::FileNotFound)?;
    parse_configuration(file)
}

/// Reject a config file that anyone other than its owner can read/write/execute:
/// it holds credentials (D-014). Group read is allowed — the daemon's group
/// needs it (packaged mode is `0640 root:teddy`). No-op on non-unix platforms.
#[cfg(unix)]
fn check_not_world_accessible(path: &str) -> Result<(), ConfigurationError> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(path).map_err(|_| ConfigurationError::FileNotFound)?;
    if metadata.permissions().mode() & 0o007 != 0 {
        return Err(ConfigurationError::WorldAccessible {
            path: path.to_owned(),
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_not_world_accessible(_path: &str) -> Result<(), ConfigurationError> {
    Ok(())
}

fn parse_configuration(file: File) -> Result<Configuration, ConfigurationError> {
    let reader = BufReader::new(file);
    // The ? operator automatically converts serde_json::Error into ConfigurationError::ParsingError
    let configuration: Configuration = from_reader(reader)?;
    Ok(configuration)
}

pub fn get_address(config: &Configuration) -> String {
    format!("{}:{}", config.host, config.port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_config(content: &str) -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(content.as_bytes()).unwrap();
        file.flush().unwrap();
        file
    }

    fn path_of(file: &NamedTempFile) -> &str {
        file.path().to_str().unwrap()
    }

    fn config(user: Option<&str>, password: Option<&str>) -> Configuration {
        Configuration {
            host: String::from("0.0.0.0"),
            port: 3000,
            user: user.map(String::from),
            password: password.map(String::from),
            token: None,
        }
    }

    #[test]
    fn missing_file_is_fatal() {
        assert!(matches!(
            load_config_from("/nonexistent/config.json"),
            Err(ConfigurationError::FileNotFound)
        ));
    }

    #[test]
    fn broken_json_is_fatal() {
        let file = write_config("{ not json");
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::ParsingError { .. })
        ));
    }

    #[test]
    fn valid_config_parses_without_credentials() {
        // Credentials may live entirely in the environment (D-014).
        let file = write_config(r#"{"host": "0.0.0.0", "port": 3000}"#);
        let configuration = load_config_from(path_of(&file)).unwrap();
        assert!(configuration.user.is_none());
        assert!(configuration.password.is_none());
    }

    #[test]
    fn credentials_from_file_are_accepted() {
        let configuration = config(Some("teddy"), Some("correct-horse-battery"));
        let credentials = configuration.credentials_with(None, None, None).unwrap();
        match credentials {
            Credentials::Basic { user, password } => {
                assert_eq!(user, "teddy");
                assert_eq!(password, "correct-horse-battery");
            }
            Credentials::Token(_) => panic!("expected Basic credentials"),
        }
    }

    #[test]
    fn missing_credentials_are_rejected() {
        let configuration = config(None, None);
        assert!(matches!(
            configuration.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn public_default_password_is_rejected() {
        let configuration = config(Some("teddy"), Some("rocks"));
        assert!(matches!(
            configuration.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn placeholder_password_is_rejected() {
        let configuration = config(Some("teddy"), Some("CHANGE_ME"));
        assert!(matches!(
            configuration.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn short_password_is_rejected() {
        let configuration = config(Some("teddy"), Some("short1"));
        assert!(matches!(
            configuration.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn password_equal_to_user_is_rejected() {
        let matching = config(Some("bear1234567"), Some("bear1234567"));
        assert!(matches!(
            matching.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
        // a 12-char password that is not forbidden and differs from the user is accepted
        let ok = config(Some("teddy"), Some("teddyteddy12"));
        assert!(ok.credentials_with(None, None, None).is_ok());
    }

    #[test]
    fn env_override_replaces_file_credentials() {
        let configuration = config(Some("fileuser"), Some("filepass12345"));
        let credentials = configuration
            .credentials_with(
                Some(String::from("envuser")),
                Some(String::from("envpass12345678")),
                None,
            )
            .unwrap();
        match credentials {
            Credentials::Basic { user, password } => {
                assert_eq!(user, "envuser");
                assert_eq!(password, "envpass12345678");
            }
            Credentials::Token(_) => panic!("expected Basic credentials"),
        }
    }

    #[test]
    fn env_override_is_partial() {
        // only the password comes from the environment, the user stays in the file
        let configuration = config(Some("fileuser"), Some("weakpass"));
        let credentials = configuration
            .credentials_with(None, Some(String::from("envpass12345678")), None)
            .unwrap();
        match credentials {
            Credentials::Basic { user, password } => {
                assert_eq!(user, "fileuser");
                assert_eq!(password, "envpass12345678");
            }
            Credentials::Token(_) => panic!("expected Basic credentials"),
        }
    }

    #[test]
    fn weak_env_override_is_still_rejected() {
        // validation applies to the merged result, not just the file
        let configuration = config(Some("teddy"), Some("goodpass12345"));
        assert!(matches!(
            configuration.credentials_with(None, Some(String::from("rocks")), None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn explicit_token_from_env_is_accepted() {
        let configuration = config(Some("teddy"), Some("correct-horse-battery"));
        let credentials = configuration
            .credentials_with(None, None, Some(String::from("a-strong-explicit-token")))
            .unwrap();
        assert!(matches!(
            credentials,
            Credentials::Token(token) if token == "a-strong-explicit-token"
        ));
    }

    #[test]
    fn explicit_token_from_file_is_accepted() {
        let mut configuration = config(None, None);
        configuration.token = Some(String::from("a-strong-explicit-token"));
        let credentials = configuration.credentials_with(None, None, None).unwrap();
        assert!(matches!(
            credentials,
            Credentials::Token(token) if token == "a-strong-explicit-token"
        ));
    }

    #[test]
    fn token_mode_makes_credentials_optional() {
        // no user/password at all, only a token (D-015)
        let mut configuration = config(None, None);
        configuration.token = Some(String::from("a-strong-explicit-token"));
        assert!(configuration.credentials_with(None, None, None).is_ok());
    }

    #[test]
    fn short_token_is_rejected() {
        let mut configuration = config(None, None);
        configuration.token = Some(String::from("short"));
        assert!(matches!(
            configuration.credentials_with(None, None, None),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn empty_token_is_rejected() {
        let configuration = config(None, None);
        assert!(matches!(
            configuration.credentials_with(None, None, Some(String::from(""))),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn world_accessible_config_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let file = write_config(r#"{"user": "teddy", "password": "correct-horse-battery"}"#);
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::WorldAccessible { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn owner_only_config_is_accepted() {
        use std::os::unix::fs::PermissionsExt;
        let file = write_config(r#"{"user": "teddy", "password": "correct-horse-battery"}"#);
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_config_from(path_of(&file)).is_ok());
    }

    #[test]
    fn get_address_formats_host_and_port() {
        let configuration = Configuration {
            host: String::from("127.0.0.1"),
            port: 8080,
            user: None,
            password: None,
            token: None,
        };
        assert_eq!(get_address(&configuration), "127.0.0.1:8080");
    }
}
