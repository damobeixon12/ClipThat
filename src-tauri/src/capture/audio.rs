//! Audio: sonido del sistema o de las apps elegidas (bucle WASAPI) + micrófono, enviados a FFmpeg por stdin
//! como PCM f32 a 48 kHz en 4 canales: juego I/D y micro I/D. Volumen, silencio y apps cambian en vivo.
use super::apps::{self, ProcLoopback, Target};
use crate::settings::{AppAudio, AudioSource};
use crate::t;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
const PRIME: usize = (RATE as usize / 25) * 2; // 40 ms estéreo de colchón contra cortes
const CAP: usize = (RATE as usize / 4) * 2; // 250 ms máximo; si hay deriva, se descarta lo más viejo

/// Ganancia compartida con la UI.
#[derive(Default)]
pub struct Gain {
    volume: AtomicU32,
    muted: AtomicBool,
}

impl Gain {
    pub fn set(&self, a: &AudioSource) {
        self.volume.store(a.volume.to_bits(), Ordering::Relaxed);
        self.muted.store(a.muted, Ordering::Relaxed);
    }
    fn get(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) { 0.0 } else { f32::from_bits(self.volume.load(Ordering::Relaxed)) }
    }
}

#[derive(Default)]
pub struct Controls {
    pub system: Gain,
    pub mic: Gain,
    pub apps: Mutex<AppAudio>,
}

/// Cola de una fuente. `on`: ya juntó colchón suficiente para empezar a sonar.
#[derive(Default)]
struct Fifo {
    data: VecDeque<f32>,
    on: bool,
}
type Queue = Arc<Mutex<Fifo>>;

/// Suma a `out` lo que haya en la cola, con su ganancia.
fn drain(q: &Queue, gain: f32, out: &mut [f32]) {
    let mut q = q.lock().unwrap();
    let over = q.data.len().saturating_sub(CAP);
    q.data.drain(..over);
    q.on |= q.data.len() >= PRIME;
    if !q.on {
        return;
    }
    for o in out {
        match q.data.pop_front() {
            Some(v) => *o += v * gain,
            None => {
                q.on = false;
                break;
            }
        }
    }
}

/// COM en este hilo (multihebra: lo exige la captura por proceso; cpal también lo acepta).
pub fn init_com() {
    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
}

/// Remuestreo lineal con estado (suficiente para voz y audio de juego).
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: (f32, f32),
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, prev: (0.0, 0.0) }
    }
    pub fn push(&mut self, cur: (f32, f32), out: &mut Vec<f32>) {
        while self.pos < 1.0 {
            let t = self.pos as f32;
            out.push(self.prev.0 + (cur.0 - self.prev.0) * t);
            out.push(self.prev.1 + (cur.1 - self.prev.1) * t);
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.prev = cur;
    }
}

