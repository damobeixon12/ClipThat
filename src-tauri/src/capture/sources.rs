//! Orígenes de vídeo: monitores (DXGI), ventanas (Win32) y "juego" (monitor de la ventana del juego).
use crate::ffmpeg::Ffmpeg;
use crate::settings::Source;
use serde::Serialize;
use std::path::Path;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowLongW, GetWindowTextW, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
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
                            name: format!("Pantalla {} ({})", index + 1, dev.trim_start_matches("\\\\.\\")),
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

/// Pantalla en la que está (o estará) lo que se graba.
pub fn monitor_for(src: &Source) -> u32 {
    if src.kind == "monitor" { src.monitor } else { find_window(&src.window_title).and_then(monitor_of).unwrap_or(0) }
}

/// Entrada de vídeo resuelta para FFmpeg.
#[derive(Debug, Clone)]
pub enum VideoInput {
    Dda(u32),
    Gdi { x: i32, y: i32, w: i32, h: i32 },
    Window(String),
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
                return Err("Elige una ventana en Inicio › Origen.".into());
            }
            let hwnd = find_window(&src.window_title)
                .ok_or_else(|| format!("La ventana «{}» ya no está abierta.", src.window_title))?;
            if unsafe { IsIconic(hwnd) }.as_bool() {
                return Err("La ventana está minimizada; restáurala para poder capturarla.".into());
            }
            Ok((VideoInput::Window(src.window_title.clone()), src.window_title.clone()))
        }
        "game" => {
            if src.window_title.is_empty() {
                return Err("Elige la ventana del juego en Inicio › Origen.".into());
            }
            let hwnd = find_window(&src.window_title)
                .ok_or_else(|| format!("El juego «{}» no está abierto. Ábrelo y vuelve a activar la grabación.", src.window_title))?;
            let hm = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
            let m = mons
                .iter()
                .find(|m| m.hmonitor == hm)
                .ok_or("No se pudo averiguar en qué pantalla está el juego.")?;
            Ok((monitor_input(m), format!("{} en {}", src.window_title, m.name)))
        }
        _ => {
            let m = mons
                .get(src.monitor as usize)
                .or(mons.first())
                .ok_or("Windows no informa de ninguna pantalla conectada.")?;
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
    }
}

/// Captura un fotograma del origen como JPEG. Usa GDI siempre: es instantáneo y no exige cambios en pantalla.
pub fn preview(src: &Source, ff: &Ffmpeg, out: &Path) -> Result<(), String> {
    let (input, _) = resolve(src, ff)?;
    let input = match input {
        VideoInput::Dda(_) => {
            let m = monitors();
            let m = match src.kind.as_str() {
                "game" => return preview(&Source { kind: "window".into(), ..src.clone() }, ff, out),
                _ => m.get(src.monitor as usize).or(m.first()).cloned().ok_or("Sin pantallas")?,
            };
            VideoInput::Gdi { x: m.x, y: m.y, w: m.width, h: m.height }
        }
        other => other,
    };
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
    args.extend(input_args(&input, 5));
    args.extend(["-frames:v", "1", "-vf", "scale=960:-2", "-q:v", "4"].map(String::from));
    args.push(out.to_string_lossy().into_owned());
    ff.run(&args).map_err(|e| format!("No se pudo obtener la vista previa. {e}"))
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
            let m = monitors().into_iter().find(|m| m.dda_index == Some(i)).ok_or("Sin pantallas")?;
            shot(&VideoInput::Gdi { x: m.x, y: m.y, w: m.width, h: m.height })
        }
        (r, _) => r,
    }
    .map_err(|e| format!("No se pudo hacer la captura. {e}"))
}
