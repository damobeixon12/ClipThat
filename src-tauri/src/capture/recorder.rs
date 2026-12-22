//! Motor de captura: un proceso FFmpeg escribe segmentos MPEG-TS de 2 s en una carpeta temporal.
//! El búfer de repetición conserva los últimos N segundos; la grabación manual fija el segmento
//! inicial y no deja que se borre nada desde ahí hasta que se detiene. Si la captura se cae y vuelve
//! a arrancar, los segmentos siguen numerándose y lo anterior no se pierde.
use super::audio::{Controls, Mixer, RATE};
use super::sources::{self, VideoInput};
use crate::ffmpeg::{self, Ffmpeg};
use crate::settings::Settings;
use crate::t;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SEG_SECONDS: u32 = 2;

struct Session {
    child: Child,
    mixer: Mixer,
    started: Instant,
    label: String,
    /// Ventana capturada y su tamaño al empezar.
    window: Option<(isize, (i32, i32))>,
}

/// La captura terminó sin que nadie la parara.
pub struct Crash {
    pub message: String,
    /// La ventana se cerró: no es un fallo.
    pub closed: bool,
}

struct Segment {
    index: u32,
    path: PathBuf,
    size: u64,
    age: Duration,
}

pub struct Recorder {
    session: Option<Session>,
    dir: PathBuf,
    /// Número del próximo segmento.
    next: u32,
    /// Primer segmento de cada arranque de FFmpeg: entre uno y otro puede cambiar el tamaño de la imagen.
    starts: Vec<u32>,
    /// Primer segmento de la grabación manual y cuándo empezó.
    pub manual: Option<(u32, Instant)>,
    /// Tiempo sin captura durante la grabación manual, y desde cuándo está caída ahora.
    gap: Duration,
    down_since: Option<Instant>,
    /// Marcas de la grabación manual, en segundos desde que empezó.
    pub markers: Vec<f64>,
    /// El usuario quiere el búfer activo (puede estar parado por error).
    pub buffer_on: bool,
    pub error: Option<String>,
}

