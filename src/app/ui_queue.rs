//! The UI thread's command queue. Window procedures and background threads never touch the
//! app state directly: they queue a `Cmd`, and the app handles the queue from the event loop.

use crate::app::camview::Btn;
use crate::app::client::ToUi;
use porchlight::core::placement::{drop_slot, snap, Corner, Rect};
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
    /// A move or resize ended. `resized`: the user pulled at an edge.
    Moved { view: u64, resized: bool },
    /// Another app changed the shared stack, or it is needed fresh: look again.
    StackChanged,
    /// Test hook: another corner for the stack.
    Corner(usize),
    TrayMenu,
    /// Windows changed its theme or accent colour.
    ThemeChanged,
    /// A camera row of the tray panel was dragged to another place (rows as shown).
    FlyMove { from: usize, to: usize },
    /// Right-click on a camera row of the tray panel.
    FlyCamMenu(usize),
    TrayClick,
    BalloonClick,
    Menu(u32),
    /// Chosen in the menu of a camera window, or of a camera in the tray panel.
    ViewPick { view: u64, id: u32 },
    CamPick { camera: String, id: u32 },
    /// A menu closed, with or without a choice.
    MenuClosed,
    Hotkey(i32),
    Resumed,
    /// Monitors came, went or changed.
    DisplaysChanged,
    Client(ToUi),
    /// Snapshot saved for the history entry of this camera (path).
    Thumbnail { camera: String, when_ms: i64, path: String },
    /// Test hook: fills the alert history, with the pictures found in the data folder.
    FillHistory(usize),
    /// Test hook: scrolls, hovers, filters and refreshes the open history window for a while.
    /// A stream URL arrived for a view (or an error text).
    StreamUrl { view: u64, url: Result<crate::app::client::StreamPick, String> },
    /// A talkback session for a call view is ready (or failed).
    Talkback { view: u64, result: Result<porchlight::core::protect::TalkbackSession, String> },
    /// A recording can start playing.
    /// `small`: the small version, to play until the real one is here.
    ClipReady { view: u64, small: Option<std::sync::Arc<porchlight::core::clip::ClipData>> },
    /// It could not be had or played; with `part`, some of it is there and may play.
    ClipFailed { view: u64, error: String, part: bool },
    /// "Save clip" is done: the file, or why not. None: the user closed the dialog.
    ClipSaved { view: u64, result: Option<Result<String, String>> },
    /// The account for recordings was tried.
    RecordingsChecked(Result<(), String>),
    /// Past detections from the console.
    Past { run: u64, result: Result<crate::app::past::PastPage, String> },
    PastPicture { pic: crate::app::past::Pic, pixels: Option<crate::app::past::Pixels> },
    /// Test hook: opens this line of the alert history.
    Clip(usize),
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
    /// A picture for the tray panel; None when none could be had.
    FlyThumb { camera: String, thumb: Option<crate::app::flyout::Thumb> },
    Update(crate::app::updater::UpdateMsg),
    Ui(crate::app::ui::UiAct),
    Tick,
}

thread_local! {
    static QUEUE: RefCell<Vec<Cmd>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: RefCell<bool> = const { RefCell::new(false) };
    static HANDLER: RefCell<Option<Box<dyn FnMut(Cmd)>>> = const { RefCell::new(None) };
    /// Rects of the open camera windows, for snapping while one is dragged.
    pub static WIN_RECTS: RefCell<Vec<(isize, Rect)>> = const { RefCell::new(Vec::new()) };
    pub static WORK_AREAS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
    /// The stack as last laid out, for finding where a dragged window would join it.
    pub static STACK: RefCell<Option<StackInfo>> = const { RefCell::new(None) };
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

thread_local!(static STACK_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Queues a look at the shared stack, once however many windows were told (UI thread only).
pub fn stack_changed() {
    if !STACK_CHANGED.with(|s| s.replace(true)) {
        push(Cmd::StackChanged);
    }
}

/// The look at the stack begins: what comes from now on needs another one.
pub fn stack_seen() {
    STACK_CHANGED.with(|s| s.set(false));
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

/// "PastPicture": stops writing after the name, as a command can hold a whole picture.
fn name_of(c: &Cmd) -> String {
    struct Start(String);
    impl std::fmt::Write for Start {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let n = s.chars().take_while(|c| c.is_alphanumeric()).count();
            self.0.push_str(&s[..n]);
            if n == s.len() { Ok(()) } else { Err(std::fmt::Error) }
        }
    }
    let mut w = Start(String::new());
    let _ = std::fmt::write(&mut w, format_args!("{c:?}"));
    w.0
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
                let what = name_of(&c);
                let t = std::time::Instant::now();
                h(c);
                let ms = t.elapsed().as_millis();
                if ms > 30 {
                    log::debug!("slow: {what} took {ms} ms");
                }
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

pub fn snap_window(hwnd: HWND, r: Rect) -> Rect {
    let others: Vec<Rect> = WIN_RECTS.with(|w| w.borrow().iter().filter(|(h, _)| *h != hwnd.0 as isize).map(|(_, r)| *r).collect());
    let work = WORK_AREAS.with(|w| {
        let w = w.borrow();
        w.iter().copied().find(|a| a.intersects(&r)).or_else(|| w.first().copied())
    });
    match work {
        Some(work) => snap(r, &others, work, 12),
        None => r,
    }
}

/// The stack as last laid out: where it is, and the windows in it (handle, size), in order,
/// those of other apps included.
#[derive(Debug, Clone)]
pub struct StackInfo {
    pub work: Rect,
    pub corner: Corner,
    pub gap: i32,
    /// How close (px) a dragged window must come to a slot to join.
    pub reach: i32,
    pub members: Vec<(isize, (i32, i32))>,
    /// The size each open window takes in the stack (its own size when stacked and resized).
    pub sizes: Vec<(isize, (i32, i32))>,
}

/// While a camera window is dragged: the stack position it would join if dropped at `r`.
pub fn stack_slot(hwnd: HWND, r: Rect) -> Option<(usize, Rect)> {
    STACK.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        let me = hwnd.0 as isize;
        let size = s.sizes.iter().find(|(h, _)| *h == me).map(|(_, z)| *z)?;
        let others: Vec<(i32, i32)> = s.members.iter().filter(|(h, _)| *h != me).map(|(_, z)| *z).collect();
        drop_slot(s.work, s.corner, &others, s.gap, r, size, s.reach)
    })
}
