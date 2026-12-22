//! Codificación final: une segmentos, recorta, comprime y respeta (si se pide) un tamaño máximo.
use crate::edit;
use crate::ffmpeg::{self, Ffmpeg, Probe};
use crate::settings::Settings;
use crate::t;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const MIB: f64 = 1024.0 * 1024.0;
/// Margen para contenedor y desviaciones del control de bitrate.
const SAFETY: f64 = 0.92;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct OutputSpec {
    pub height: u32,
    pub fps: u32,
    pub format: String,
    pub quality: String,
    pub target_mb: f64,
}

impl From<&Settings> for OutputSpec {
    fn from(s: &Settings) -> Self {
        Self { height: s.resolution, fps: s.fps, format: s.format.clone(), quality: s.quality.clone(), target_mb: s.target_mb }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Plan {
    pub height: u32,
    pub fps: u32,
    /// Bitrate de vídeo fijo (modo tamaño objetivo); si es None se usa calidad constante.
    pub video_kbps: Option<u32>,
    pub audio_kbps: u32,
    pub estimate_mb: f64,
    /// Explicación de lo que hubo que bajar para cumplir el límite.
    pub notes: Vec<String>,
}

fn quality_bpp(format: &str, quality: &str) -> f64 {
    let base = match quality { "high" => 0.10, "low" => 0.035, _ => 0.06 };
    base * if format == "mp4_h264" { 1.0 } else { 0.65 }
}

fn min_bpp(format: &str) -> f64 {
    if format == "mp4_h264" { 0.045 } else { 0.03 }
}

fn pixels(h: u32) -> f64 {
    (h as f64 * 16.0 / 9.0) * h as f64
}

/// Decide resolución, FPS y bitrate. `src_h`/`src_fps`: lo que tiene el vídeo de origen. `tracks`: pistas de audio.
pub fn plan(spec: &OutputSpec, src_h: u32, src_fps: f64, duration: f64, tracks: u32) -> Result<Plan, String> {
    let h = if spec.height == 0 || src_h == 0 { src_h } else { spec.height.min(src_h) };
    let fps = if src_fps > 1.0 { (spec.fps as f64).min(src_fps.round()) as u32 } else { spec.fps };
    let duration = duration.max(0.5);
    if spec.target_mb <= 0.0 {
        let audio = 128;
        let kbps = quality_bpp(&spec.format, &spec.quality) * pixels(h) * fps as f64 / 1000.0 + (audio * tracks) as f64;
        return Ok(Plan { height: h, fps, video_kbps: None, audio_kbps: audio, estimate_mb: kbps * 1000.0 / 8.0 * duration / MIB, notes: vec![] });
    }

    let audio = 96;
    let total = spec.target_mb * MIB * 8.0 / 1000.0 * SAFETY / duration;
    let video = total - (audio * tracks) as f64;
    if video < 150.0 {
        return Err(t!(
            "Un clip de {duration:.0} s no cabe en {:.0} MB con una calidad mínima (quedarían {:.0} kbps de vídeo). Guarda menos segundos o sube el límite.",
            "A {duration:.0} s clip doesn't fit in {:.0} MB at a minimum quality (only {:.0} kbps would be left for video). Save fewer seconds or raise the limit.",
            spec.target_mb, video.max(0.0)
        ));
    }
    let need = min_bpp(&spec.format);
    let ladder = [(h, fps), (h.min(1080), fps), (h.min(720), fps), (h.min(720), fps.min(30)), (h.min(480), fps.min(30)), (h.min(360), fps.min(30))];
    let fits = |&(lh, lf): &(u32, u32)| video * 1000.0 / (pixels(lh) * lf as f64) >= need;
    let chosen = ladder.iter().copied().find(fits);
    let (nh, nf) = chosen.unwrap_or(ladder[ladder.len() - 1]);

    let mut changes = Vec::new();
    if nh < h {
        changes.push(t!("la resolución de {h}p a {nh}p", "the resolution goes from {h}p to {nh}p"));
    }
    if nf < fps {
        changes.push(t!("los FPS de {fps} a {nf}", "the FPS go from {fps} to {nf}"));
    }
    let mut notes = Vec::new();
    if !changes.is_empty() {
        notes.push(t!("Para que quepa en {:.0} MB se baja {}.", "To fit in {:.0} MB, {}.", spec.target_mb, changes.join(&t!(" y ", " and "))));
    }
    if chosen.is_none() {
        notes.push(t!("Aun así la calidad será baja: guarda menos segundos o sube el límite.", "Even so, quality will be low: save fewer seconds or raise the limit."));
    }
    let natural = quality_bpp(&spec.format, &spec.quality) * pixels(nh) * nf as f64 / 1000.0;
    let video_kbps = video.min(natural.max(150.0)) as u32;
    let estimate_mb = (video_kbps + audio * tracks) as f64 * 1000.0 / 8.0 * duration / MIB;
    Ok(Plan { height: nh, fps: nf, video_kbps: Some(video_kbps), audio_kbps: audio, estimate_mb, notes })
}

pub fn extension(format: &str) -> &'static str {
    if format == "webm_vp9" { "webm" } else { "mp4" }
}

/// Codificador por GPU para ese formato, si este equipo tiene uno que funcione.
fn gpu_encoder<'a>(ff: &'a Ffmpeg, format: &str) -> Option<&'a str> {
    match format {
        "mp4_h264" => Some(ff.live_encoder.as_str()).filter(|e| *e != "libx264"),
        "mp4_hevc" => ff.hevc_encoder.as_deref(),
        _ => None,
    }
}