/// Calidad constante de la captura. Cuando el clip se guarda sin recomprimir, es la calidad final.
fn live_codec_args(enc: &str, quality: &str) -> Vec<String> {
    let q = match quality { "high" => 20, "low" => 30, _ => 25 };
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let (q0, q2) = (q.to_string(), (q + 2).to_string());
    match enc {
        "h264_nvenc" => s(&["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", &q0, "-b:v", "0", "-pix_fmt", "nv12"]),
        "h264_amf" => s(&["-c:v", "h264_amf", "-quality", "speed", "-rc", "cqp", "-qp_i", &q0, "-qp_p", &q2, "-pix_fmt", "nv12"]),
        "h264_qsv" => s(&["-c:v", "h264_qsv", "-preset", "veryfast", "-global_quality", &q0, "-pix_fmt", "nv12"]),
        _ => s(&["-c:v", "libx264", "-preset", "veryfast", "-crf", &q0, "-pix_fmt", "yuv420p"]),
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
        let _ = std::fs::remove_dir_all(&dir); // restos de la última vez
        Self { session: None, dir, next: 0, starts: Vec::new(), manual: None, gap: Duration::ZERO, down_since: None, markers: Vec::new(), buffer_on: false, error: None }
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

    /// Problemas de sonido que hay ahora mismo.
    pub fn warnings(&self) -> Vec<String> {
        self.session.as_ref().map(|s| s.mixer.warnings()).unwrap_or_default()
    }

    /// Hay que reiniciar la captura: la ventana cambió de tamaño (p. ej. de la pantalla de carga al juego) o está
    /// minimizada. Minimizada no da imagen, y al volver FFmpeg rellenaría todo ese hueco de golpe.
    /// Un cambio de tamaño no corta una grabación manual: la imagen se adapta al tamaño inicial.
    pub fn window_changed(&self) -> bool {
        self.session.as_ref().and_then(|s| s.window).is_some_and(|(h, size)| match sources::window_size(h) {
            Some(now) => now != size && self.manual.is_none(),
            None => true,
        })
    }

    pub fn start(&mut self, s: &Settings, ff: &Ffmpeg, ctl: Arc<Controls>) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let (input, label) = sources::resolve(&s.source, ff)?;
        std::fs::create_dir_all(&self.dir).map_err(|e| t!("No se pudo crear la carpeta temporal: {e}", "Couldn't create the temporary folder: {e}"))?;
        let log = std::fs::File::create(self.dir.join("ffmpeg.log")).map_err(|e| e.to_string())?;

        let fps = s.fps;
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        args.extend(["-f", "f32le", "-ar", &RATE.to_string(), "-ac", "4", "-i", "pipe:0"].map(String::from));
        args.extend(sources::input_args(&input, fps));
        // Pistas: mezcla (la que suena en cualquier reproductor), juego y micro.
        args.extend(["-filter_complex", "[0:a]asplit=3[x][y][z];[x]pan=stereo|c0=c0+c2|c1=c1+c3[mix];[y]pan=stereo|c0=c0|c1=c1[sys];[z]pan=stereo|c0=c2|c1=c3[mic]"].map(String::from));
        args.extend(["-map", "1:v:0", "-map", "[mix]", "-map", "[sys]", "-map", "[mic]", "-vf", &scale_filter(s.resolution), "-r", &fps.to_string()].map(String::from));
        args.extend(live_codec_args(&ff.live_encoder, s.live_quality()));
        // Los tiempos no se reinician en cada segmento: así se unen después sin huecos en el audio.
        args.extend([
            "-g", &(fps * SEG_SECONDS).to_string(),
            "-c:a", "aac", "-b:a", "160k",
            "-f", "segment", "-segment_time", &SEG_SECONDS.to_string(), "-segment_format", "mpegts",
            // Sin esto FFmpeg retiene hasta 256 KB: en escenas quietas, los últimos segundos del clip.
            "-segment_format_options", "flush_packets=1", "-segment_start_number", &self.next.to_string(),
        ].map(String::from));
        args.push(self.dir.join("seg_%06d.ts").to_string_lossy().into_owned());

        let mut child = ffmpeg::command(&ff.ffmpeg)
            .creation_flags(ffmpeg::CREATE_NO_WINDOW) // la captura en directo sí va a prioridad normal
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| t!("No se pudo iniciar FFmpeg: {e}", "Couldn't start FFmpeg: {e}"))?;
        ffmpeg::die_with_app(&child);
        let stdin = child.stdin.take().expect("stdin");
        let mixer = Mixer::start(s.system_audio.device.clone(), s.mic.device.clone(), ctl, stdin);
        let window = if let VideoInput::Wgc(h) = input { sources::window_size(h).map(|size| (h, size)) } else { None };
        let gdi = matches!(input, VideoInput::Gdi { .. } | VideoInput::Window(_));
        self.session = Some(Session { child, mixer, started: Instant::now(), label: label + if gdi { " (GDI)" } else { "" }, window });
        self.starts.push(self.next);
        if let Some(d) = self.down_since.take() {
            self.gap += d.elapsed();
        }
        self.error = None;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.child.kill(); // los segmentos TS toleran el corte; el último queda truncado pero legible
            let _ = s.child.wait();
            s.mixer.stop();
            self.next = self.segments().last().map_or(self.next, |s| s.index + 1).max(self.next);
            self.down_since = self.manual.map(|_| Instant::now());
        }
    }

    pub fn begin_manual(&mut self) {
        // Segmento en curso: puede incluir hasta 2 s previos al clic, mejor que perder el inicio.
        let first = self.segments().last().map_or(0, |s| s.index).max(self.starts.last().copied().unwrap_or(0));
        self.markers.clear();
        self.gap = Duration::ZERO;
        self.down_since = None;
        self.manual = Some((first, Instant::now()));
    }

    /// Segundos realmente grabados desde que empezó la grabación manual.
    pub fn manual_secs(&self) -> Option<f64> {
        let (_, t) = self.manual?;
        let lost = self.gap + self.down_since.map_or(Duration::ZERO, |d| d.elapsed());
        Some(t.elapsed().saturating_sub(lost).as_secs_f64())
    }

    /// Si FFmpeg terminó solo, devuelve el motivo. La grabación manual sigue pendiente de que se reanude.
    pub fn check(&mut self) -> Option<Crash> {
        let s = self.session.as_mut()?;
        // Al cerrarse la ventana FFmpeg no termina solo: le sigue llegando audio.
        let closed = s.window.is_some_and(|(h, _)| !sources::window_exists(h));
        if !closed {
            s.child.try_wait().ok().flatten()?;
        }
        self.stop();
        let log = std::fs::read_to_string(self.dir.join("ffmpeg.log")).unwrap_or_default();
        let message = if closed {
            t!("La ventana que se grababa se cerró.", "The window being recorded was closed.")
        } else {
            t!("La captura se detuvo. {}", "The capture stopped. {}", explain(&log))
        };
        self.error = Some(message.clone());
        Some(Crash { message, closed })
    }

    fn segments(&self) -> Vec<Segment> {
        let mut v: Vec<Segment> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let index = n.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()?;
                // Desde la ruta y no desde la carpeta: Windows no actualiza ahí el tamaño de lo que se está escribiendo.
                let m = std::fs::metadata(e.path()).ok()?;
                Some(Segment { index, path: e.path(), size: m.len(), age: m.modified().ok()?.elapsed().unwrap_or_default() })
            })
            .collect();
        v.sort_by_key(|s| s.index);
        v
    }

    /// Borra lo que queda fuera del búfer (salvo lo que pertenece a la grabación manual).
    pub fn prune(&mut self, buffer_seconds: u32) {
        let segs = self.segments();
        let keep = (buffer_seconds.div_ceil(SEG_SECONDS) + 2) as usize;
        let old = segs.len().saturating_sub(keep);
        let pinned = self.manual.map_or(u32::MAX, |(i, _)| i);
        let limit = Duration::from_secs(buffer_seconds as u64 + 10);
        for (n, s) in segs.iter().enumerate() {
            if s.index < pinned && (n < old || s.age > limit) {
                let _ = std::fs::remove_file(&s.path);
            }
        }
        let oldest = segs.get(old).map_or(self.next, |s| s.index).min(pinned);
        while self.starts.len() > 1 && self.starts[1] <= oldest {
            self.starts.remove(0);
        }
    }

    /// Bytes que ocupa la grabación manual en curso.
    pub fn manual_bytes(&self) -> u64 {
        let Some((first, _)) = self.manual else { return 0 };
        self.segments().iter().filter(|s| s.index >= first).map(|s| s.size).sum()
    }

    /// Hay algo reciente que guardar, aunque la captura esté caída en este momento.
    pub fn has_recent(&self, seconds: u32) -> bool {
        self.segments().iter().any(|s| s.size > 0 && s.age.as_secs() < seconds as u64)
    }

    /// Aparta en `dest` los segmentos necesarios (para que la poda no los borre mientras se guardan),
    /// agrupados por arranque. Son enlaces al mismo archivo: no ocupan más ni tardan.
    /// `from`: primer índice (grabación manual) o `None` para los últimos `seconds`.
    pub fn snapshot(&self, from: Option<u32>, seconds: u32, dest: &Path) -> Result<Vec<Vec<PathBuf>>, String> {
        let segs = self.segments();
        let skip = match from {
            Some(f) => segs.iter().take_while(|s| s.index < f).count(),
            None => {
                let limit = Duration::from_secs((seconds + SEG_SECONDS) as u64);
                let n = (seconds.div_ceil(SEG_SECONDS) + 1) as usize;
                segs.len().saturating_sub(n).max(segs.iter().take_while(|s| s.age > limit).count())
            }
        };
        std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
        let mut groups: Vec<(usize, Vec<PathBuf>)> = Vec::new();
        for s in segs[skip..].iter().filter(|s| s.size > 0) {
            let to = dest.join(format!("{:06}.ts", s.index));
            std::fs::hard_link(&s.path, &to).or_else(|_| std::fs::copy(&s.path, &to).map(drop)).map_err(|e| t!("No se pudo copiar el búfer: {e}", "Couldn't copy the buffer: {e}"))?;
            let run = self.starts.iter().filter(|&&i| i <= s.index).count();
            match groups.last_mut() {
                Some((r, g)) if *r == run => g.push(to),
                _ => groups.push((run, vec![to])),
            }
        }
        if groups.is_empty() {
            return Err(t!("Todavía no hay nada grabado. Espera un par de segundos.", "Nothing has been recorded yet. Wait a couple of seconds."));
        }
        Ok(groups.into_iter().map(|(_, g)| g).collect())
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
        t!("Windows no permitió duplicar la pantalla (otra app la está capturando en exclusiva, cambió la resolución o la pantalla pertenece a otra GPU).",
           "Windows didn't allow duplicating the display (another app has exclusive capture, the resolution changed, or the display belongs to another GPU).")
    } else if l.contains("can't find window") || l.contains("title=") || l.contains("gfxcapture") {
        t!("La ventana elegida se cerró, cambió de título o no se deja capturar.", "The chosen window was closed, changed its title or can't be captured.")
    } else if l.contains("nvenc") || l.contains("amf") || l.contains("qsv") {
        t!("Falló el codificador por GPU. Actualiza los drivers o reinicia ClipThat.", "The GPU encoder failed. Update your drivers or restart ClipThat.")
    } else if l.contains("no space") {
        t!("No queda espacio en disco.", "The disk is full.")
    } else {
        String::new()
    };
    let tail = ffmpeg::tail(log, 3);
    match (hint.is_empty(), tail.is_empty()) {
        (true, true) => t!("FFmpeg terminó sin dar motivo.", "FFmpeg exited without giving a reason."),
        (true, false) => t!("Detalle: {tail}", "Details: {tail}"),
        (false, true) => hint,
        (false, false) => t!("{hint} Detalle: {tail}", "{hint} Details: {tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder(name: &str, files: std::ops::Range<u32>) -> Recorder {
        let mut r = Recorder::new(std::env::temp_dir().join(format!("clipthat_test_{name}_{}", std::process::id())));
        std::fs::create_dir_all(&r.dir).unwrap();
        for i in files.clone() {
            std::fs::write(r.dir.join(format!("seg_{i:06}.ts")), "x").unwrap();
        }
        r.next = files.end;
        r.starts = vec![files.start];
        r
    }

    #[test]
    fn restart_keeps_the_buffer_and_splits_groups() {
        let mut r = recorder("grupos", 0..10);
        r.starts.push(7); // FFmpeg se cayó y volvió en el 7
        let tmp = r.dir.join("tmp");
        let g = r.snapshot(None, 10, &tmp).unwrap();
        assert_eq!(g.iter().map(Vec::len).collect::<Vec<_>>(), [3, 3]);
        assert_eq!(r.snapshot(Some(8), 0, &r.dir.join("tmp2")).unwrap().concat().len(), 2);
        // Lo apartado sobrevive a la poda.
        r.prune(2);
        assert_eq!(r.segments().iter().map(|s| s.index).collect::<Vec<_>>(), [7, 8, 9]);
        assert_eq!(r.starts, [7]);
        assert!(g.concat().iter().all(|p| p.exists()));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn prune_never_touches_the_manual_recording() {
        let mut r = recorder("manual", 0..10);
        r.manual = Some((3, Instant::now()));
        r.prune(2);
        assert_eq!(r.segments().iter().map(|s| s.index).collect::<Vec<_>>(), [3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(r.manual_bytes(), 7);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn stale_footage_is_not_offered() {
        let r = recorder("viejo", 0..1);
        let f = std::fs::File::options().write(true).open(r.dir.join("seg_000000.ts")).unwrap();
        f.set_modified(std::time::SystemTime::now() - Duration::from_secs(600)).unwrap();
        assert!(!r.has_recent(30) && r.snapshot(None, 30, &r.dir.join("tmp")).is_err());
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