pub fn input_devices() -> Vec<String> {
    cpal::default_host().input_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

pub fn output_devices() -> Vec<String> {
    cpal::default_host().output_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

fn build<T>(dev: &cpal::Device, cfg: &cpal::StreamConfig, q: Queue, dead: Arc<AtomicBool>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let mut rs = Resampler::new(cfg.sample_rate.0, RATE);
    let mut tmp = Vec::new();
    dev.build_input_stream(
        cfg,
        move |data: &[T], _: &_| {
            tmp.clear();
            for f in data.chunks(ch) {
                let l = f32::from_sample(f[0]);
                let r = if ch > 1 { f32::from_sample(f[1]) } else { l };
                rs.push((l, r), &mut tmp);
            }
            let mut q = q.lock().unwrap();
            q.data.extend(&tmp);
            let over = q.data.len().saturating_sub(CAP);
            q.data.drain(..over);
        },
        move |_| dead.store(true, Ordering::Relaxed), // se desconectó: se reabrirá
        None,
    )
    .map_err(|e| e.to_string())
}

/// `loopback`: captura lo que suena por un dispositivo de salida (WASAPI loopback).
fn open(name: &str, loopback: bool, q: Queue) -> Result<Device, String> {
    let host = cpal::default_host();
    let dev = if loopback {
        if name.is_empty() { host.default_output_device() } else { host.output_devices().ok().and_then(|mut d| d.find(|d| d.name().ok().as_deref() == Some(name))) }
    } else if name.is_empty() {
        host.default_input_device()
    } else {
        host.input_devices().ok().and_then(|mut d| d.find(|d| d.name().ok().as_deref() == Some(name)))
    }
    .ok_or_else(|| if name.is_empty() { t!("no hay dispositivo predeterminado", "there's no default device") } else { t!("«{name}» no está conectado", "\"{name}\" isn't connected") })?;
    let cfg = if loopback { dev.default_output_config() } else { dev.default_input_config() }.map_err(|e| e.to_string())?;
    let sc: cpal::StreamConfig = cfg.config();
    let dead = Arc::new(AtomicBool::new(false));
    let d = dead.clone();
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&dev, &sc, q, d),
        cpal::SampleFormat::I16 => build::<i16>(&dev, &sc, q, d),
        cpal::SampleFormat::I32 => build::<i32>(&dev, &sc, q, d),
        cpal::SampleFormat::U16 => build::<u16>(&dev, &sc, q, d),
        f => Err(t!("formato de audio {f} no soportado", "audio format {f} isn't supported")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    // Con el dispositivo predeterminado se recuerda cuál era, para seguirlo si cambia.
    let default = name.is_empty().then(|| dev.name().unwrap_or_default());
    Ok(Device { _stream: stream, dead, default, loopback })
}

/// Un dispositivo abierto.
struct Device {
    _stream: cpal::Stream, // se guarda para que siga sonando
    dead: Arc<AtomicBool>,
    default: Option<String>,
    loopback: bool,
}

impl Device {
    /// Falso si se desconectó o si Windows ya usa otro como predeterminado.
    fn healthy(&self) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return false;
        }
        let Some(name) = &self.default else { return true };
        let host = cpal::default_host();
        let now = if self.loopback { host.default_output_device() } else { host.default_input_device() };
        now.is_some_and(|d| d.name().is_ok_and(|n| n == *name))
    }
}

enum Stream {
    Device(Device),
    Proc(ProcLoopback),
}

/// Flujos de sonido abiertos según la selección de aplicaciones.
#[derive(Default)]
struct SystemAudio(Vec<(Target, Queue, Option<Stream>)>);

impl SystemAudio {
    /// Abre y cierra lo necesario: las apps aparecen y desaparecen mientras se graba.
    fn sync(&mut self, device: &str, cfg: &AppAudio, warnings: &Warnings) {
        let procs = if cfg.mode == "all" { Default::default() } else { apps::processes() };
        let want = apps::targets(cfg, &procs, &apps::audio_sessions);
        // Lo que se cerró o se desconectó se quita, y abajo se vuelve a abrir.
        self.0.retain(|(t, _, s)| want.contains(t) && match s {
            Some(Stream::Device(d)) => d.healthy(),
            Some(Stream::Proc(p)) => p.alive(),
            None => *t != Target::Device,
        });
        let mut problem = None;
        for t in want {
            if self.0.iter().any(|(o, ..)| *o == t) {
                continue;
            }
            let q = Queue::default();
            let stream = match t {
                Target::Device => open(device, true, q.clone()).map(Stream::Device),
                Target::Include(pid) => ProcLoopback::open(pid, true).map(Stream::Proc),
                Target::Exclude(pid) => ProcLoopback::open(pid, false).map(Stream::Proc),
            };
            // Una app que no se deja capturar se queda apuntada como None: reintentarla cada 2 s frenaría la mezcla.
            self.0.push((t, q, stream.map_err(|e| problem = Some(e)).ok()));
        }
        if problem.is_some() || !self.0.iter().any(|(_, _, s)| s.is_none()) {
            warn(warnings, "system", problem.map(|e| t!("Audio del sistema: {e}. Los clips saldrán sin ese sonido.", "System audio: {e}. Your clips won't have that sound.")));
        }
    }

