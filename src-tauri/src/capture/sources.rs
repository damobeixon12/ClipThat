//! Orígenes de vídeo: monitores (DXGI), ventanas (Win32) y "juego" (monitor de la ventana del juego).
use crate::ffmpeg::Ffmpeg;
use crate::settings::Source;
use crate::t;
use serde::Serialize;
use std::path::Path;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClientRect, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

#[derive(Serialize, Clone, Debug)]
pub struct Monitor {
    pub index: u32,
    /// Índice para ddagrab: solo las salidas del adaptador 0 son accesibles desde FFmpeg.
    pub dda_index: Option<u32>,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    #[serde(skip)]
    hmonitor: isize,
}

#[derive(Serialize, Clone, Debug)]
pub struct Window {
    pub title: String,
    /// Ejecutable en minúsculas.
    pub exe: String,
}

pub fn monitors() -> Vec<Monitor> {
    let mut list = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return list };
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if let Ok(d) = output.GetDesc() {
                    if d.AttachedToDesktop.as_bool() {
                        let r = d.DesktopCoordinates;
                        let n = d.DeviceName.iter().position(|&c| c == 0).unwrap_or(d.DeviceName.len());
                        let dev = String::from_utf16_lossy(&d.DeviceName[..n]);
                        let index = list.len() as u32;
                        list.push(Monitor {
                            index,
                            dda_index: (a == 0).then_some(o),
                            name: t!("Pantalla {} ({})", "Display {} ({})", index + 1, dev.trim_start_matches("\\\\.\\")),
                            x: r.left,
                            y: r.top,
                            width: r.right - r.left,
                            height: r.bottom - r.top,
                            primary: r.left == 0 && r.top == 0,
                            hmonitor: d.Monitor.0 as isize,
                        });
                    }
                }
                o += 1;
            }
            a += 1;
        }
    }
    list
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<Window>);
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
    if IsWindowVisible(hwnd).as_bool() && ex & WS_EX_TOOLWINDOW.0 == 0 && cloaked == 0 {
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut buf);
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if !title.trim().is_empty() && title != "ClipThat" && title != "Program Manager" {
            let exe = crate::games::window_exe(hwnd).map(|(_, p)| crate::games::file_name(&p)).unwrap_or_default();
            out.push(Window { title, exe });
        }
    }
    true.into()
}

pub fn windows() -> Vec<Window> {
    let mut list: Vec<Window> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut list as *mut _ as isize));
    }
    list.dedup_by(|a, b| a.title == b.title);
    list
}

/// Índice de la pantalla en la que está una ventana.
pub fn monitor_of(hwnd: HWND) -> Option<u32> {
    let hm = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    monitors().iter().find(|m| m.hmonitor == hm).map(|m| m.index)
}

fn find_window(title: &str) -> Option<HWND> {
    let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())).ok() }
}

/// La ventana de un origen: la que detectó ClipThat o la que tiene el título elegido.
fn window_for(src: &Source) -> Option<HWND> {
    let known = HWND(src.hwnd as *mut _);
    if src.hwnd != 0 && window_exists(src.hwnd) { Some(known) } else { find_window(&src.window_title) }
}

pub fn window_exists(hwnd: isize) -> bool {
    unsafe { IsWindow(Some(HWND(hwnd as *mut _))) }.as_bool()
}

/// Tamaño de la imagen de una ventana. `None` si está minimizada o ya no existe.
pub fn window_size(hwnd: isize) -> Option<(i32, i32)> {
    let h = HWND(hwnd as *mut _);
    let mut r = RECT::default();
    unsafe {
        if IsIconic(h).as_bool() || GetClientRect(h, &mut r).is_err() {
            return None;
        }
    }
    (r.right > 0 && r.bottom > 0).then_some((r.right, r.bottom))
}

