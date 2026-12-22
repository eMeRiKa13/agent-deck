#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod domain;
mod providers;
mod utils;
mod window_state;

use domain::{fits_json, DashboardSnapshot};
use tauri::{webview::NewWindowResponse, Url, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

const ENCHANTER_EN_URL: &str = "https://enchanter.gg/en/";
const ENCHANTER_FR_URL: &str = "https://enchanter.gg/fr/";
const GITHUB_URL: &str = "https://github.com/eMeRiKa13/agent-deck";
const CORSAIR_EN_URL: &str = "https://www.corsair.com/us/en/p/monitors/cc-9011311-ww/corsair-xeneon-edge-14-5-lcd-touchscreen-white-cc-9011311-ww";
const CORSAIR_FR_URL: &str = "https://www.corsair.com/fr/fr/p/monitors/cc-9011311-ww/corsair-xeneon-edge-14-5-lcd-touchscreen-white-cc-9011311-ww";

#[tauri::command]
async fn get_dashboard_snapshot(
    include_quotas: Option<bool>,
) -> Result<DashboardSnapshot, &'static str> {
    let snapshot = providers::dashboard_snapshot(include_quotas.unwrap_or(true)).await;
    if !fits_json(&snapshot, 4 * 1024 * 1024) {
        return Err("Dashboard unavailable");
    }
    Ok(snapshot)
}

fn external_url(link_id: &str, locale: &str) -> Option<&'static str> {
    match (link_id, locale) {
        ("enchanter", "en") => Some(ENCHANTER_EN_URL),
        ("enchanter", "fr") => Some(ENCHANTER_FR_URL),
        ("github", "en" | "fr") => Some(GITHUB_URL),
        ("corsair", "en") => Some(CORSAIR_EN_URL),
        ("corsair", "fr") => Some(CORSAIR_FR_URL),
        _ => None,
    }
}

#[tauri::command]
fn open_external_link(
    app: tauri::AppHandle,
    link_id: String,
    locale: String,
) -> Result<(), String> {
    let url = external_url(&link_id, &locale)
        .ok_or_else(|| "External link is not allowed".to_string())?;

    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "Cannot open external link".to_string())
}

// Navigation is independent of the About links, which open in the system browser.
fn dashboard_url(url: &Url, dev: bool) -> bool {
    if !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "" | "/" | "/index.html")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let origin = (url.scheme(), url.host_str(), url.port());
    if dev {
        origin == ("http", Some("127.0.0.1"), Some(1421))
    } else if cfg!(target_os = "windows") {
        origin == ("http", Some("tauri.localhost"), None)
    } else {
        origin == ("tauri", Some("localhost"), None)
    }
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            let config = app
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == "main")
                .ok_or("Missing main window configuration")?;
            WebviewWindowBuilder::from_config(app, config)?
                .on_navigation(|url| dashboard_url(url, tauri::is_dev()))
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .build()?;
            window_state::restore_main_window(app.handle());
            Ok(())
        })
        .on_window_event(window_state::handle_window_event)
        .invoke_handler(tauri::generate_handler![
            get_dashboard_snapshot,
            open_external_link
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Agent Deck");

    app.run(|app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            window_state::save_main_window(app_handle);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_dashboard_document_can_navigate() {
        let local = |s: &str, dev| dashboard_url(&Url::parse(s).unwrap(), dev);
        let production = if cfg!(target_os = "windows") {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        for path in ["", "/", "/index.html"] {
            assert!(local(&format!("{production}{path}"), false));
            assert!(local(&format!("http://127.0.0.1:1421{path}"), true));
        }
        assert!(!local("http://127.0.0.1:1421/", false));
        assert!(!local(production, true));
        for url in [
            GITHUB_URL,
            "tauri://localhost/private",
            "tauri://localhost.other/",
            "tauri://user@localhost/",
            "tauri://localhost:80/",
            "file:///index.html",
            "http://127.0.0.1:1422/",
            "http://127.0.0.1:1421/?next=test",
            "about:blank",
        ] {
            assert!(!local(url, false) && !local(url, true));
        }
    }

    #[test]
    fn external_links_are_exactly_allow_listed() {
        assert_eq!(external_url("enchanter", "en"), Some(ENCHANTER_EN_URL));
        assert_eq!(external_url("enchanter", "fr"), Some(ENCHANTER_FR_URL));
        assert_eq!(external_url("github", "en"), Some(GITHUB_URL));
        assert_eq!(external_url("github", "fr"), Some(GITHUB_URL));
        assert_eq!(external_url("corsair", "en"), Some(CORSAIR_EN_URL));
        assert_eq!(external_url("corsair", "fr"), Some(CORSAIR_FR_URL));
    }

    #[test]
    fn arbitrary_external_links_are_rejected() {
        assert_eq!(external_url("unknown", "en"), None);
        assert_eq!(external_url("https://example.com", "fr"), None);
        assert_eq!(external_url("corsair", "de"), None);
    }
}
