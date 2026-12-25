//! Windows toast notifications with a camera picture. A click on the toast opens that camera
//! live. Falls back to the tray balloon when toasts are not available.

use crate::app::ui_queue::{post, Cmd};
use std::cell::RefCell;
use std::path::Path;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

thread_local! {
    // keeps the click handlers of recent toasts alive
    static RECENT: RefCell<Vec<ToastNotification>> = const { RefCell::new(Vec::new()) };
}

static APP_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Windows shows toasts from a desktop app only under an ID that a Start menu shortcut stands
/// for. The installer's shortcut points at the installed exe, and Windows then knows the app
/// by that exe's path. So: installed copy with its shortcut -> toasts with pictures under that
/// ID; anything else (portable zip, dev build) -> the plain tray balloon.
pub fn register() {
    let (Some(appdata), Some(local)) = (std::env::var_os("APPDATA"), std::env::var_os("LOCALAPPDATA")) else { return };
    let lnk = std::path::PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Porchlight.lnk");
    // (the small p stays: this path is also the ID that Windows keeps the notification settings under)
    let installed = std::path::PathBuf::from(local).join(r"Programs\Porchlight\porchlight.exe");
    let exe = std::env::current_exe().unwrap_or_default();
    let same = exe.to_string_lossy().eq_ignore_ascii_case(&installed.to_string_lossy());
    if !lnk.exists() || !same {
        log::info!("not the installed copy with its Start menu shortcut: notifications use the tray balloon");
        return;
    }
    let _ = APP_ID.set(installed.display().to_string());
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Shows a toast; `camera` is opened live when it is clicked. Err = use the balloon instead.
pub fn show(title: &str, body: &str, image: Option<&Path>, camera: &str) -> windows::core::Result<()> {
    let Some(app_id) = APP_ID.get() else {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80004001u32 as i32)));
    };
    let img = image
        .map(|p| format!(r#"<image placement="hero" src="{}"/>"#, esc(&format!("file:///{}", p.display().to_string().replace('\\', "/")))))
        .unwrap_or_default();
    let xml = format!(
        r#"<toast launch="{}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{img}</binding></visual><audio silent="true"/></toast>"#,
        esc(camera),
        esc(title),
        esc(body)
    );
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let cam = camera.to_string();
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        post(Cmd::OpenLive(cam.clone()));
        Ok(())
    }))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id.as_str()))?;
    // Windows takes toasts from an app it does not know (or that the user turned off) and
    // never shows them: only use toasts when they are enabled for us
    let setting = notifier.Setting()?;
    if setting != windows::UI::Notifications::NotificationSetting::Enabled {
        log::info!("toasts not enabled for Porchlight ({:?})", setting.0);
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80070005u32 as i32)));
    }
    notifier.Show(&toast)?;
    RECENT.with(|r| {
        let mut r = r.borrow_mut();
        r.push(toast);
        if r.len() > 10 {
            r.remove(0);
        }
    });
    Ok(())
}
