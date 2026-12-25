#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Porchlight: UniFi Protect alerts as camera popups on Windows.

#[cfg(not(windows))]
fn main() {
    eprintln!("Porchlight runs on Windows only.");
}

#[cfg(windows)]
slint::include_modules!();

#[cfg(windows)]
mod app {
    pub mod audio;
    pub mod camview;
    pub mod client;
    pub mod demo;
    pub mod gdi;
    pub mod mpv;
    pub mod flyout;
    pub mod overlay;
    pub mod paint;
    pub mod past;
    pub mod popupstack;
    pub mod recordings;
    pub mod theme;
    pub mod toast;
    pub mod shortcuts;
    pub mod state;
    pub mod surface;
    pub mod slotmark;
    pub mod sys;
    pub mod tls;
    pub mod tray;
    pub mod ui;
    pub mod ui_queue;
    pub mod updater;
}

#[cfg(windows)]
fn main() {
    use app::state::{App, Args};
    use app::ui_queue::{push, set_handler, Cmd};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    app::sys::init_logging();
    // A panic on the UI thread would otherwise leave the process hanging on its way out
    // (seen with the window system's event loop); log it and end the process outright.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("crash: {info}");
        default_hook(info);
        if std::thread::current().name() == Some("main") {
            log::logger().flush();
            unsafe {
                let _ = windows::Win32::System::Threading::TerminateProcess(windows::Win32::System::Threading::GetCurrentProcess(), 3);
            }
        }
    }));

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut args = Args { demo: false, after_update: None, reopen: vec![] };
    let mut i = 0;
    let mut open_settings = false;
    let mut settings_page = 0u32;
    let mut script = String::new();
    while i < argv.len() {
        match argv[i].as_str() {
            "--demo" => args.demo = true,
            "--reopen" => {
                args.reopen = argv.get(i + 1).map(|s| s.split(',').filter(|c| !c.is_empty()).map(String::from).collect()).unwrap_or_default();
                i += 1;
            }
            "--after-update" => {
                args.after_update = argv.get(i + 1).and_then(|p| p.parse().ok());
                i += 1;
            }
            "--autostart" => {}
            "--script" => {
                script = argv.get(i + 1).cloned().unwrap_or_default();
                i += 1;
            }
            "--settings" => {
                open_settings = true;
                if let Some(n) = argv.get(i + 1).and_then(|p| p.parse::<u32>().ok()) {
                    settings_page = n;
                    i += 1;
                }
            }
            other => log::warn!("unknown argument {other}"),
        }
        i += 1;
    }
    log::info!("Porchlight {} starting (demo={}, after_update={:?})", porchlight::VERSION, args.demo, args.after_update);

    // One Porchlight per user session. A second start opens Settings in the first one.
    // The demo runs beside a real instance; an update hand-over shares the mutex with the old process.
    if !args.demo {
        unsafe {
            // (a copy with its own folders is a test copy, and runs beside the real one)
            let home = std::env::var("PORCHLIGHT_HOME").unwrap_or_default().replace(['\\', '/', ':'], "_");
            let name = app::sys::wide(&format!("Local\\PorchlightSingleInstance{home}"));
            let _m = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            if GetLastError() == ERROR_ALREADY_EXISTS && args.after_update.is_none() {
                let cls = app::sys::wide("PorchlightTray");
                if let Ok(h) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                    // this start has the right to the foreground; the running one needs it
                    let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY);
                    let _ = PostMessageW(h, app::tray::WM_SHOW_SETTINGS, WPARAM(0), LPARAM(0));
                }
                log::info!("already running; asked it to open Settings");
                return;
            }
            std::mem::forget(_m);
        }
        app::updater::cleanup_old();
        app::shortcuts::update_uninstaller();
        app::sys::sync_installed_version();
    }

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("porchlight-net")
            .build()
            .expect("tokio runtime"),
    );


    app::toast::register();
    app::tray::create();
    let first_run = !app::sys::config_dir().join("settings.json").exists();
    let demo = args.demo;
    let state = Rc::new(RefCell::new(App::new(rt.clone(), args)));
    {
        let st = state.clone();
        set_handler(Box::new(move |c| {
            if let Ok(mut a) = st.try_borrow_mut() {
                a.handle(c);
            } else {
                // a nested message loop (menu, dialog) while handling: try again shortly
                slint::Timer::single_shot(std::time::Duration::from_millis(15), move || push(c));
            }
        }));
    }
    let tick = slint::Timer::default();
    tick.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(250), || push(Cmd::Tick));
    if (first_run && !demo) || open_settings {
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || push(Cmd::Menu(if settings_page > 0 { 500 + settings_page } else { 22 })));
    }
    if demo {
        slint::Timer::single_shot(std::time::Duration::from_millis(500), || app::tray::notify("Porchlight demo", "Test cameras and a scripted run of alerts. Nothing is sent anywhere."));
    }

    run_script(&script);

    if let Err(e) = slint::run_event_loop_until_quit() {
        log::error!("event loop: {e}");
    }
    state.borrow_mut().shutdown();
    log::info!("Porchlight stopped");
    app::sys::closing("app state");
    drop(state);
    app::sys::closing("network");
    if let Ok(rt) = Arc::try_unwrap(rt) {
        rt.shutdown_timeout(std::time::Duration::from_millis(500));
    }
    app::sys::end_process();
}

