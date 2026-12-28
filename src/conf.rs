use serde::Deserialize;
use serde_json::from_reader;
use std::fs::File;
use std::io::BufReader;
use thiserror::Error;

/// Minimum length of the API password, enforced at startup (D-013).
const MIN_PASSWORD_LENGTH: usize = 12;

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

#[derive(Debug, Error)]
pub enum ConfigurationError {
    #[error("configuration file not found")]
    FileNotFound,

    #[error("error parsing configuration file")]
    ParsingError {
        #[from]
        source: serde_json::Error, // On utilise directement l'erreur de serde_json
    },

    #[error("invalid credentials: {reason}")]
    InvalidCredentials { reason: String },
}

#[derive(Deserialize, Clone)]
pub struct Configuration {
    #[serde(default = "Configuration::default_host")]
    pub host: String,
    #[serde(default = "Configuration::default_port")]
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl Configuration {
    fn default_host() -> String {
        String::from("0.0.0.0")
    }

    fn default_port() -> u16 {
        3000
    }

    /// Reject weak or publicly known credentials. Fail-closed by design
    /// (D-013): there are no built-in credentials anymore.
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if self.user.is_empty() {
            return Err(ConfigurationError::InvalidCredentials {
                reason: "user must not be empty".to_owned(),
            });
        }
        if self.password.len() < MIN_PASSWORD_LENGTH {
            return Err(ConfigurationError::InvalidCredentials {
                reason: format!(
                    "password must be at least {} characters",
                    MIN_PASSWORD_LENGTH
                ),
            });
        }
        if FORBIDDEN_PASSWORDS.contains(&self.password.to_lowercase().as_str()) {
            return Err(ConfigurationError::InvalidCredentials {
                reason: "password is a known public default and must be changed".to_owned(),
            });
        }
        if self.password == self.user {
            return Err(ConfigurationError::InvalidCredentials {
                reason: "password must not equal the user".to_owned(),
            });
        }
        Ok(())
    }
}

const CONFIG_PATH: &str = "config.json";

/// Load and validate the configuration from the working directory.
///
/// Fail-closed (D-013): a missing or broken `config.json` is fatal — the
/// daemon refuses to start instead of falling back to built-in credentials.
pub fn load_config() -> Result<Configuration, ConfigurationError> {
    load_config_from(CONFIG_PATH)
}

/// Same as [`load_config`], but reads an explicit path (used by the tests).
pub fn load_config_from(path: &str) -> Result<Configuration, ConfigurationError> {
    let file = File::open(path).map_err(|_| ConfigurationError::FileNotFound)?;
    let configuration = parse_configuration(file)?;
    configuration.validate()?;
    Ok(configuration)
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
    fn missing_credentials_is_fatal() {
        let file = write_config(r#"{"host": "0.0.0.0", "port": 3000}"#);
        // `user` and `password` have no serde default: serde rejects the file.
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::ParsingError { .. })
        ));
    }

    #[test]
    fn valid_config_is_accepted() {
        let file = write_config(
            r#"{"host": "0.0.0.0", "port": 3000, "user": "teddy", "password": "correct-horse-battery"}"#,
        );
        let configuration = load_config_from(path_of(&file)).unwrap();
        assert_eq!(configuration.user, "teddy");
        assert_eq!(configuration.password, "correct-horse-battery");
    }

    #[test]
    fn public_default_password_is_rejected() {
        let file = write_config(r#"{"user": "teddy", "password": "rocks"}"#);
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn placeholder_password_is_rejected() {
        let file = write_config(r#"{"user": "teddy", "password": "CHANGE_ME"}"#);
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn short_password_is_rejected() {
        let file = write_config(r#"{"user": "teddy", "password": "short1"}"#);
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn password_equal_to_user_is_rejected() {
        let matching = write_config(r#"{"user": "bear1234567", "password": "bear1234567"}"#);
        assert!(matches!(
            load_config_from(path_of(&matching)),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
        // a 12-char password that is not forbidden and differs from the user is accepted
        let ok_file = write_config(r#"{"user": "teddy", "password": "teddyteddy12"}"#);
        assert!(load_config_from(path_of(&ok_file)).is_ok());
    }

    #[test]
    fn empty_user_is_rejected() {
        let file = write_config(r#"{"user": "", "password": "correct-horse-battery"}"#);
        assert!(matches!(
            load_config_from(path_of(&file)),
            Err(ConfigurationError::InvalidCredentials { .. })
        ));
    }

    #[test]
    fn get_address_formats_host_and_port() {
        let configuration = Configuration {
            host: String::from("127.0.0.1"),
            port: 8080,
            user: String::from("teddy"),
            password: String::from("correct-horse-battery"),
        };
        assert_eq!(get_address(&configuration), "127.0.0.1:8080");
    }
}