/// La ventana visible más grande de un proceso (la del juego, no la de carga).
pub fn main_window(pid: u32) -> Option<isize> {
    struct Best {
        pid: u32,
        hwnd: isize,
        area: i64,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let b = &mut *(lparam.0 as *mut Best);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == b.pid && IsWindowVisible(hwnd).as_bool() {
            if let Some((w, h)) = window_size(hwnd.0 as isize) {
                let area = w as i64 * h as i64;
                if area > b.area {
                    (b.hwnd, b.area) = (hwnd.0 as isize, area);
                }
            }
        }
        true.into()
    }
    let mut b = Best { pid, hwnd: 0, area: 0 };
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut b as *mut _ as isize)) };
    (b.hwnd != 0).then_some(b.hwnd)
}

/// Otra ventana del mismo proceso que deba grabarse en lugar de `current`: porque esta se cerró (era la de carga)
/// o porque ha aparecido una claramente mayor.
pub fn better_window(pid: u32, current: isize) -> Option<isize> {
    let best = main_window(pid).filter(|h| *h != current)?;
    if !window_exists(current) {
        return Some(best);
    }
    let area = |h: isize| window_size(h).map(|(w, h)| w as i64 * h as i64);
    // Sin tamaño = minimizada: sigue siendo la suya.
    (area(best)? > area(current)? * 3 / 2).then_some(best)
}

/// Pantalla en la que está (o estará) lo que se graba.
pub fn monitor_for(src: &Source) -> u32 {
    if src.kind == "monitor" { src.monitor } else { window_for(src).and_then(monitor_of).unwrap_or(0) }
}

/// Entrada de vídeo resuelta para FFmpeg.
#[derive(Debug, Clone)]
pub enum VideoInput {
    Dda(u32),
    Gdi { x: i32, y: i32, w: i32, h: i32 },
    Window(String),
    /// Windows Graphics Capture: solo esa ventana, por GPU, aunque haya otras encima.
    Wgc(isize),
}

/// Traduce el origen elegido a una entrada concreta, con un error legible si no es posible.
pub fn resolve(src: &Source, ff: &Ffmpeg) -> Result<(VideoInput, String), String> {
    let mons = monitors();
    let monitor_input = |m: &Monitor| match (ff.has_ddagrab, m.dda_index) {
        (true, Some(i)) => VideoInput::Dda(i),
        _ => VideoInput::Gdi { x: m.x, y: m.y, w: m.width, h: m.height },
    };
    match src.kind.as_str() {
        "window" => {
            if src.window_title.is_empty() {
                return Err(t!("Elige una ventana en Inicio › Origen.", "Choose a window in Home › Source."));
            }
            let hwnd = window_for(src).ok_or_else(|| t!("La ventana «{}» ya no está abierta.", "The \"{}\" window is no longer open.", src.window_title))?;
            if unsafe { IsIconic(hwnd) }.as_bool() {
                return Err(t!("La ventana está minimizada; restáurala para poder capturarla.", "The window is minimized; restore it so it can be captured."));
            }
            let input = if ff.has_gfxcapture { VideoInput::Wgc(hwnd.0 as isize) } else { VideoInput::Window(src.window_title.clone()) };
            Ok((input, src.window_title.clone()))
        }
        "game" => {
            if src.window_title.is_empty() && src.hwnd == 0 {
                return Err(t!("Elige la ventana del juego en Inicio › Origen.", "Choose the game window in Home › Source."));
            }
            let hwnd = window_for(src)
                .ok_or_else(|| t!("El juego «{}» no está abierto. Se grabará en cuanto lo abras.", "\"{}\" isn't open. It will be recorded as soon as you open it.", src.window_title))?;
            if ff.has_gfxcapture && !src.whole_screen {
                if unsafe { IsIconic(hwnd) }.as_bool() {
                    return Err(t!("El juego está minimizado. Se grabará en cuanto vuelvas a él.", "The game is minimized. It will be recorded as soon as you go back to it."));
                }
                return Ok((VideoInput::Wgc(hwnd.0 as isize), src.window_title.clone()));
            }
            let hm = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
            let m = mons
                .iter()
                .find(|m| m.hmonitor == hm)
                .ok_or_else(|| t!("No se pudo averiguar en qué pantalla está el juego.", "Couldn't tell which display the game is on."))?;
            Ok((monitor_input(m), format!("{} en {}", src.window_title, m.name)))
        }
        _ => {
            let m = mons
                .get(src.monitor as usize)
                .or(mons.first())
                .ok_or_else(|| t!("Windows no informa de ninguna pantalla conectada.", "Windows doesn't report any connected display."))?;
            Ok((monitor_input(m), m.name.clone()))
        }
    }
}

