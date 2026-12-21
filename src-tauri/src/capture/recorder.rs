//! Motor de captura: un proceso FFmpeg escribe segmentos MPEG-TS de 2 s en una carpeta temporal.
//! El búfer de repetición conserva los últimos N segundos; la grabación manual fija el segmento
//! inicial y no deja que se borre nada desde ahí hasta que se detiene.
use super::audio::{Controls, Mixer, RATE};
use super::sources::{self, VideoInput};
use crate::ffmpeg::{self, Ffmpeg};
use crate::settings::Settings;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::time::Instant;

pub const SEG_SECONDS: u32 = 2;

struct Session {
    child: Child,
    mixer: Mixer,
    started: Instant,
    label: String,
}

pub struct Recorder {
    session: Option<Session>,
    dir: PathBuf,
    /// Primer segmento de la grabación manual y cuándo empezó.
    pub manual: Option<(u32, Instant)>,
    /// Marcas de la grabación manual, en segundos desde que empezó.
    pub markers: Vec<f64>,
    /// El usuario quiere el búfer activo (puede estar parado por error).
    pub buffer_on: bool,
    pub error: Option<String>,
}

fn live_codec_args(enc: &str) -> Vec<&'static str> {
    match enc {
        "h264_nvenc" => vec!["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "21", "-b:v", "0", "-pix_fmt", "nv12"],
        "h264_amf" => vec!["-c:v", "h264_amf", "-quality", "speed", "-rc", "cqp", "-qp_i", "20", "-qp_p", "22", "-pix_fmt", "nv12"],
        "h264_qsv" => vec!["-c:v", "h264_qsv", "-preset", "veryfast", "-global_quality", "22", "-pix_fmt", "nv12"],
        _ => vec!["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"],
    }
}

/// Filtro de escala: solo reduce, nunca amplía, y deja dimensiones pares (requisito de H.264).
pub fn scale_filter(height: u32) -> String {
    if height == 0 {
        "scale=trunc(iw/2)*2:trunc(ih/2)*2".into()
    } else {
        format!("scale=-2:'trunc(min({height},ih)/2)*2'")
    }
}

impl Recorder {
    pub fn new(dir: PathBuf) -> Self {
        Self { session: None, dir, manual: None, markers: Vec::new(), buffer_on: false, error: None }
    }

    pub fn running(&self) -> bool {
        self.session.is_some()
    }

    pub fn label(&self) -> Option<String> {
        self.session.as_ref().map(|s| s.label.clone())
    }

    pub fn uptime(&self) -> f64 {
        self.session.as_ref().map_or(0.0, |s| s.started.elapsed().as_secs_f64())
    }

    pub fn warnings(&self) -> Vec<String> {
        self.session.as_ref().map(|s| s.mixer.warnings.lock().unwrap().clone()).unwrap_or_default()
    }