fn gpu_args(enc: &str, quality: &str) -> Vec<String> {
    // La misma cifra pesa más por GPU que con x264/x265, y en H.265 todavía más. Medido con AMF a 1080p60.
    let extra = if enc.starts_with("hevc") { 6 } else if enc.ends_with("amf") { 3 } else { 0 };
    let q = &(extra + match quality { "high" => 19, "low" => 29, _ => 24 }).to_string();
    let mut a = vec!["-c:v", enc];
    a.extend(match enc.rsplit('_').next() {
        Some("nvenc") => vec!["-preset", "p5", "-rc", "vbr", "-cq", q, "-b:v", "0"],
        Some("amf") => vec!["-quality", "quality", "-rc", "cqp", "-qp_i", q, "-qp_p", q],
        _ => vec!["-preset", "medium", "-global_quality", q],
    });
    a.extend(["-pix_fmt", "nv12"]);
    if enc.starts_with("hevc") {
        a.extend(["-tag:v", "hvc1"]);
    }
    a.into_iter().map(String::from).collect()
}

fn cpu_args(ff: &Ffmpeg, spec: &OutputSpec, p: &Plan) -> Result<Vec<String>, String> {
    let q = spec.quality.as_str();
    let mut a: Vec<String> = Vec::new();
    let mut push = |v: &[&str]| a.extend(v.iter().map(|s| s.to_string()));
    match spec.format.as_str() {
        "mp4_hevc" => {
            if !ff.has_x265 {
                return Err(t!("Tu FFmpeg no incluye libx265. Elige MP4 (H.264) o instala una compilación completa.", "Your FFmpeg doesn't include libx265. Choose MP4 (H.264) or install a full build."));
            }
            push(&["-c:v", "libx265", "-preset", "fast", "-tag:v", "hvc1", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p"]);
            if p.video_kbps.is_none() {
                push(&["-crf", match q { "high" => "20", "low" => "31", _ => "26" }]);
            }
        }
        "webm_vp9" => {
            if !ff.has_vp9 {
                return Err(t!("Tu FFmpeg no incluye libvpx-vp9. Elige MP4 (H.264) o instala una compilación completa.", "Your FFmpeg doesn't include libvpx-vp9. Choose MP4 (H.264) or install a full build."));
            }
            push(&["-c:v", "libvpx-vp9", "-deadline", "good", "-cpu-used", "4", "-row-mt", "1", "-pix_fmt", "yuv420p"]);
            if p.video_kbps.is_none() {
                push(&["-crf", match q { "high" => "28", "low" => "40", _ => "34" }, "-b:v", "0"]);
            }
        }
        _ => {
            push(&["-c:v", "libx264", "-preset", if q == "high" { "medium" } else { "faster" }, "-pix_fmt", "yuv420p"]);
            if p.video_kbps.is_none() {
                push(&["-crf", match q { "high" => "18", "low" => "28", _ => "23" }]);
            }
        }
    }
    Ok(a)
}

/// `gpu`: codificador por GPU. Con un tamaño máximo se usa siempre la CPU: a poco bitrate se ve bastante mejor.
fn codec_args(ff: &Ffmpeg, spec: &OutputSpec, p: &Plan, gpu: Option<&str>) -> Result<Vec<String>, String> {
    let mut a = match gpu {
        Some(enc) => gpu_args(enc, &spec.quality),
        None => cpu_args(ff, spec, p)?,
    };
    let mut push = |v: &[&str]| a.extend(v.iter().map(|s| s.to_string()));
    if let Some(v) = p.video_kbps {
        push(&["-b:v", &format!("{v}k"), "-maxrate", &format!("{v}k"), "-bufsize", &format!("{}k", v * 2)]);
    }
    if spec.format == "webm_vp9" {
        push(&["-c:a", "libopus", "-b:a", &format!("{}k", p.audio_kbps)]);
    } else {
        push(&["-c:a", "aac", "-b:a", &format!("{}k", p.audio_kbps), "-movflags", "+faststart"]);
    }
    Ok(a)
}

/// Escribe la lista de archivos que FFmpeg leerá seguidos. `prefix`: lo que lleva cada línea delante.
fn write_list(list: &Path, prefix: &str, files: &[PathBuf]) -> Result<(), String> {
    let body: String = files.iter().map(|p| format!("{prefix}'{}'\n", p.to_string_lossy().replace('\\', "/").replace('\'', "'\\''"))).collect();
    std::fs::write(list, body).map_err(|e| e.to_string())
}

/// Deja los segmentos listos como una sola entrada de FFmpeg. Los de un mismo arranque son un flujo TS continuo y se
/// leen seguidos, sin copiar nada. Si la captura se reinició por medio, se juntan antes en un archivo.
pub fn join(ff: &Ffmpeg, groups: &[Vec<PathBuf>], tmp: &Path) -> Result<PathBuf, String> {
    let mut inputs = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let list = tmp.join(format!("list{i}.txt"));
        write_list(&list, "", g)?;
        inputs.push(PathBuf::from(format!("concatf:{}", list.to_string_lossy().replace('\\', "/"))));
    }
    if let [one] = inputs.as_slice() {
        return Ok(one.clone());
    }
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let copy = |input: &[&str], out: &Path| {
        let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        a.extend(input.iter().map(|x| x.to_string()));
        a.extend(["-map", "0", "-c", "copy", &s(out)].map(String::from));
        ff.run(&a)
    };
    let (mut parts, mut sizes) = (Vec::new(), Vec::new());
    for (i, input) in inputs.iter().enumerate() {
        let part = tmp.join(format!("part{i}.mkv"));
        // Un arranque que murió enseguida puede no tener ni un fotograma: se salta.
        if copy(&["-i", &s(input)], &part).is_ok() {
            if let Ok(p) = ff.probe(&part) {
                sizes.push((p.width, p.height));
                parts.push(part);
            }
        }
    }
    let first = parts.first().ok_or_else(|| t!("Lo grabado no se puede leer.", "The recording can't be read."))?;
    if parts.len() == 1 {
        return Ok(first.clone());
    }
    if sizes.iter().all(|x| *x == sizes[0]) {
        let (list, raw) = (tmp.join("parts.txt"), tmp.join("raw.mkv"));
        write_list(&list, "file ", &parts)?;
        copy(&["-f", "concat", "-safe", "0", "-i", &s(&list)], &raw)?;
        return Ok(raw);
    }
    // La imagen cambió de tamaño: hay que rehacerla para que quepa en un solo vídeo.
    let spec = OutputSpec { height: 0, fps: 144, format: "mp4_h264".into(), quality: "high".into(), target_mb: 0.0 };
    Ok(edit::merge(ff, &parts, "none", &spec, &tmp.join("raw"), &mut |_| {})?.path)
}

/// Guarda la captura tal cual, sin recomprimir: tarda lo que tarda en copiarse.
pub fn remux(ff: &Ffmpeg, input: &Path, all_tracks: bool, out_stem: &Path, progress: &mut dyn FnMut(f64)) -> Result<Saved, String> {
    let src = ff.probe(input)?;
    let tracks = if all_tracks { src.audio } else { src.audio.min(1) };
    let path = PathBuf::from(format!("{}.mp4", out_stem.to_string_lossy()));
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1", "-i", &input.to_string_lossy()].map(String::from).to_vec();
    a.extend(track_args(tracks));
    // El último fotograma puede estar a medio escribir.
    a.extend(["-c", "copy", "-t", &format!("{:.3}", (src.duration - 0.1).max(0.1)), "-movflags", "+faststart", &path.to_string_lossy()].map(String::from));
    let saved = run_with_progress(ff, &a, src.duration, progress).and_then(|_| {
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        Ok(Saved { size, duration: ff.probe(&path)?.duration, path: path.clone(), notes: vec![] })
    });
    if saved.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    saved
}

/// Elige el vídeo y las pistas de audio, y les pone nombre si van separadas.
fn track_args(tracks: u32) -> Vec<String> {
    let mut a = ["-map", "0:v:0"].map(String::from).to_vec();
    for t in 0..tracks {
        a.extend(["-map".into(), format!("0:a:{t}")]);
    }
    if tracks == 3 {
        for (i, name) in [t!("Mezcla", "Mix"), t!("Juego", "Game"), t!("Micro", "Mic")].iter().enumerate() {
            a.extend([format!("-metadata:s:a:{i}"), format!("title={name}"), format!("-metadata:s:a:{i}"), format!("handler_name={name}")]);
            a.extend([format!("-disposition:a:{i}"), if i == 0 { "default" } else { "0" }.into()]);
        }
    }
    a
}

#[derive(Serialize, Clone, Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub size: u64,
    pub duration: f64,
    pub notes: Vec<String>,
}

