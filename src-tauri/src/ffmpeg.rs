//! Localiza FFmpeg/FFprobe y comprueba qué puede hacer en este equipo.
use crate::t;
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Guardar o comprimir no debe quitarle CPU al juego.
const BELOW_NORMAL_PRIORITY: u32 = 0x4000;

#[derive(Serialize, Clone, Debug)]
pub struct Ffmpeg {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub version: String,
    /// Desktop Duplication (ddagrab): captura de monitor por GPU, sirve para juegos a pantalla completa.
    pub has_ddagrab: bool,
    /// Captura de una sola ventana por GPU (FFmpeg 8.1 o posterior).
    pub has_gfxcapture: bool,
    /// Codificador H.264 usado para el búfer en vivo (por GPU si funciona).
    pub live_encoder: String,
    /// Codificador H.265 por GPU, si funciona.
    pub hevc_encoder: Option<String>,
    pub has_x265: bool,
    pub has_vp9: bool,
}

/// Command sin ventana de consola y a prioridad baja.
pub fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY).stdin(Stdio::null());
    c
}

fn run_ok(exe: &Path, args: &[&str]) -> Option<String> {
    let out = command(exe).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn candidates(custom: &str) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let custom = custom.trim();
    if !custom.is_empty() {
        let p = PathBuf::from(custom);
        v.push(if p.is_dir() { p.join("ffmpeg.exe") } else { p });
    }
    // Junto al ejecutable (para distribuirlo empaquetado).
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push(dir.join("ffmpeg.exe"));
    }
    // winget crea enlaces aquí; el PATH de un proceso ya abierto no se actualiza tras instalar.
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let winget = PathBuf::from(local).join("Microsoft\\WinGet");
        v.push(winget.join("Links\\ffmpeg.exe"));
        // winget install Gyan.FFmpeg → Packages\Gyan.FFmpeg_*\ffmpeg-*\bin\ffmpeg.exe
        for pkg in std::fs::read_dir(winget.join("Packages")).into_iter().flatten().flatten() {
            if pkg.file_name().to_string_lossy().starts_with("Gyan.FFmpeg") {
                for build in std::fs::read_dir(pkg.path()).into_iter().flatten().flatten() {
                    v.push(build.path().join("bin\\ffmpeg.exe"));
                }
            }
        }
    }
    v.push(PathBuf::from("ffmpeg.exe")); // PATH
    v
}

/// Ata un proceso a la vida de ClipThat: si la app se cierra a la fuerza, Windows lo termina también.
/// Sin esto, la captura seguiría grabando la pantalla sin fin.
pub fn die_with_app(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::*;
    static JOB: std::sync::OnceLock<Option<isize>> = std::sync::OnceLock::new();
    unsafe {
        let job = JOB.get_or_init(|| {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size_of_val(&info) as u32).ok()?;
            Some(job.0 as isize)
        });
        if let Some(job) = job {
            let _ = AssignProcessToJobObject(HANDLE(*job as *mut _), HANDLE(child.as_raw_handle()));
        }
    }
}

pub fn install() -> Result<(), String> {
    let out = command(Path::new("winget"))
        .args(["install", "--id", "Gyan.FFmpeg", "--exact", "--source", "winget", "--accept-source-agreements", "--accept-package-agreements", "--disable-interactivity"])
        .output()
        .map_err(|_| t!("Este Windows no tiene winget. Descarga FFmpeg de gyan.dev y elige ffmpeg.exe en Ajustes.", "This Windows doesn't have winget. Download FFmpeg from gyan.dev and choose ffmpeg.exe in Settings."))?;
    // winget también da error si ya estaba instalado: lo que cuenta es encontrarlo.
    if out.status.success() || candidates("").iter().any(|p| p.is_absolute() && p.is_file()) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Err(t!("No se pudo instalar FFmpeg: {}", "Couldn't install FFmpeg: {}", tail(&text, 2)))
}