/// Test hook: `--script "2000:menu=20,4000:traymenu,6000:hotkey=3"` queues commands at
/// the given times (ms after start), so menus and windows can be checked without clicking.
/// `--script -` takes them from standard input instead, a line each, as they come.
#[cfg(windows)]
fn run_script(script: &str) {
    if script == "-" {
        std::thread::spawn(|| {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                let (name, arg) = line.split_once('=').unwrap_or((&line, ""));
                let (name, arg) = (name.trim().to_string(), arg.trim().to_string());
                let _ = slint::invoke_from_event_loop(move || script_step(&name, arg));
            }
        });
        return;
    }
    for step in script.split(',').filter(|s| !s.trim().is_empty()) {
        let Some((at, action)) = step.split_once(':') else { continue };
        let Ok(at) = at.trim().parse::<u64>() else { continue };
        let (name, arg) = action.split_once('=').unwrap_or((action, ""));
        let (name, arg) = (name.trim().to_string(), arg.trim().to_string());
        slint::Timer::single_shot(std::time::Duration::from_millis(at), move || script_step(&name, arg));
    }
}

#[cfg(windows)]
fn script_step(name: &str, arg: String) {
    use app::ui_queue::{push, Cmd};
    match name {
        "menu" => push(Cmd::Menu(arg.parse().unwrap_or(0))),
        "trayclick" => push(Cmd::TrayClick),
        "hotkey" => push(Cmd::Hotkey(arg.parse().unwrap_or(0))),
        "traymenu" => push(Cmd::TrayMenu),
        "checkupdates" => push(Cmd::Ui(app::ui::UiAct::CheckUpdates)),
        "quit" => push(Cmd::Menu(99)),
        "clip" => push(Cmd::Clip(arg.parse().unwrap_or(0))),
        // stands in for choosing another corner in Settings (0 to 3, in the order shown there)
        "corner" => push(Cmd::Corner(arg.parse().unwrap_or(0))),
        "older" => push(Cmd::Ui(app::ui::UiAct::HistoryMore)),
        "history" => push(Cmd::FillHistory(arg.parse().unwrap_or(10))),
        // stands in for the Windows theme; the app looks again when Windows sends WM_SETTINGCHANGE
        "wintheme" => std::env::set_var("PORCHLIGHT_THEME", arg),
        "panic" => panic!("scripted test panic"),
        other => log::warn!("script: unknown action {other}"),
    }
}
