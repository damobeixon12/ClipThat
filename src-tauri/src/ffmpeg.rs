//! Localiza FFmpeg/FFprobe y comprueba qué puede hacer en este equipo.
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Clone, Debug)]
pub struct Ffmpeg {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub version: String,
    /// Desktop Duplication (ddagrab): captura de monitor por GPU, sirve para juegos a pantalla completa.
    pub has_ddagrab: bool,
    /// Codificador H.264 usado para el búfer en vivo (por GPU si funciona).
    pub live_encoder: String,
    pub has_x265: bool,
    pub has_vp9: bool,
}

/// Command sin ventana de consola.
pub fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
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

pub fn locate(custom: &str) -> Result<Ffmpeg, String> {
    let ffmpeg = candidates(custom)
        .into_iter()
        .find(|p| run_ok(p, &["-hide_banner", "-version"]).is_some())
        .ok_or_else(|| {
            "No se encontró FFmpeg. Instálalo (por ejemplo: winget install Gyan.FFmpeg) y reinicia ClipThat, \
             o indica la ruta de ffmpeg.exe en Ajustes › Sistema."
                .to_string()
        })?;
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    let ffprobe = if ffprobe.is_file() { ffprobe } else { PathBuf::from("ffprobe.exe") };
    if run_ok(&ffprobe, &["-version"]).is_none() {
        return Err(format!(
            "Se encontró FFmpeg en {} pero falta ffprobe.exe a su lado. Usa una compilación completa de FFmpeg.",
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
        return Err("Esta compilación de FFmpeg no incluye libx264. Instala una compilación completa (por ejemplo la de gyan.dev).".into());
    }

    // Un codificador por GPU puede aparecer en la lista y aun así fallar (sin GPU o driver): se prueba de verdad.
    let live_encoder = ["h264_nvenc", "h264_amf", "h264_qsv"]
        .into_iter()
        .find(|e| {
            has(e)
                && run_ok(
                    &ffmpeg,
                    &["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30",
                      "-frames:v", "5", "-pix_fmt", "nv12", "-c:v", e, "-f", "null", "-"],
                )
                .is_some()
        })
        .unwrap_or("libx264")
        .to_string();

    Ok(Ffmpeg {
        has_ddagrab: filters.split_whitespace().any(|w| w == "ddagrab"),
        has_x265: has("libx265"),
        has_vp9: has("libvpx-vp9"),
        ffmpeg,
        ffprobe,
        version,
        live_encoder,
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
            .map_err(|e| format!("No se pudo ejecutar ffprobe: {e}"))?;
        if !out.status.success() {
            return Err(format!("ffprobe no pudo leer {}: {}", file.display(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("Respuesta inesperada de ffprobe: {e}"))?;
        let streams = j["streams"].as_array().cloned().unwrap_or_default();
        let video = streams.iter().find(|s| s["codec_type"] == "video").ok_or_else(|| format!("{} no tiene vídeo.", file.display()))?;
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
            .map_err(|e| format!("No se pudo ejecutar FFmpeg: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("FFmpeg falló: {}", tail(&String::from_utf8_lossy(&out.stderr), 6)))
        }
    }
}

pub fn tail(text: &str, lines: usize) -> String {
    let v: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(lines)..].join("\n")
}
