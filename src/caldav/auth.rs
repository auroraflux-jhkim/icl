//! Credential loading from environment variables with async 1Password CLI fallback.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;
use tracing::warn;

use crate::error::{Error, Result};

const OP_CLI_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TOKEN_FILE_BYTES: usize = 64 * 1024;

/// iCloud CalDAV credentials with redacted `Debug` output.
///
/// # Examples
///
/// ```
/// use icl::caldav::Credentials;
///
/// let creds = Credentials::new("user@example.com", "app-specific-password")?;
/// assert_eq!(creds.username(), "user@example.com");
/// assert!(!format!("{creds:?}").contains("app-specific-password"));
/// # Ok::<(), icl::Error>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    username: String,
    password: String,
}

impl Credentials {
    /// Construct validated CalDAV credentials.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CredentialsMissing`] if `username` or `password` is empty.
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Result<Self> {
        let username = username.into();
        let password = password.into();
        if username.trim().is_empty() || password.trim().is_empty() {
            return Err(Error::CredentialsMissing(
                "CalDAV username and password must not be empty".to_owned(),
            ));
        }
        Ok(Self { username, password })
    }

    /// Return the CalDAV account username.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Return the CalDAV app-specific password.
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Async secret backend used for 1Password CLI fallback (native `async fn` in trait).
trait SecretReader {
    async fn read_secret(&self, reference: &str, token: &str) -> Result<String>;
}

struct OpCliSecretReader {
    config_dir: PathBuf,
    timeout: Duration,
}

impl SecretReader for OpCliSecretReader {
    async fn read_secret(&self, reference: &str, token: &str) -> Result<String> {
        // Explicitly pin OP_CONFIG_DIR to ~/.config/op:
        // When the 1Password desktop app is installed, accessing the app group container
        // (~/Library/Group Containers/2BUA8C4S2C.com.agilebits/) from the op CLI triggers
        // repeated macOS TCC kTCCServiceSystemPolicyAppData prompts.
        // Forcing the XDG path bypasses the app container and uses the cloud API directly.
        let mut cmd = Command::new("op");
        cmd.kill_on_drop(true)
            .env("OP_SERVICE_ACCOUNT_TOKEN", token)
            .env("OP_CONFIG_DIR", &self.config_dir)
            .args(["read", reference]);

        let output = tokio::time::timeout(self.timeout, cmd.output())
            .await
            .map_err(|_| Error::OpTimeout {
                timeout: self.timeout,
            })?
            .map_err(Error::OpSpawn)?;

        if !output.status.success() {
            return Err(Error::OpFailed {
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }

        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }
}

/// Load credentials from `ICLOUD_CALDAV_USERNAME` / `ICLOUD_CALDAV_PASSWORD`,
/// falling back to the 1Password CLI if either variable is unset or empty.
pub(super) async fn load_credentials() -> Result<Credentials> {
    let home = home_dir();
    let reader = OpCliSecretReader {
        config_dir: op_config_dir(&home),
        timeout: OP_CLI_TIMEOUT,
    };
    let token_path = op_token_path(&home);
    load_credentials_with(|key| std::env::var(key).ok(), &token_path, &reader).await
}

async fn load_credentials_with<F, R>(
    env_var: F,
    token_path: &Path,
    reader: &R,
) -> Result<Credentials>
where
    F: Fn(&str) -> Option<String>,
    R: SecretReader,
{
    let username = env_var("ICLOUD_CALDAV_USERNAME");
    let password = env_var("ICLOUD_CALDAV_PASSWORD");
    if let (Some(username), Some(password)) = (username, password)
        && !username.is_empty()
        && !password.is_empty()
    {
        return Ok(Credentials { username, password });
    }

    warn!("ICLOUD_CALDAV_USERNAME/PASSWORD not set, falling back to 1Password");
    load_from_1password(&env_var, token_path, reader).await
}

async fn load_from_1password<F, R>(
    env_var: &F,
    token_path: &Path,
    reader: &R,
) -> Result<Credentials>
where
    F: Fn(&str) -> Option<String>,
    R: SecretReader,
{
    // Optional fallback: read credentials with the 1Password CLI.
    // Set ICL_OP_USERNAME_REF and ICL_OP_PASSWORD_REF to op:// references,
    // and provide a service account token via OP_SERVICE_ACCOUNT_TOKEN
    // or ~/.config/op/service-account-token.
    let Some(username_ref) = env_var("ICL_OP_USERNAME_REF") else {
        return Err(Error::CredentialsMissing(
            "set ICLOUD_CALDAV_USERNAME/ICLOUD_CALDAV_PASSWORD, or ICL_OP_USERNAME_REF/ICL_OP_PASSWORD_REF for 1Password"
                .to_owned(),
        ));
    };
    let Some(password_ref) = env_var("ICL_OP_PASSWORD_REF") else {
        return Err(Error::CredentialsMissing(
            "ICL_OP_PASSWORD_REF is not set".to_owned(),
        ));
    };

    let token = match env_var("OP_SERVICE_ACCOUNT_TOKEN") {
        Some(t) if !t.trim().is_empty() => t.trim().to_owned(),
        _ => read_bounded_token_file(token_path, MAX_TOKEN_FILE_BYTES).await?,
    };

    let (username, password) = tokio::try_join!(
        reader.read_secret(&username_ref, &token),
        reader.read_secret(&password_ref, &token),
    )?;

    Credentials::new(username, password)
}

async fn read_bounded_token_file(path: &Path, max_bytes: usize) -> Result<String> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|source| Error::TokenFileRead {
            path: path.to_path_buf(),
            source,
        })?;
    if meta.len() > max_bytes as u64 {
        return Err(Error::TokenFileTooLarge {
            path: path.to_path_buf(),
            limit: max_bytes,
        });
    }
    let contents =
        tokio::fs::read_to_string(path)
            .await
            .map_err(|source| Error::TokenFileRead {
                path: path.to_path_buf(),
                source,
            })?;
    Ok(contents.trim().to_owned())
}

fn op_config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("op")
}

