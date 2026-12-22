//! Editor: recorte, cámara lenta, zoom, formato vertical, volumen por pista y montaje de varios clips.
//! Cada operación crea un archivo nuevo; el original no se toca.
use crate::t;
use crate::encode::{encode, OutputSpec, Saved};
use crate::ffmpeg::{Ffmpeg, Probe};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Clone, Debug)]
pub struct Slow {
    pub from: f64,
    pub to: f64,
    /// 0.25 – 1
    pub speed: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Zoom {
    pub from: f64,
    pub to: f64,
    /// 1 – 4
    pub factor: f64,
    /// Centro del zoom, 0 – 1.
    pub x: f64,
    pub y: f64,
}

/// Tiempos en segundos del clip original.
#[derive(Deserialize, Clone, Debug)]
pub struct Edit {
    pub start: f64,
    pub end: f64,
    pub vertical: bool,
    /// Qué parte se ve en vertical: 0 = izquierda, 1 = derecha.
    pub center: f64,
    pub slow: Option<Slow>,
    pub zoom: Option<Zoom>,
    pub game_volume: f64,
    pub mic_volume: f64,
}

/// Trozo del clip con un mismo efecto. Tiempos relativos a `Edit::start`.
#[derive(Debug, PartialEq, Clone)]
pub struct Piece {
    pub a: f64,
    pub b: f64,
    pub speed: f64,
    pub zoomed: bool,
}

impl Edit {
    /// Ajusta todo a rangos válidos: los números vienen de la interfaz y acaban en un filtro de FFmpeg.
    pub fn sanitize(&mut self, duration: f64) -> Result<(), String> {
        let fin = |v: f64, d: f64| if v.is_finite() { v } else { d };
        self.start = fin(self.start, 0.0).clamp(0.0, duration);
        self.end = fin(self.end, duration).clamp(0.0, duration);
        if self.end - self.start < 0.2 {
            return Err(t!("El trozo elegido es demasiado corto.", "The chosen part is too short."));
        }
        self.center = fin(self.center, 0.5).clamp(0.0, 1.0);
        self.game_volume = fin(self.game_volume, 1.0).clamp(0.0, 2.0);
        self.mic_volume = fin(self.mic_volume, 1.0).clamp(0.0, 2.0);
        if let Some(s) = &mut self.slow {
            s.speed = fin(s.speed, 0.5).clamp(0.25, 1.0);
        }
        if let Some(z) = &mut self.zoom {
            z.factor = fin(z.factor, 2.0).clamp(1.0, 4.0);
            z.x = fin(z.x, 0.5).clamp(0.0, 1.0);
            z.y = fin(z.y, 0.5).clamp(0.0, 1.0);
        }
        Ok(())
    }