    fn mix(&self, gain: f32, out: &mut [f32]) {
        for (_, q, s) in &self.0 {
            if let Some(Stream::Proc(p)) = s {
                p.read(&mut q.lock().unwrap().data);
            }
            drain(q, gain, out);
        }
    }
}

/// Problema actual de cada fuente. Desaparece cuando vuelve a sonar.
type Warnings = Mutex<BTreeMap<&'static str, String>>;

fn warn(w: &Warnings, key: &'static str, problem: Option<String>) {
    let mut w = w.lock().unwrap();
    match problem {
        Some(p) => w.insert(key, p),
        None => w.remove(key),
    };
}

pub struct Mixer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    warnings: Arc<Warnings>,
}

impl Mixer {
    /// Arranca la captura y escribe los 4 canales en `sink` al ritmo del reloj real
    /// (si una fuente no entrega datos, rellena con silencio para no desincronizar el vídeo).
    pub fn start(device: String, mic: String, ctl: Arc<Controls>, mut sink: impl Write + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let warnings = Arc::new(Warnings::default());
        let (st, wr) = (stop.clone(), warnings.clone());
        // Los streams no son Send: viven en este hilo.
        let thread = std::thread::spawn(move || {
            init_com();
            let mut sys = SystemAudio::default();
            sys.sync(&device, &ctl.apps.lock().unwrap().clone(), &wr);
            let qm = Queue::default();
            let mut mic_in: Option<Device> = None;
            let mut sync_mic = || {
                if mic_in.as_ref().is_some_and(Device::healthy) {
                    return;
                }
                drop(mic_in.take());
                let r = open(&mic, false, qm.clone());
                // Con el micrófono silenciado no hay nada que echar de menos.
                let muted = ctl.mic.muted.load(Ordering::Relaxed);
                warn(&wr, "mic", r.as_ref().err().filter(|_| !muted).map(|e| t!("Micrófono: {e}. Tu voz no saldrá en los clips.", "Microphone: {e}. Your voice won't be in your clips.")));
                mic_in = r.ok();
            };
            sync_mic();
            let t0 = Instant::now();
            let mut synced = Instant::now();
            let mut written: u64 = 0;
            let (mut a, mut b, mut buf) = (Vec::new(), Vec::new(), Vec::new());
            while !st.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
                if synced.elapsed() > Duration::from_secs(2) {
                    synced = Instant::now();
                    let cfg = ctl.apps.lock().unwrap().clone();
                    sys.sync(&device, &cfg, &wr);
                    sync_mic();
                }
                let due = (t0.elapsed().as_secs_f64() * RATE as f64) as u64;
                let n = (due - written) as usize * 2;
                for v in [&mut a, &mut b] {
                    v.clear();
                    v.resize(n, 0.0f32);
                }
                sys.mix(ctl.system.get(), &mut a);
                drain(&qm, ctl.mic.get(), &mut b);
                buf.clear();
                for (s, m) in a.chunks(2).zip(b.chunks(2)) {
                    for v in [s[0], s[1], m[0], m[1]] {
                        buf.extend_from_slice(&v.clamp(-1.0, 1.0).to_le_bytes());
                    }
                }
                if sink.write_all(&buf).is_err() {
                    break; // FFmpeg terminó
                }
                written = due;
            }
        });
        Self { stop, thread: Some(thread), warnings }
    }

    pub fn warnings(&self) -> Vec<String> {
        self.warnings.lock().unwrap().values().cloned().collect()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_doubles_and_keeps_rate() {
        let mut r = Resampler::new(24_000, 48_000);
        let mut out = Vec::new();
        for i in 0..100 {
            r.push((i as f32, -(i as f32)), &mut out);
        }
        assert_eq!(out.len(), 200 * 2);
        // Interpola a mitad de camino entre muestras.
        assert_eq!(out[2 * 11], 4.5);
        let mut same = Resampler::new(48_000, 48_000);
        let mut o2 = Vec::new();
        for i in 0..10 {
            same.push((i as f32, 0.0), &mut o2);
        }
        assert_eq!(o2.len(), 20);
    }
}