pub fn input_args(input: &VideoInput, fps: u32) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match input {
        VideoInput::Dda(i) => s(&[
            "-f", "lavfi", "-i",
            &format!("ddagrab=output_idx={i}:framerate={fps}:draw_mouse=1,hwdownload,format=bgra"),
        ]),
        VideoInput::Gdi { x, y, w, h } => s(&[
            "-f", "gdigrab", "-framerate", &fps.to_string(), "-draw_mouse", "1",
            "-offset_x", &x.to_string(), "-offset_y", &y.to_string(), "-video_size", &format!("{w}x{h}"), "-i", "desktop",
        ]),
        VideoInput::Window(t) => s(&[
            "-f", "gdigrab", "-framerate", &fps.to_string(), "-draw_mouse", "1",
            "-i", &format!("title={t}"),
        ]),
        // Si la ventana cambia de tamaño se encaja en el inicial, sin cortar nada.
        VideoInput::Wgc(h) => s(&[
            "-f", "lavfi", "-i",
            &format!("gfxcapture=hwnd={h}:max_framerate={fps}:resize_mode=scale_aspect,hwdownload,format=bgra"),
        ]),
    }
}

/// Captura un fotograma del origen como JPEG. Las pantallas, con GDI: es instantáneo y no exige cambios.
pub fn preview(src: &Source, ff: &Ffmpeg, out: &Path) -> Result<(), String> {
    let (input, _) = resolve(src, ff)?;
    let input = match input {
        VideoInput::Dda(_) => {
            let m = monitors();
            let m = match src.kind.as_str() {
                "game" => return preview(&Source { kind: "window".into(), ..src.clone() }, ff, out),
                _ => m.get(src.monitor as usize).or(m.first()).cloned().ok_or_else(|| t!("Sin pantallas", "No displays"))?,
            };
            VideoInput::Gdi { x: m.x, y: m.y, w: m.width, h: m.height }
        }
        other => other,
    };
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
    args.extend(input_args(&input, 5));
    args.extend(["-frames:v", "1", "-vf", "scale=960:-2", "-q:v", "4"].map(String::from));
    args.push(out.to_string_lossy().into_owned());
    ff.run(&args).map_err(|e| t!("No se pudo obtener la vista previa. {e}", "Couldn't get the preview. {e}"))
}

/// Captura de pantalla a resolución nativa en PNG. Prueba primero la GPU (ve los juegos a pantalla completa) y luego GDI.
pub fn screenshot(src: &Source, ff: &Ffmpeg, out: &Path) -> Result<(), String> {
    let (input, _) = resolve(src, ff)?;
    let shot = |input: &VideoInput| {
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        args.extend(input_args(input, 30));
        args.extend(["-frames:v", "1", "-update", "1"].map(String::from));
        args.push(out.to_string_lossy().into_owned());
        ff.run(&args)
    };
    let first = shot(&input);
    match (first, input) {
        (Err(_), VideoInput::Dda(i)) => {
            let m = monitors().into_iter().find(|m| m.dda_index == Some(i)).ok_or_else(|| t!("Sin pantallas", "No displays"))?;
            shot(&VideoInput::Gdi { x: m.x, y: m.y, w: m.width, h: m.height })
        }
        (r, _) => r,
    }
    .map_err(|e| t!("No se pudo hacer la captura. {e}", "Couldn't take the screenshot. {e}"))
}
