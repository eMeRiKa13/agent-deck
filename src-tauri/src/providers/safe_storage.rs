//! macOS Safe Storage and Claude Code OAuth. Only the supported Keychain items
//! can be requested; service and account never come from the dashboard or a DB.
use super::quota::QuotaError;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};

pub(super) enum DesktopApp {
    Claude,
    Cursor,
}

const COOLDOWN: Duration = Duration::from_secs(600);
static CLAUDE: Mutex<Option<Instant>> = Mutex::const_new(None);
static CURSOR: Mutex<Option<Instant>> = Mutex::const_new(None);
static OAUTH: Mutex<Option<Instant>> = Mutex::const_new(None);

// Serialize requests for each item. Only remember failures, never the secret.
async fn guarded<T>(
    last_failure: &Mutex<Option<Instant>>,
    read: impl AsyncFnOnce() -> Result<T, QuotaError>,
) -> Result<T, QuotaError> {
    let mut last = last_failure.lock().await;
    if last.is_some_and(|time| time.elapsed() < COOLDOWN) {
        return Err(QuotaError::Access);
    }
    let result = read().await;
    *last = result.is_err().then(Instant::now);
    result
}

pub(super) async fn oauth() -> Result<Zeroizing<Vec<u8>>, QuotaError> {
    guarded(&OAUTH, async || {
        read_item("Claude Code-credentials", None).await
    })
    .await
}

async fn read_item(
    service: &'static str,
    account: Option<&'static str>,
) -> Result<Zeroizing<Vec<u8>>, QuotaError> {
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command.args(["find-generic-password", "-s", service]);
    if let Some(account) = account {
        command.args(["-a", account]);
    }
    command
        .arg("-w")
        .kill_on_drop(true)
        .stderr(std::process::Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .map_err(|_| QuotaError::Access)?
        .map_err(|_| QuotaError::Access)?;
    let mut password = Zeroizing::new(output.stdout);
    while matches!(password.last(), Some(b'\n' | b'\r')) {
        password.pop();
    }
    if !output.status.success() || password.is_empty() {
        return Err(QuotaError::Access);
    }
    Ok(password)
}

pub(super) async fn key(app: DesktopApp) -> Result<Zeroizing<[u8; 16]>, QuotaError> {
    let (service, account, guard) = match app {
        DesktopApp::Claude => ("Claude Safe Storage", "Claude Key", &CLAUDE),
        DesktopApp::Cursor => ("Cursor Safe Storage", "Cursor Key", &CURSOR),
    };
    let password = guarded(guard, async || read_item(service, Some(account)).await).await?;
    let mut key = Zeroizing::new([0; 16]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&password, b"saltysalt", 1003, &mut *key);
    Ok(key)
}

pub(super) fn decrypt<'a>(data: &'a mut [u8], key: &[u8; 16]) -> Result<&'a [u8], String> {
    if !data.starts_with(b"v10") {
        return Err("Format Safe Storage inconnu".to_string());
    }
    cbc::Decryptor::<aes::Aes128>::new(key.into(), (&[b' '; 16]).into())
        .decrypt_padded_mut::<Pkcs7>(&mut data[3..])
        .map_err(|_| "Déchiffrement Safe Storage impossible".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refusal_suppresses_retries_for_that_item_only() {
        let gate = Mutex::new(None);
        let denied = guarded(&gate, async || Err::<(), _>(QuotaError::Access)).await;
        assert_eq!(denied, Err(QuotaError::Access));
        assert_eq!(
            guarded(&gate, async || Ok(())).await,
            Err(QuotaError::Access)
        );
        assert!(guarded(&Mutex::new(None), async || Ok(())).await.is_ok());
        *gate.lock().await = Some(Instant::now() - COOLDOWN);
        assert!(guarded(&gate, async || Ok(())).await.is_ok());
        assert!(gate.lock().await.is_none());
    }
}
