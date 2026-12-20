//! Follows the Windows theme: light or dark, and the accent colour. Also lets native menus go
//! dark when Windows apps are set to dark.

use crate::app::sys::{reg_dword, wide};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::HKEY_CURRENT_USER;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: u32,
    #[allow(dead_code)]
    pub card: u32,
    pub hover: u32,
    pub pressed: u32,
    pub text: u32,
    pub text_dim: u32,
    pub text_faint: u32,
    pub line: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub ok: u32,
    pub warn: u32,
    pub err: u32,
}

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// True when Windows apps use the dark theme.
pub fn is_dark() -> bool {
    match std::env::var("PORCHLIGHT_THEME").as_deref() {
        Ok("dark") => return true,
        Ok("light") => return false,
        _ => {}
    }
    reg_dword(HKEY_CURRENT_USER, PERSONALIZE, "AppsUseLightTheme").map(|v| v == 0).unwrap_or(false)
}

/// The accent colour shade Windows 11 uses for controls in this theme (0xRRGGBB).
pub fn accent(dark: bool) -> u32 {
    // AccentPalette: 8 RGBA colours, light3..dark3; controls use light2 in dark mode, dark1 in light mode
    if let Some(p) = reg_binary(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent", "AccentPalette") {
        let i = if dark { 1 } else { 4 };
        if p.len() >= 32 {
            let c = &p[i * 4..i * 4 + 3];
            return ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;
        }
    }
    if dark {
        0x4cc2ff
    } else {
        0x005fb8
    }
}

pub fn palette() -> Palette {
    let dark = is_dark();
    let accent = accent(dark);
    if dark {
        Palette {
            dark,
            bg: 0x202020,
            card: 0x2b2b2b,
            hover: 0x383838,
            pressed: 0x323232,
            text: 0xffffff,
            text_dim: 0xd0d0d0,
            text_faint: 0x9a9a9a,
            line: 0x3a3a3a,
            accent,
            on_accent: 0x000000,
            ok: 0x6ccb5f,
            warn: 0xfce100,
            err: 0xff99a4,
        }
    } else {
        Palette {
            dark,
            bg: 0xf3f3f3,
            card: 0xfbfbfb,
            hover: 0xeaeaea,
            pressed: 0xe0e0e0,
            text: 0x1a1a1a,
            text_dim: 0x5c5c5c,
            text_faint: 0x8a8a8a,
            line: 0xe0e0e0,
            accent,
            on_accent: 0xffffff,
            ok: 0x0f7b0f,
            warn: 0x9d5d00,
            err: 0xc42b1c,
        }
    }
}

fn reg_binary(path: &str, name: &str) -> Option<Vec<u8>> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::*;
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), 0, KEY_READ, &mut key).ok().ok()?;
        let mut len = 0u32;
        let _ = RegQueryValueExW(key, &HSTRING::from(name), None, None, None, Some(&mut len));
        let mut buf = vec![0u8; len as usize];
        let r = RegQueryValueExW(key, &HSTRING::from(name), None, None, Some(buf.as_mut_ptr()), Some(&mut len));
        let _ = RegCloseKey(key);
        r.ok().ok().map(|_| buf)
    }
}

/// Lets this app's native menus follow the dark theme (uxtheme's unnamed
/// SetPreferredAppMode / FlushMenuThemes, Windows 10 1903 and later).
pub fn allow_dark_menus() {
    unsafe {
        let Ok(ux) = LoadLibraryW(PCWSTR(wide("uxtheme.dll").as_ptr())) else { return };
        if let Some(set_mode) = GetProcAddress(ux, PCSTR(135usize as *const u8)) {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            f(1); // AllowDark: follow the system setting
        }
        if let Some(flush) = GetProcAddress(ux, PCSTR(136usize as *const u8)) {
            let f: extern "system" fn() = std::mem::transmute(flush);
            f();
        }
    }
}
