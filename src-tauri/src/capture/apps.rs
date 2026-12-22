//! Audio por aplicación: lista de procesos, sesiones de audio y captura en bucle de un árbol de procesos
//! (API «process loopback», Windows 10 2004 o posterior).
use crate::t;
use super::audio::RATE;
use crate::settings::AppAudio;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::mem::{size_of, ManuallyDrop};
use std::sync::mpsc;
use std::time::Duration;
use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoCreateInstance, BLOB, CLSCTX_ALL};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Variant::VT_BLOB;

pub struct Proc {
    pub parent: u32,
    /// En minúsculas.
    pub exe: String,
}
pub type Procs = HashMap<u32, Proc>;

pub fn processes() -> Procs {
    let mut map = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return map };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            map.insert(e.th32ProcessID, Proc { parent: e.th32ParentProcessID, exe: String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase() });
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    map
}

/// El proceso y sus antecesores. El tope evita bucles cuando Windows reutiliza un PID.
fn lineage(procs: &Procs, pid: u32) -> Vec<u32> {
    let mut v = vec![pid];
    while let Some(p) = procs.get(v.last().unwrap()) {
        if v.len() > 16 || p.parent == 0 || v.contains(&p.parent) {
            break;
        }
        v.push(p.parent);
    }
    v
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// Todo lo que suena por el dispositivo elegido.
    Device,
    Include(u32),
    Exclude(u32),
}

/// Qué flujos hay que abrir. `sessions`: procesos que tienen sonido abierto ahora mismo.
pub fn targets(cfg: &AppAudio, procs: &Procs, sessions: &dyn Fn() -> Vec<u32>) -> Vec<Target> {
    if cfg.mode == "all" || cfg.apps.is_empty() {
        return vec![Target::Device];
    }
    let listed = |pid: &u32| procs.get(pid).is_some_and(|p| cfg.apps.contains(&p.exe));
    let mut roots: Vec<u32> = procs.keys().copied().filter(|p| listed(p) && !lineage(procs, *p)[1..].iter().any(listed)).collect();
    roots.sort();
    if cfg.mode == "only" {
        return roots.into_iter().map(Target::Include).collect();
    }
    match roots.as_slice() {
        [] => vec![Target::Device],
        [one] => vec![Target::Exclude(*one)],
        // Windows solo permite excluir un proceso por flujo: con varios, se incluye uno a uno todo lo demás.
        _ => {
            let keep: Vec<u32> = sessions().into_iter().filter(|p| !lineage(procs, *p).iter().any(listed)).collect();
            let mut v: Vec<Target> =
                keep.iter().copied().filter(|p| !lineage(procs, *p)[1..].iter().any(|a| keep.contains(a))).map(Target::Include).collect();
            v.sort();
            v.dedup();
            v
        }
    }
}

/// PID de los procesos con sesión de audio en la salida predeterminada. Requiere COM iniciado en el hilo.
pub fn audio_sessions() -> Vec<u32> {
    let get = || -> windows::core::Result<Vec<u32>> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let mgr: IAudioSessionManager2 = en.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            let list = mgr.GetSessionEnumerator()?;
            let mut v = Vec::new();
            for i in 0..list.GetCount()? {
                if let Ok(pid) = list.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()).and_then(|s| s.GetProcessId()) {
                    if pid != 0 && pid != std::process::id() {
                        v.push(pid);
                    }
                }
            }
            Ok(v)
        }
    };
    get().unwrap_or_default()
}

/// Ejecutables que tienen sonido abierto, para elegirlos en la interfaz.
pub fn audible_apps() -> Vec<String> {
    let _com = super::audio::init_com();
    let procs = processes();
    let me = std::process::id();
    let mut v: Vec<String> =
        audio_sessions().into_iter().filter(|p| !lineage(&procs, *p).contains(&me)).filter_map(|p| procs.get(&p).map(|p| p.exe.clone())).collect();
    v.sort();
    v.dedup();
    v
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _op: Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// Captura en bucle de un árbol de procesos (o de todo menos él), en f32 estéreo a 48 kHz.
pub struct ProcLoopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    dead: Cell<bool>,
}

impl ProcLoopback {
    pub fn open(pid: u32, include: bool) -> Result<Self, String> {
        Self::open_inner(pid, include).map_err(|e| t!("Windows no permitió capturar el audio de esa aplicación ({e})", "Windows didn't allow capturing that app's audio ({e})"))
    }

    fn open_inner(pid: u32, include: bool) -> windows::core::Result<Self> {
        unsafe {
            let mode = if include { PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE } else { PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE };
            let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: mode },
                },
            };
            // ManuallyDrop: PROPVARIANT intentaría liberar el blob, que vive en la pila.
            let prop = ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_BLOB,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            blob: BLOB { cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: &mut params as *mut _ as *mut u8 },
                        },
                    }),
                },
            });
            let (tx, rx) = mpsc::channel();
            let handler: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
            let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*prop), &handler)?;
            let _ = rx.recv_timeout(Duration::from_secs(2));
            let (mut hr, mut unk) = (HRESULT(0), None);
            op.GetActivateResult(&mut hr, &mut unk)?;
            hr.ok()?;
            let client: IAudioClient = unk.ok_or_else(windows::core::Error::empty)?.cast()?;
            let fmt = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &fmt, None)?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, dead: Cell::new(false) })
        }
    }

    pub fn alive(&self) -> bool {
        !self.dead.get()
    }

    /// Vuelca en `q` lo que haya llegado desde la última vez.
    pub fn read(&self, q: &mut VecDeque<f32>) {
        unsafe {
            loop {
                match self.capture.GetNextPacketSize() {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => {
                        self.dead.set(true); // Windows invalidó el flujo (p. ej. al cambiar de cascos)
                        break;
                    }
                }
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                if self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                    break;
                }
                let n = frames as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    q.extend(std::iter::repeat_n(0.0, n));
                } else {
                    q.extend(std::slice::from_raw_parts(data as *const f32, n));
                }
                let _ = self.capture.ReleaseBuffer(frames);
            }
        }
    }
}

impl Drop for ProcLoopback {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Procs {
        [(1, 0, "explorer.exe"), (10, 1, "discord.exe"), (11, 10, "discord.exe"), (20, 1, "spotify.exe"), (30, 1, "game.exe"), (31, 30, "gameaudio.exe")]
            .into_iter()
            .map(|(pid, parent, exe)| (pid, Proc { parent, exe: exe.into() }))
            .collect()
    }
    fn cfg(mode: &str, apps: &[&str]) -> AppAudio {
        AppAudio { mode: mode.into(), apps: apps.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn picks_streams_per_mode() {
        let p = table();
        let s = || vec![11, 20, 30, 31];
        assert_eq!(targets(&cfg("all", &["discord.exe"]), &p, &s), vec![Target::Device]);
        // Solo el proceso raíz: incluir también al hijo duplicaría el sonido.
        assert_eq!(targets(&cfg("only", &["discord.exe"]), &p, &s), vec![Target::Include(10)]);
        assert_eq!(targets(&cfg("only", &["cerrado.exe"]), &p, &s), vec![]);
        assert_eq!(targets(&cfg("except", &["spotify.exe"]), &p, &s), vec![Target::Exclude(20)]);
        assert_eq!(targets(&cfg("except", &["cerrado.exe"]), &p, &s), vec![Target::Device]);
        assert_eq!(targets(&cfg("except", &["spotify.exe", "discord.exe"]), &p, &s), vec![Target::Include(30)]);
    }
}