fn run_with_progress(ff: &Ffmpeg, args: &[String], duration: f64, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let mut child = ffmpeg::command(&ff.ffmpeg)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| t!("No se pudo ejecutar FFmpeg: {e}", "Couldn't run FFmpeg: {e}"))?;
    let stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || std::io::read_to_string(stderr).unwrap_or_default());
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
            progress((us / 1e6 / duration).clamp(0.0, 1.0));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if status.success() { Ok(()) } else { Err(t!("FFmpeg no pudo comprimir el clip: {}", "FFmpeg couldn't compress the clip: {}", ffmpeg::tail(&err, 4))) }
}

/// Comprime `input` en `out_stem.<ext>`. `keep_last`: conservar solo los últimos N segundos.
/// `all_tracks`: conserva las pistas separadas de juego y micro además de la mezcla.
pub fn compress(ff: &Ffmpeg, input: &Path, keep_last: Option<f64>, all_tracks: bool, spec: &OutputSpec, out_stem: &Path, progress: &mut dyn FnMut(f64)) -> Result<Saved, String> {
    let src = ff.probe(input)?;
    let offset = keep_last.map_or(0.0, |n| (src.duration - n).max(0.0));
    let length = src.duration - offset;
    let tracks = if all_tracks { src.audio } else { src.audio.min(1) };
    encode(ff, spec, &Probe { duration: length, audio: tracks, ..src }, out_stem, progress, &|p| {
        let mut a = vec!["-i".to_string(), input.to_string_lossy().into_owned()];
        if offset > 0.0 {
            a.extend(["-ss".into(), format!("{offset:.3}")]);
        }
        a.extend(track_args(tracks));
        a.extend(["-vf".into(), format!("{},fps={}", crate::capture::recorder::scale_filter(p.height), p.fps)]);
        a
    })
}

