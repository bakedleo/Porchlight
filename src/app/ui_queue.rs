//! The UI thread's command queue. Window procedures and background threads never touch the
//! app state directly: they queue a `Cmd`, and the app handles the queue from the event loop.

use crate::app::camview::Btn;
use crate::app::client::ToUi;
use porchlight::core::placement::{snap, Rect};
use std::cell::RefCell;
use windows::Win32::Foundation::HWND;

#[derive(Debug)]
pub enum Cmd {
    Button { view: u64, btn: Btn },
    Talk { view: u64, down: bool },
    /// Right-click on a camera window: its menu.
    ViewMenu { view: u64 },
    /// A snapshot decoded for the clipboard (DIB and PNG bytes).
    Clipboard { dib: Vec<u8>, png: Vec<u8> },
    Moved { view: u64 },
    TrayMenu,
    TrayClick,
    BalloonClick,
    Menu(u32),
    Hotkey(i32),
    Resumed,
    Client(ToUi),
    /// Snapshot saved for the history entry of this camera (path).
    Thumbnail { camera: String, when_ms: i64, path: String },
    /// A stream URL arrived for a view (or an error text).
    StreamUrl { view: u64, url: Result<String, String> },
    /// A talkback session for a call view is ready (or failed).
    Talkback { view: u64, result: Result<porchlight::core::protect::TalkbackSession, String> },
    MicLevel { level: f32 },
    /// A toast was clicked: watch this camera.
    OpenLive(String),
    /// A toast's picture is ready (or failed: path None).
    ToastReady { camera: String, title: String, body: String, path: Option<String> },
    /// Up or Down in a camera window: change that camera's volume.
    Volume { view: u64, up: bool },
    /// A click in the tray flyout.
    Flyout(crate::app::flyout::Hit),
    /// A camera picture for the tray flyout arrived.
    FlyThumb { camera: String, thumb: crate::app::flyout::Thumb },
    Update(crate::app::updater::UpdateMsg),
    Viewer(crate::app::viewer::ViewerCmd),
    Ui(crate::app::ui::UiAct),
    Tick,
}

thread_local! {
    static QUEUE: RefCell<Vec<Cmd>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: RefCell<bool> = const { RefCell::new(false) };
    static HANDLER: RefCell<Option<Box<dyn FnMut(Cmd)>>> = const { RefCell::new(None) };
    /// Rects of the open wall windows, for snapping while one is dragged.
    pub static WALL_RECTS: RefCell<Vec<(isize, Rect)>> = const { RefCell::new(Vec::new()) };
    pub static WORK_AREAS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

pub fn set_handler(h: Box<dyn FnMut(Cmd)>) {
    HANDLER.with(|x| *x.borrow_mut() = Some(h));
}

/// Queues a command (UI thread only).
pub fn push(c: Cmd) {
    QUEUE.with(|q| q.borrow_mut().push(c));
    let need = SCHEDULED.with(|s| !std::mem::replace(&mut *s.borrow_mut(), true));
    if need {
        let _ = slint::invoke_from_event_loop(drain);
    }
}

/// Queues a command from any thread.
pub fn post(c: Cmd) {
    // Cmd holds only Send data
    struct SendCmd(Cmd);
    unsafe impl Send for SendCmd {}
    let c = SendCmd(c);
    let _ = slint::invoke_from_event_loop(move || {
        let c = c;
        push(c.0)
    });
}

pub fn drain() {
    SCHEDULED.with(|s| *s.borrow_mut() = false);
    loop {
        let batch: Vec<Cmd> = QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
        if batch.is_empty() {
            break;
        }
        let handler = HANDLER.with(|h| h.borrow_mut().take());
        if handler.is_none() {
            // re-entered while the handler runs (a modal loop): the outer drain picks these up
            QUEUE.with(|q| {
                let mut q = q.borrow_mut();
                let rest = std::mem::take(&mut *q);
                *q = batch;
                q.extend(rest);
            });
            break;
        }
        if let Some(mut h) = handler {
            for c in batch {
                h(c);
            }
            HANDLER.with(|x| {
                let mut slot = x.borrow_mut();
                if slot.is_none() {
                    *slot = Some(h);
                }
            });
        }
    }
}

pub fn snap_wall(hwnd: HWND, r: Rect) -> Rect {
    let others: Vec<Rect> = WALL_RECTS.with(|w| w.borrow().iter().filter(|(h, _)| *h != hwnd.0 as isize).map(|(_, r)| *r).collect());
    let work = WORK_AREAS.with(|w| {
        let w = w.borrow();
        w.iter().copied().find(|a| a.intersects(&r)).or_else(|| w.first().copied())
    });
    match work {
        Some(work) => snap(r, &others, work, 12),
        None => r,
    }
}