fn op_token_path(home: &Path) -> PathBuf {
    op_config_dir(home).join("service-account-token")
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeSecretReader {
        secrets: HashMap<String, String>,
        expected_token: String,
    }

    impl SecretReader for FakeSecretReader {
        fn read_secret(
            &self,
            reference: &str,
            token: &str,
        ) -> impl std::future::Future<Output = Result<String>> {
            assert_eq!(token, self.expected_token);
            let result = self
                .secrets
                .get(reference)
                .cloned()
                .ok_or_else(|| Error::OpFailed {
                    stderr: format!("not found: {reference}"),
                });
            std::future::ready(result)
        }
    }

    #[test]
    fn test_credentials_debug_redacts_password() {
        let creds = Credentials::new("user@example.com", "super-secret-password").unwrap();
        let rendered = format!("{creds:?}");
        assert!(rendered.contains("user@example.com"));
        assert!(!rendered.contains("super-secret-password"));
        assert!(rendered.contains("<redacted>"));

        assert!(matches!(
            Credentials::new("", "pass"),
            Err(Error::CredentialsMissing(_))
        ));
        assert!(matches!(
            Credentials::new("user", "  "),
            Err(Error::CredentialsMissing(_))
        ));
    }

    #[tokio::test]
    async fn test_load_credentials_prefers_direct_env_vars() {
        let reader = FakeSecretReader {
            secrets: HashMap::new(),
            expected_token: String::new(),
        };
        let env = HashMap::from([
            ("ICLOUD_CALDAV_USERNAME", "alice@icloud.com".to_owned()),
            ("ICLOUD_CALDAV_PASSWORD", "abcd-efgh".to_owned()),
        ]);

        let creds = load_credentials_with(
            |k| env.get(k).cloned(),
            Path::new("/nonexistent/token"),
            &reader,
        )
        .await
        .unwrap();
        assert_eq!(creds.username(), "alice@icloud.com");
        assert_eq!(creds.password(), "abcd-efgh");
    }

    #[tokio::test]
    async fn test_load_credentials_1password_fallback_with_env_token() {
        let reader = FakeSecretReader {
            secrets: HashMap::from([
                ("op://vault/user".to_owned(), "bob@icloud.com".to_owned()),
                ("op://vault/pass".to_owned(), "secret-pass".to_owned()),
            ]),
            expected_token: "tok-123".to_owned(),
        };
        let env = HashMap::from([
            ("ICL_OP_USERNAME_REF", "op://vault/user".to_owned()),
            ("ICL_OP_PASSWORD_REF", "op://vault/pass".to_owned()),
            ("OP_SERVICE_ACCOUNT_TOKEN", "  tok-123 \n".to_owned()),
        ]);

        let creds = load_credentials_with(
            |k| env.get(k).cloned(),
            Path::new("/nonexistent/token"),
            &reader,
        )
        .await
        .unwrap();
        assert_eq!(creds.username(), "bob@icloud.com");
        assert_eq!(creds.password(), "secret-pass");
    }

    #[tokio::test]
    async fn test_load_credentials_missing_env_returns_typed_error() {
        let reader = FakeSecretReader {
            secrets: HashMap::new(),
            expected_token: String::new(),
        };
        let err = load_credentials_with(|_| None, Path::new("/nonexistent/token"), &reader)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::CredentialsMissing(_)));
        assert!(err.to_string().contains("ICLOUD_CALDAV_USERNAME"));
    }

    #[tokio::test]
    async fn test_read_bounded_token_file_enforces_limit() {
        let path =
            std::env::temp_dir().join(format!("icl-token-test-{}.txt", uuid::Uuid::new_v4()));
        tokio::fs::write(&path, "x".repeat(128)).await.unwrap();

        let ok = read_bounded_token_file(&path, 256).await.unwrap();
        assert_eq!(ok.len(), 128);

        let err = read_bounded_token_file(&path, 64).await.unwrap_err();
        assert!(matches!(err, Error::TokenFileTooLarge { limit: 64, .. }));

        let _ = tokio::fs::remove_file(&path).await;
    }
}