/// Codifica con el plan adecuado. `out`: características del resultado antes de aplicar límites.
/// `source` devuelve las entradas, filtros y `-map` para el plan elegido.
pub fn encode(ff: &Ffmpeg, spec: &OutputSpec, out: &Probe, out_stem: &Path, progress: &mut dyn FnMut(f64), source: &dyn Fn(&Plan) -> Vec<String>) -> Result<Saved, String> {
    let mut p = plan(spec, out.height, out.fps, out.duration, out.audio)?;
    // No usar with_extension: cortaría los nombres que llevan puntos («1.21 final»).
    let path = PathBuf::from(format!("{}.{}", out_stem.to_string_lossy(), extension(&spec.format)));
    let mut notes = p.notes.clone();

    let mut gpu = gpu_encoder(ff, &spec.format).filter(|_| p.video_kbps.is_none());
    for attempt in 0..2 {
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(String::from).to_vec();
        args.extend(source(&p));
        args.extend(codec_args(ff, spec, &p, gpu)?);
        args.push(path.to_string_lossy().into_owned());
        if let Err(e) = run_with_progress(ff, &args, out.duration, progress) {
            let _ = std::fs::remove_file(&path); // no dejar un archivo a medias en la biblioteca
            if gpu.take().is_some() {
                continue; // la GPU no pudo (ocupada, tamaño raro): se repite con la CPU
            }
            return Err(e);
        }

        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let limit = spec.target_mb * MIB;
        match p.video_kbps {
            // El control de bitrate de una sola pasada a veces se pasa: se reintenta una vez más ajustado.
            Some(v) if spec.target_mb > 0.0 && size as f64 > limit && attempt == 0 => {
                p.video_kbps = Some((v as f64 * 0.85 * limit / size as f64) as u32);
            }
            _ => {
                if spec.target_mb > 0.0 && size as f64 > limit {
                    notes.push(t!("El resultado ({:.1} MB) supera el límite de {:.0} MB.", "The result ({:.1} MB) is over the {:.0} MB limit.", size as f64 / MIB, spec.target_mb));
                }
                return Ok(Saved { path, size, duration: out.duration, notes });
            }
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(target: f64) -> OutputSpec {
        OutputSpec { height: 1080, fps: 60, format: "mp4_h264".into(), quality: "medium".into(), target_mb: target }
    }

    #[test]
    fn no_target_keeps_settings() {
        let p = plan(&spec(0.0), 1440, 60.0, 30.0, 1).unwrap();
        assert_eq!((p.height, p.fps, p.video_kbps), (1080, 60, None));
        assert!(p.notes.is_empty() && p.estimate_mb > 1.0);
    }

    #[test]
    fn never_upscales() {
        let p = plan(&spec(0.0), 720, 30.0, 10.0, 1).unwrap();
        assert_eq!((p.height, p.fps), (720, 30));
    }

    #[test]
    fn discord_limit_downscales_and_explains() {
        let p = plan(&spec(10.0), 1080, 60.0, 30.0, 1).unwrap();
        assert!(p.height < 1080 || p.fps < 60);
        assert!(p.notes[0].contains("10 MB"));
        assert!(p.estimate_mb <= 10.0);
    }

    #[test]
    fn impossible_target_is_an_error() {
        assert!(plan(&spec(1.0), 1080, 60.0, 600.0, 1).is_err());
    }

    #[test]
    fn extra_audio_tracks_leave_less_for_video() {
        let s = OutputSpec { quality: "high".into(), ..spec(10.0) }; // en «alta» manda el límite, no la calidad
        let one = plan(&s, 1080, 60.0, 90.0, 1).unwrap().video_kbps.unwrap();
        let three = plan(&s, 1080, 60.0, 90.0, 3).unwrap().video_kbps.unwrap();
        assert_eq!(one - three, 192);
    }

    #[test]
    fn generous_target_changes_nothing() {
        let p = plan(&spec(500.0), 1080, 60.0, 30.0, 1).unwrap();
        assert_eq!((p.height, p.fps), (1080, 60));
        assert!(p.notes.is_empty());
    }
}
