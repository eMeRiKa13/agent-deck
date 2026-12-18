//! macOS Electron Safe Storage. Only the two supported apps' own Keychain items
//! can be requested; service and account never come from the dashboard or a DB.
use std::time::Duration;

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};

pub(super) enum DesktopApp {
    Claude,
    Cursor,
}

pub(super) async fn key(app: DesktopApp) -> Result<[u8; 16], String> {
    let (service, account) = match app {
        DesktopApp::Claude => ("Claude Safe Storage", "Claude Key"),
        DesktopApp::Cursor => ("Cursor Safe Storage", "Cursor Key"),
    };
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command
        .args(["find-generic-password", "-s", service, "-a", account, "-w"])
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .map_err(|_| format!("Délai dépassé pour {service}"))?
        .map_err(|_| format!("Trousseau inaccessible pour {service}"))?;
    if !output.status.success() {
        return Err(format!("Accès à {service} refusé ou indisponible"));
    }
    let mut password = output.stdout;
    while matches!(password.last(), Some(b'\n' | b'\r')) {
        password.pop();
    }
    if password.is_empty() {
        return Err(format!("Clé {service} vide"));
    }
    let mut key = [0; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&password, b"saltysalt", 1003, &mut key);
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
