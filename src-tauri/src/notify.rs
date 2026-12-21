//! Aviso dentro del juego: un sonido corto y una tarjeta sobre la pantalla que no roba el foco,
//! deja pasar los clics y no sale en las grabaciones.
use crate::capture::sources;
use serde_json::json;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE};

const W: f64 = 372.0;
const H: f64 = 92.0;
static SEQ: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
pub enum Sound {
    None,
    Ok,
    Off,
    Error,
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("ClipThat aviso")
        .inner_size(W, H)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .content_protected(true)
        .visible(false)
        .build()?
        .set_ignore_cursor_events(true)
}

fn hwnd(app: &AppHandle) -> Option<(tauri::WebviewWindow, HWND)> {
    let w = app.get_webview_window("overlay")?;
    let h = HWND(w.hwnd().ok()?.0);
    Some((w, h))
}

/// `kind`: "save" | "ok" | "rec" | "info" | "error" (icono y color). `monitor`: pantalla en la que se muestra.
pub fn show(app: &AppHandle, (sound_on, overlay_on): (bool, bool), monitor: u32, kind: &str, title: &str, text: &str, sound: Sound) {
    let wav: Option<&'static [u8]> = match sound {
        Sound::None => None,
        Sound::Ok => Some(include_bytes!("../sounds/ok.wav")),
        Sound::Off => Some(include_bytes!("../sounds/off.wav")),
        Sound::Error => Some(include_bytes!("../sounds/error.wav")),
    };
    if let (true, Some(w)) = (sound_on, wav) {
        let _ = unsafe { PlaySoundW(PCWSTR(w.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
    }
    if !overlay_on {
        return;
    }
    let Some((win, h)) = hwnd(app) else { return };
    let mons = sources::monitors();
    if let Some(m) = mons.get(monitor as usize).or(mons.first()) {
        let place = || win.set_position(PhysicalPosition::new(m.x + m.width - (W * win.scale_factor().unwrap_or(1.0)) as i32 - 16, m.y + 24));
        let _ = place();
        let _ = place(); // al cambiar de pantalla puede cambiar la escala: la segunda vez ya es la buena
    }
    let _ = app.emit_to("overlay", "overlay", json!({ "kind": kind, "title": title, "text": text }));
    unsafe {
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    }
    let mine = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(3600));
        // Si entretanto llegó otro aviso, lo esconderá el suyo.
        if SEQ.load(Ordering::Relaxed) == mine {
            if let Some((_, h)) = hwnd(&app) {
                let _ = unsafe { ShowWindow(h, SW_HIDE) };
            }
        }
    });
}