    pub fn pieces(&self) -> Vec<Piece> {
        let len = self.end - self.start;
        let span = |r: Option<(f64, f64)>| r.map(|(a, b)| ((a - self.start).clamp(0.0, len), (b - self.start).clamp(0.0, len)));
        let slow = span(self.slow.as_ref().map(|s| (s.from, s.to)));
        let zoom = span(self.zoom.as_ref().map(|z| (z.from, z.to)));
        let mut cuts = vec![0.0, len];
        cuts.extend([slow, zoom].into_iter().flatten().flat_map(|(a, b)| [a, b]));
        cuts.sort_by(f64::total_cmp);
        // Menos de 50 ms no llega a un par de fotogramas: se une al trozo vecino.
        cuts.dedup_by(|b, a| *b - *a < 0.05);
        *cuts.last_mut().unwrap() = len;
        let inside = |r: Option<(f64, f64)>, m: f64| r.is_some_and(|(a, b)| m > a && m < b);
        cuts.windows(2)
            .map(|w| {
                let mid = (w[0] + w[1]) / 2.0;
                Piece { a: w[0], b: w[1], speed: if inside(slow, mid) { self.slow.as_ref().unwrap().speed } else { 1.0 }, zoomed: inside(zoom, mid) }
            })
            .collect()
    }
}

fn even(v: f64) -> u32 {
    ((v / 2.0).round() as u32 * 2).max(2)
}

fn atempo(speed: f64) -> String {
    // atempo solo admite de 0,5 en adelante: por debajo se encadenan dos.
    if speed < 0.5 { format!("atempo=0.5,atempo={:.4}", speed / 0.5) } else { format!("atempo={speed:.4}") }
}

/// Grafo de FFmpeg que deja el resultado en [v] y [a].
fn graph(e: &Edit, pieces: &[Piece], src: &Probe, height: u32, fps: u32) -> String {
    let n = pieces.len();
    let labels = |p: &str| (0..n).map(|i| format!("[{p}{i}]")).collect::<String>();
    let mut g = match src.audio {
        0 => format!("anullsrc=r=48000:cl=stereo,atrim=0:{:.3}[am];", e.end - e.start),
        // Mezcla, juego y micro: se rehace la mezcla con los volúmenes elegidos.
        3.. => format!("[0:a:1]volume={:.2}[g];[0:a:2]volume={:.2}[m];[g][m]amix=inputs=2:normalize=0:duration=longest[am];", e.game_volume, e.mic_volume),
        _ => format!("[0:a:0]volume={:.2}[am];", e.game_volume),
    };
    g += &format!("[0:v:0]split={n}{};[am]asplit={n}{};", labels("vi"), labels("ai"));
    for (i, p) in pieces.iter().enumerate() {
        g += &format!("[vi{i}]trim={:.3}:{:.3},setpts=(PTS-STARTPTS)/{:.4}", p.a, p.b, p.speed);
        if let (true, Some(z)) = (p.zoomed, &e.zoom) {
            let (w, h) = (even(src.width as f64 / z.factor), even(src.height as f64 / z.factor));
            // El centro se acerca a los bordes sin salirse de la imagen.
            g += &format!(",crop={w}:{h}:'clip(iw*{:.4}-ow/2,0,iw-ow)':'clip(ih*{:.4}-oh/2,0,ih-oh)',scale={}:{}", z.x, z.y, src.width, src.height);
        }
        g += &format!(",setsar=1,fps={fps}[v{i}];[ai{i}]atrim={:.3}:{:.3},asetpts=PTS-STARTPTS,{}[a{i}];", p.a, p.b, atempo(p.speed));
    }
    let pairs: String = (0..n).map(|i| format!("[v{i}][a{i}]")).collect();
    g += &format!("{pairs}concat=n={n}:v=1:a=1[vc][a];[vc]");
    g += &if e.vertical {
        format!("crop='trunc(min(iw,ih*9/16)/2)*2':ih:'(iw-ow)*{:.4}':0,scale={}:{}:flags=lanczos,setsar=1[v]", e.center, even(height as f64), even(height as f64 * 16.0 / 9.0))
    } else {
        format!("{}[v]", crate::capture::recorder::scale_filter(height))
    };
    g
}

pub fn export(ff: &Ffmpeg, input: &Path, mut e: Edit, spec: &OutputSpec, stem: &Path, progress: &mut dyn FnMut(f64)) -> Result<Saved, String> {
    let src = ff.probe(input)?;
    e.sanitize(src.duration)?;
    let pieces = e.pieces();
    let duration = pieces.iter().map(|p| (p.b - p.a) / p.speed).sum();
    // En vertical, `height` del plan es el lado corto: 1080 → 1080×1920, los mismos píxeles que 1080p.
    let height = if e.vertical { 1080 } else { src.height };
    encode(ff, spec, &Probe { duration, height, audio: 1, ..src.clone() }, stem, progress, &|p| {
        vec![
            "-ss".into(), format!("{:.3}", e.start), "-to".into(), format!("{:.3}", e.end),
            "-i".into(), input.to_string_lossy().into_owned(),
            "-filter_complex".into(), graph(&e, &pieces, &src, p.height, p.fps),
            "-map".into(), "[v]".into(), "-map".into(), "[a]".into(),
        ]
    })
}

pub const TRANSITIONS: [&str; 5] = ["none", "fade", "fadeblack", "slideleft", "wipeleft"];
const FADE: f64 = 0.5;

/// Une varios clips en orden. `transition`: una de `TRANSITIONS`.
pub fn merge(ff: &Ffmpeg, inputs: &[PathBuf], transition: &str, spec: &OutputSpec, stem: &Path, progress: &mut dyn FnMut(f64)) -> Result<Saved, String> {
    if inputs.len() < 2 {
        return Err(t!("Elige al menos dos clips.", "Choose at least two clips."));
    }
    if !TRANSITIONS.contains(&transition) {
        return Err(t!("Transición desconocida.", "Unknown transition."));
    }
    let src = inputs.iter().map(|p| ff.probe(p)).collect::<Result<Vec<_>, _>>()?;
    let fade = if transition == "none" { 0.0 } else { FADE };
    if let Some(i) = src.iter().position(|p| p.duration < fade * 2.0 + 0.2) {
        return Err(t!("«{}» es demasiado corto para la transición.", "\"{}\" is too short for the transition.", inputs[i].file_stem().unwrap_or_default().to_string_lossy()));
    }
    // El primer clip decide si el montaje es horizontal o vertical.
    let vertical = src[0].height > src[0].width;
    let short = src.iter().map(|p| p.height.min(p.width)).max().unwrap_or(1080).min(1440);
    let fps = src.iter().map(|p| p.fps).fold(0.0, f64::max);
    let duration = src.iter().map(|p| p.duration).sum::<f64>() - fade * (src.len() - 1) as f64;
    let out = Probe { duration, height: short, width: 0, fps, audio: 1 };
    encode(ff, spec, &out, stem, progress, &|p| {
        let long = even(p.height as f64 * 16.0 / 9.0);
        let (w, h) = if vertical { (even(p.height as f64), long) } else { (long, even(p.height as f64)) };
        let mut a: Vec<String> = inputs.iter().flat_map(|p| ["-i".into(), p.to_string_lossy().into_owned()]).collect();
        a.extend(["-filter_complex".into(), merge_graph(&src, transition, fade, w, h, p.fps), "-map".into(), "[v]".into(), "-map".into(), "[a]".into()]);
        a
    })
}

fn merge_graph(src: &[Probe], transition: &str, fade: f64, w: u32, h: u32, fps: u32) -> String {
    let mut g = String::new();
    for (i, p) in src.iter().enumerate() {
        g += &format!("[{i}:v:0]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p,settb=AVTB,trim=0:{0:.3},setpts=PTS-STARTPTS[v{i}];", p.duration);
        let audio = if p.audio == 0 { "anullsrc=r=48000:cl=stereo".to_string() } else { format!("[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad") };
        g += &format!("{audio},atrim=0:{:.3},asetpts=PTS-STARTPTS[a{i}];", p.duration);
    }
    let n = src.len();
    if transition == "none" {
        let pairs: String = (0..n).map(|i| format!("[v{i}][a{i}]")).collect();
        return g + &format!("{pairs}concat=n={n}:v=1:a=1[v][a]");
    }
    let (mut v, mut a, mut at) = ("v0".to_string(), "a0".to_string(), 0.0);
    for i in 1..n {
        at += src[i - 1].duration - fade;
        let (nv, na) = if i == n - 1 { ("v".to_string(), "a".to_string()) } else { (format!("vx{i}"), format!("ax{i}")) };
        g += &format!("[{v}][v{i}]xfade=transition={transition}:duration={fade}:offset={at:.3}[{nv}];[{a}][a{i}]acrossfade=d={fade}[{na}]");
        g += if i == n - 1 { "" } else { ";" };
        (v, a) = (nv, na);
    }
    g
}

/// Guarda un fotograma del clip como PNG.
pub fn frame(ff: &Ffmpeg, input: &Path, at: f64, out: &Path) -> Result<(), String> {
    let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
    ff.run(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{at:.3}"), "-i", &input.to_string_lossy(), "-frames:v", "1", "-update", "1", &out.to_string_lossy()].map(String::from))?;
    if out.exists() { Ok(()) } else { Err(t!("No hay imagen en ese punto del clip.", "There's no picture at that point of the clip.")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit() -> Edit {
        Edit { start: 10.0, end: 20.0, vertical: false, center: 0.5, slow: None, zoom: None, game_volume: 1.0, mic_volume: 1.0 }
    }

    #[test]
    fn plain_trim_is_one_piece() {
        assert_eq!(edit().pieces(), vec![Piece { a: 0.0, b: 10.0, speed: 1.0, zoomed: false }]);
    }

    #[test]
    fn effects_split_and_overlap() {
        let e = Edit { slow: Some(Slow { from: 12.0, to: 16.0, speed: 0.5 }), zoom: Some(Zoom { from: 14.0, to: 30.0, factor: 2.0, x: 0.5, y: 0.5 }), ..edit() };
        let p = e.pieces();
        assert_eq!(p.iter().map(|p| (p.a, p.b, p.speed, p.zoomed)).collect::<Vec<_>>(),
            vec![(0.0, 2.0, 1.0, false), (2.0, 4.0, 0.5, false), (4.0, 6.0, 0.5, true), (6.0, 10.0, 1.0, true)]);
    }

    #[test]
    fn effects_outside_the_trim_are_ignored() {
        let e = Edit { slow: Some(Slow { from: 1.0, to: 5.0, speed: 0.5 }), ..edit() };
        assert_eq!(e.pieces().len(), 1);
        assert_eq!(e.pieces()[0].speed, 1.0);
    }

    #[test]
    fn bad_numbers_are_fixed_or_rejected() {
        let mut e = Edit { end: f64::NAN, game_volume: 99.0, ..edit() };
        e.sanitize(15.0).unwrap();
        assert_eq!((e.end, e.game_volume), (15.0, 2.0));
        assert!(Edit { start: 5.0, end: 5.1, ..edit() }.sanitize(15.0).is_err());
    }

    /// Ejecuta los grafos de verdad: un filtro mal escrito solo se ve así. Se salta si no hay FFmpeg.
    #[test]
    fn exports_run_in_ffmpeg() {
        let Ok(ff) = crate::ffmpeg::locate("") else { return };
        let dir = std::env::temp_dir().join("clipthat_test_edit");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, size: &str, secs: u32, tracks: usize| {
            let out = dir.join(name);
            let mut a: Vec<String> = ["-y", "-loglevel", "error", "-f", "lavfi", "-i"].map(String::from).to_vec();
            a.extend([format!("testsrc2=s={size}:r=30:d={secs}"), "-f".into(), "lavfi".into(), "-i".into(), format!("sine=d={secs}"), "-map".into(), "0:v".into()]);
            for _ in 0..tracks {
                a.extend(["-map".into(), "1:a".into()]);
            }
            a.extend(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"].map(String::from));
            a.push(out.to_string_lossy().into_owned());
            ff.run(&a).unwrap();
            out
        };
        let (a, b) = (make("a.mp4", "640x360", 6, 3), make("b.mp4", "360x640", 4, 0));
        let spec = OutputSpec { height: 360, fps: 30, format: "mp4_h264".into(), quality: "low".into(), target_mb: 0.0 };
        let near = |x: f64, y: f64| assert!((x - y).abs() < 0.25, "{x} ≠ {y}");

        let e = Edit { start: 1.0, end: 5.0, vertical: true, center: 1.0, game_volume: 0.5, mic_volume: 0.0,
            slow: Some(Slow { from: 2.0, to: 3.0, speed: 0.25 }), zoom: Some(Zoom { from: 2.5, to: 4.0, factor: 2.0, x: 1.0, y: 0.0 }) };
        let r = export(&ff, &a, e.clone(), &spec, &dir.join("v1.2 vertical"), &mut |_| {}).unwrap();
        assert!(r.path.ends_with("v1.2 vertical.mp4"));
        let p = ff.probe(&r.path).unwrap();
        near(p.duration, 7.0);
        assert_eq!((p.width, p.height, p.audio), (360, 640, 1));

        let r = export(&ff, &b, Edit { start: 0.0, end: 2.0, slow: None, zoom: None, vertical: false, ..e }, &spec, &dir.join("mudo"), &mut |_| {}).unwrap();
        near(ff.probe(&r.path).unwrap().duration, 2.0);

        // Captura reiniciada a mitad: mismo tamaño se une sin tocar; si cambió, se rehace.
        for (other, name) in [(make("a2.mp4", "640x360", 3, 3), "igual"), (make("c.mp4", "320x240", 3, 3), "distinto")] {
            let ts: Vec<Vec<PathBuf>> = [&a, &other].iter().enumerate().map(|(i, src)| {
                let out = dir.join(format!("it's {name}{i}.ts"));
                ff.run(&["-y", "-loglevel", "error", "-i", &src.to_string_lossy(), "-map", "0", "-c", "copy", &out.to_string_lossy()].map(String::from)).unwrap();
                vec![out]
            }).collect();
            let tmp = dir.join(name);
            std::fs::create_dir_all(&tmp).unwrap();
            let raw = crate::encode::join(&ff, &ts, &tmp).unwrap();
            let r = crate::encode::remux(&ff, &raw, true, &dir.join(format!("copia {name}")), &mut |_| {}).unwrap();
            near(r.duration, 8.9);
            // Un solo arranque se lee directamente, con su audio en tres pistas.
            let one = crate::encode::join(&ff, &ts[..1], &tmp).unwrap();
            assert!(one.to_string_lossy().starts_with("concatf:"));
            let r = crate::encode::remux(&ff, &one, true, &dir.join(format!("solo {name}")), &mut |_| {}).unwrap();
            near(r.duration, 5.9);
            assert_eq!(ff.probe(&r.path).unwrap().audio, 3);
        }

        for (t, want) in [("none", 16.0), ("fade", 15.0), ("fadeblack", 15.0)] {
            let r = merge(&ff, &[a.clone(), b.clone(), a.clone()], t, &spec, &dir.join(t), &mut |_| {}).unwrap();
            let p = ff.probe(&r.path).unwrap();
            near(p.duration, want);
            assert_eq!((p.width, p.height), (640, 360));
        }
        assert!(merge(&ff, &[a.clone()], "none", &spec, &dir.join("x"), &mut |_| {}).is_err());
        frame(&ff, &a, 2.0, &dir.join("f.png")).unwrap();
        assert!(frame(&ff, &a, 99.0, &dir.join("g.png")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