    pub fn start(&mut self, s: &Settings, ff: &Ffmpeg, ctl: Arc<Controls>) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let (input, label) = sources::resolve(&s.source, ff)?;
        let _ = std::fs::remove_dir_all(&self.dir);
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("No se pudo crear la carpeta temporal: {e}"))?;
        let log = std::fs::File::create(self.dir.join("ffmpeg.log")).map_err(|e| e.to_string())?;

        let fps = s.fps;
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        args.extend(["-f", "f32le", "-ar", &RATE.to_string(), "-ac", "4", "-i", "pipe:0"].map(String::from));
        args.extend(sources::input_args(&input, fps));
        // Pistas: mezcla (la que suena en cualquier reproductor), juego y micro.
        args.extend(["-filter_complex", "[0:a]asplit=3[x][y][z];[x]pan=stereo|c0=c0+c2|c1=c1+c3[mix];[y]pan=stereo|c0=c0|c1=c1[sys];[z]pan=stereo|c0=c2|c1=c3[mic]"].map(String::from));
        args.extend(["-map", "1:v:0", "-map", "[mix]", "-map", "[sys]", "-map", "[mic]", "-vf", &scale_filter(s.resolution), "-r", &fps.to_string()].map(String::from));
        args.extend(live_codec_args(&ff.live_encoder).into_iter().map(String::from));
        args.extend([
            "-g", &(fps * SEG_SECONDS).to_string(),
            "-c:a", "aac", "-b:a", "160k",
            "-f", "segment", "-segment_time", &SEG_SECONDS.to_string(), "-segment_format", "mpegts", "-reset_timestamps", "1",
        ].map(String::from));
        args.push(self.dir.join("seg_%06d.ts").to_string_lossy().into_owned());

        let mut child = ffmpeg::command(&ff.ffmpeg)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("No se pudo iniciar FFmpeg: {e}"))?;
        let stdin = child.stdin.take().expect("stdin");
        let mixer = Mixer::start(s.system_audio.device.clone(), s.mic.device.clone(), ctl, stdin);
        self.session = Some(Session { child, mixer, started: Instant::now(), label: label + if matches!(input, VideoInput::Dda(_)) { "" } else { " (GDI)" } });
        self.error = None;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.child.kill(); // los segmentos TS toleran el corte; el último queda truncado pero legible
            let _ = s.child.wait();
            s.mixer.stop();
        }
    }

    /// Si FFmpeg murió solo, devuelve el motivo.
    pub fn check(&mut self) -> Option<String> {
        let exited = self.session.as_mut().map(|s| s.child.try_wait().ok().flatten().is_some()).unwrap_or(false);
        if !exited {
            return None;
        }
        self.stop();
        self.manual = None;
        let log = std::fs::read_to_string(self.dir.join("ffmpeg.log")).unwrap_or_default();
        let msg = format!("La captura se detuvo. {}", explain(&log));
        self.error = Some(msg.clone());
        Some(msg)
    }

    /// Segmentos (índice, ruta) en orden.
    pub fn segments(&self) -> Vec<(u32, PathBuf)> {
        let mut v: Vec<(u32, PathBuf)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let i = n.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()?;
                Some((i, e.path()))
            })
            .collect();
        v.sort();
        v
    }

    /// Borra lo que queda fuera del búfer (salvo lo que pertenece a la grabación manual).
    pub fn prune(&self, buffer_seconds: u32) {
        let segs = self.segments();
        let keep = (buffer_seconds.div_ceil(SEG_SECONDS) + 2) as usize;
        let pinned = self.manual.map(|(i, _)| i).unwrap_or(u32::MAX);
        for (i, p) in segs.iter().take(segs.len().saturating_sub(keep)) {
            if *i < pinned {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    pub fn newest_index(&self) -> u32 {
        self.segments().last().map(|(i, _)| *i).unwrap_or(0)
    }

    /// Copia a `dest` los segmentos necesarios (para que la poda no los borre mientras se codifica).
    /// `from`: primer índice (grabación manual) o `None` para los últimos `seconds`.
    pub fn snapshot(&self, from: Option<u32>, seconds: u32, dest: &Path) -> Result<Vec<PathBuf>, String> {
        let segs = self.segments();
        let chosen: Vec<&(u32, PathBuf)> = match from {
            Some(f) => segs.iter().filter(|(i, _)| *i >= f).collect(),
            None => {
                let n = (seconds.div_ceil(SEG_SECONDS) + 1) as usize;
                segs.iter().skip(segs.len().saturating_sub(n)).collect()
            }
        };
        if chosen.is_empty() {
            return Err("Todavía no hay nada grabado. Espera un par de segundos.".into());
        }
        std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
        chosen
            .iter()
            .filter(|(_, p)| p.metadata().map(|m| m.len() > 0).unwrap_or(false))
            .map(|(i, p)| {
                let to = dest.join(format!("{i:06}.ts"));
                std::fs::copy(p, &to).map(|_| to).map_err(|e| format!("No se pudo copiar el búfer: {e}"))
            })
            .collect()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Traduce errores típicos de FFmpeg a algo accionable.
fn explain(log: &str) -> String {
    let l = log.to_lowercase();
    let hint = if l.contains("duplicateoutput") || l.contains("ddagrab") {
        "Windows no permitió duplicar la pantalla (otra app la está capturando en exclusiva, cambió la resolución o la pantalla pertenece a otra GPU)."
    } else if l.contains("can't find window") || l.contains("title=") {
        "La ventana elegida se cerró o cambió de título."
    } else if l.contains("nvenc") || l.contains("amf") || l.contains("qsv") {
        "Falló el codificador por GPU. Actualiza los drivers o reinicia ClipThat."
    } else if l.contains("no space") {
        "No queda espacio en disco."
    } else {
        ""
    };
    let t = ffmpeg::tail(log, 3);
    match (hint.is_empty(), t.is_empty()) {
        (true, true) => "FFmpeg terminó sin dar motivo.".into(),
        (true, false) => format!("Detalle: {t}"),
        (false, true) => hint.into(),
        (false, false) => format!("{hint} Detalle: {t}"),
    }
}
