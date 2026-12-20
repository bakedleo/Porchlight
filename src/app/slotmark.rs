//! The highlight of the stack slot a dragged camera window would join: a translucent accent
//! rectangle just below the dragged window, which ignores the mouse.

use porchlight::core::placement::Rect;
use std::cell::Cell;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    static HWND_: Cell<isize> = const { Cell::new(0) };
    static SHOWN: Cell<Option<Rect>> = const { Cell::new(None) };
}

fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff))
}

unsafe fn window() -> HWND {
    let h = HWND_.with(|h| h.get());
    if h != 0 {
        return HWND(h as _);
    }
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("PorchlightSlot");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
    RegisterClassW(&wc);
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let hwnd = CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 10, 10, None, None, inst, None).unwrap_or_default();
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 160, LWA_ALPHA);
    HWND_.with(|h| h.set(hwnd.0 as isize));
    hwnd
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let accent = crate::app::theme::accent(crate::app::theme::is_dark());
            let fill = CreateSolidBrush(colorref(accent));
            FillRect(dc, &rc, fill);
            let _ = DeleteObject(fill);
            // a lighter inside, so the edge reads as an outline
            let inner = RECT { left: rc.left + 4, top: rc.top + 4, right: rc.right - 4, bottom: rc.bottom - 4 };
            let light = CreateSolidBrush(colorref(blend(accent, 0xffffff, 0.55)));
            FillRect(dc, &inner, light);
            let _ = DeleteObject(light);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| -> u32 {
        let x = ((a >> s) & 0xff) as f32;
        let y = ((b >> s) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Shows the highlight at `r`, just below `dragged` (or hides it with None).
pub fn show(r: Option<Rect>, dragged: HWND) {
    if SHOWN.with(|s| s.get()) == r {
        return;
    }
    SHOWN.with(|s| s.set(r));
    unsafe {
        let h = window();
        match r {
            Some(r) => {
                let _ = SetWindowPos(h, dragged, r.x, r.y, r.w, r.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                let _ = InvalidateRect(h, None, true);
            }
            None => {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}