pub fn locate(custom: &str) -> Result<Ffmpeg, String> {
    let ffmpeg = candidates(custom)
        .into_iter()
        .find(|p| run_ok(p, &["-hide_banner", "-version"]).is_some())
        .ok_or_else(|| {
            t!("No se encontró FFmpeg, el programa que ClipThat usa para grabar. Instálalo con el botón, o indica dónde está ffmpeg.exe en Ajustes › Sistema.",
               "FFmpeg, the program ClipThat uses to record, wasn't found. Install it with the button, or say where ffmpeg.exe is in Settings › System.")
        })?;
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    let ffprobe = if ffprobe.is_file() { ffprobe } else { PathBuf::from("ffprobe.exe") };
    if run_ok(&ffprobe, &["-version"]).is_none() {
        return Err(t!(
            "Se encontró FFmpeg en {} pero falta ffprobe.exe a su lado. Usa una compilación completa de FFmpeg.",
            "FFmpeg was found in {} but ffprobe.exe isn't next to it. Use a full FFmpeg build.",
            ffmpeg.display()
        ));
    }

    let version = run_ok(&ffmpeg, &["-hide_banner", "-version"])
        .and_then(|t| t.lines().next().map(str::to_string))
        .unwrap_or_default();
    let filters = run_ok(&ffmpeg, &["-hide_banner", "-filters"]).unwrap_or_default();
    let encoders = run_ok(&ffmpeg, &["-hide_banner", "-encoders"]).unwrap_or_default();
    let has = |name: &str| encoders.split_whitespace().any(|w| w == name);
    if !has("libx264") {
        return Err(t!("Esta compilación de FFmpeg no incluye libx264. Instala una compilación completa (por ejemplo la de gyan.dev).", "This FFmpeg build doesn't include libx264. Install a full build (for example the one from gyan.dev)."));
    }

    // Un codificador por GPU puede aparecer en la lista y aun así fallar (sin GPU o driver): se prueba de verdad.
    let works = |names: [&str; 3]| {
        names.into_iter().map(String::from).find(|e| {
            has(e)
                && run_ok(
                    &ffmpeg,
                    &["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30",
                      "-frames:v", "5", "-pix_fmt", "nv12", "-c:v", e, "-f", "null", "-"],
                )
                .is_some()
        })
    };
    let live_encoder = works(["h264_nvenc", "h264_amf", "h264_qsv"]).unwrap_or_else(|| "libx264".into());
    let hevc_encoder = works(["hevc_nvenc", "hevc_amf", "hevc_qsv"]);

    Ok(Ffmpeg {
        has_ddagrab: filters.split_whitespace().any(|w| w == "ddagrab"),
        has_gfxcapture: filters.split_whitespace().any(|w| w == "gfxcapture"),
        has_x265: has("libx265"),
        has_vp9: has("libvpx-vp9"),
        ffmpeg,
        ffprobe,
        version,
        live_encoder,
        hevc_encoder,
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Probe {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Número de pistas de audio.
    pub audio: u32,
}

impl Ffmpeg {
    pub fn probe(&self, file: &Path) -> Result<Probe, String> {
        let out = command(&self.ffprobe)
            .args(["-v", "error", "-show_entries", "format=duration:stream=codec_type,width,height,avg_frame_rate", "-of", "json"])
            .arg(file)
            .output()
            .map_err(|e| t!("No se pudo ejecutar ffprobe: {e}", "Couldn't run ffprobe: {e}"))?;
        if !out.status.success() {
            return Err(t!("ffprobe no pudo leer {}: {}", "ffprobe couldn't read {}: {}", file.display(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| t!("Respuesta inesperada de ffprobe: {e}", "Unexpected answer from ffprobe: {e}"))?;
        let streams = j["streams"].as_array().cloned().unwrap_or_default();
        let video = streams.iter().find(|s| s["codec_type"] == "video").ok_or_else(|| t!("{} no tiene vídeo.", "{} has no video.", file.display()))?;
        let fps = match video["avg_frame_rate"].as_str().unwrap_or("").split_once('/') {
            Some((n, d)) => n.parse::<f64>().unwrap_or(0.0) / d.parse::<f64>().unwrap_or(1.0).max(1.0),
            None => 0.0,
        };
        Ok(Probe {
            duration: j["format"]["duration"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0.0),
            width: video["width"].as_u64().unwrap_or(0) as u32,
            height: video["height"].as_u64().unwrap_or(0) as u32,
            fps,
            audio: streams.iter().filter(|s| s["codec_type"] == "audio").count() as u32,
        })
    }

    /// Ejecuta FFmpeg y devuelve un error legible con la cola de stderr si falla.
    pub fn run(&self, args: &[String]) -> Result<(), String> {
        let out = command(&self.ffmpeg)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| t!("No se pudo ejecutar FFmpeg: {e}", "Couldn't run FFmpeg: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(t!("FFmpeg falló: {}", "FFmpeg failed: {}", tail(&String::from_utf8_lossy(&out.stderr), 6)))
        }
    }
}

pub fn tail(text: &str, lines: usize) -> String {
    let v: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(lines)..].join("\n")
}
