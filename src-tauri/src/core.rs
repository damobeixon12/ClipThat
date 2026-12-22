//! Núcleo: estado de la app, guardado de clips, acciones de las teclas, juegos, vigilancia y bandeja.
use crate::capture::audio::Controls;
use crate::capture::recorder::Recorder;
use crate::capture::sources;
use crate::encode::{self, OutputSpec, Saved};
use crate::ffmpeg::Ffmpeg;
use crate::library::{self, Meta, MetaStore};
use crate::notify::{self, Sound};
use crate::settings::{Game, Settings, Source};
use crate::{games, t, upload};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

pub type Res<T> = Result<T, String>;

/// Juego abierto ahora mismo.
#[derive(Clone)]
pub struct ActiveGame {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    /// Pantalla del juego, si ClipThat eligió qué grabar.
    pub source: Option<Source>,
    /// La grabación la encendió ClipThat al detectarlo: se apagará al cerrarlo.
    pub auto_started: bool,
}

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub settings_path: PathBuf,
    pub ff: Mutex<Res<Arc<Ffmpeg>>>,
    pub rec: Mutex<Recorder>,
    pub ctl: Arc<Controls>,
    pub cache: PathBuf,
    pub next_job: AtomicU32,
    /// Trabajos en marcha (para no cerrar la app a medias).
    pub busy: AtomicU32,
    pub game: Mutex<Option<ActiveGame>>,
    pub meta: MetaStore,
    /// Teclas que Windows no dejó registrar.
    pub hotkey_errors: Mutex<Vec<String>>,
    /// Lo que hay que contar al abrir la ventana por primera vez.
    pub startup_notes: Mutex<Vec<String>>,
}

impl AppState {
    pub fn ff(&self) -> Res<Arc<Ffmpeg>> {
        self.ff.lock().unwrap().clone()
    }
    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }
    pub fn output_dir(&self) -> PathBuf {
        PathBuf::from(&self.settings.lock().unwrap().output_dir)
    }
    /// Ajustes que mandan ahora: los generales o los del juego abierto.
    pub fn effective(&self) -> Settings {
        let s = self.settings();
        let whole_screen = !s.game_window_only;
        let mut e = match self.game.lock().unwrap().as_ref() {
            Some(g) => {
                let e = s.for_game(&g.exe);
                Settings { source: g.source.clone().unwrap_or(e.source), ..e }
            }
            None => s,
        };
        e.source.whole_screen = whole_screen;
        e
    }
    pub fn game_name(&self) -> String {
        self.game.lock().unwrap().as_ref().map(|g| g.name.clone()).unwrap_or_default()
    }
    pub fn apply_controls(&self, s: &Settings) {
        self.ctl.system.set(&s.system_audio);
        self.ctl.mic.set(&s.mic);
        *self.ctl.apps.lock().unwrap() = s.app_audio.clone();
    }
    /// Reinicia la captura si cambió algo que lo exige (y no hay una grabación manual en curso).
    pub fn restart_if_needed(&self, old: &Settings, new: &Settings) -> Res<()> {
        self.apply_controls(new);
        if new.capture_key() == old.capture_key() {
            return Ok(());
        }
        let ff = self.ff();
        let mut r = self.rec.lock().unwrap();
        if r.running() && r.manual.is_none() {
            r.stop();
            if let Err(e) = r.start(new, &*ff?, self.ctl.clone()) {
                r.error = Some(e.clone());
                return Err(e);
            }
        }
        Ok(())
    }
    pub fn status(&self) -> Value {
        let s = self.effective();
        let game = self.game.lock().unwrap().as_ref().map(|g| json!({ "name": g.name, "exe": g.exe, "auto": g.auto_started }));
        let hotkey_errors = self.hotkey_errors.lock().unwrap().clone();
        let r = self.rec.lock().unwrap();
        json!({
            "running": r.running(),
            "buffer_on": r.buffer_on,
            "label": r.label(),
            "uptime": r.uptime(),
            "buffer_seconds": s.buffer_seconds,
            "recording": r.manual_secs(),
            "markers": r.markers.len(),
            "error": r.error,
            "warnings": r.warnings(),
            "game": game,
            "hotkey_errors": hotkey_errors,
        })
    }
}

/// Guarda ajustes nuevos, avisa a la interfaz y los aplica.
pub fn commit(app: &AppHandle, new: Settings) -> Res<()> {
    let st = app.state::<AppState>();
    let old = st.effective();
    new.save(&st.settings_path)?;
    *st.settings.lock().unwrap() = new.clone();
    let _ = app.emit("settings", new);
    st.restart_if_needed(&old, &st.effective())
}

/// Aviso dentro del juego. Con ClipThat delante no hace falta: ya lo cuenta la propia ventana.
pub fn tell(app: &AppHandle, kind: &str, title: &str, text: &str, sound: Sound) {
    if app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)) {
        return;
    }
    let s = app.state::<AppState>().effective();
    notify::show(app, (s.notify_sound, s.notify_overlay), sources::monitor_for(&s.source), kind, title, text, sound);
}

pub fn notice(app: &AppHandle, kind: &str, message: &str) {
    let _ = app.emit("notice", json!({ "kind": kind, "message": message }));
}

// ---------- trabajos en segundo plano (guardar / comprimir / editar) ----------

pub fn spawn_job(app: &AppHandle, title: &str, work: impl FnOnce(&mut dyn FnMut(f64)) -> Res<Saved> + Send + 'static) -> u32 {
    let st = app.state::<AppState>();
    let id = st.next_job.fetch_add(1, Ordering::Relaxed);
    st.busy.fetch_add(1, Ordering::Relaxed);
    let (app, title) = (app.clone(), title.to_string());
    let _ = app.emit("job", json!({ "id": id, "title": title, "state": "running", "progress": 0.0 }));
    std::thread::spawn(move || {
        let mut last = -1.0;
        let mut progress = |p: f64| {
            if p - last >= 0.02 {
                last = p;
                let _ = app.emit("job", json!({ "id": id, "title": title, "state": "running", "progress": p }));
            }
        };
        let ev = match work(&mut progress) {
            Ok(saved) => {
                let (d, mb) = (saved.duration.round() as u64, saved.size as f64 / encode::MIB);
                tell(&app, "ok", &t!("Clip guardado", "Clip saved"), &t!("{}:{:02}, {} MB", "{}:{:02}, {} MB", d / 60, d % 60, crate::i18n::decimal(mb)), Sound::None);
                json!({ "id": id, "title": title, "state": "done", "progress": 1.0, "clip": saved })
            }
            Err(e) => {
                tell(&app, "error", &t!("No se pudo guardar", "Couldn't save"), &e, Sound::Error);
                json!({ "id": id, "title": title, "state": "error", "message": e })
            }
        };
        app.state::<AppState>().busy.fetch_sub(1, Ordering::Relaxed);
        let _ = app.emit("job", ev);
    });
    id
}

/// Lo que acompaña al clip que se está guardando.
struct Info {
    game: String,
    /// Marcas y duración de la grabación manual, para situarlas dentro del clip.
    markers: Vec<f64>,
    elapsed: f64,
}

/// Codifica segmentos ya copiados a `tmp`, los guarda en la biblioteca y hace lo que toca después.
fn finish_clip(app: &AppHandle, segs: Vec<Vec<PathBuf>>, tmp: PathBuf, keep_last: Option<f64>, info: Info, progress: &mut dyn FnMut(f64)) -> Res<Saved> {
    let st = app.state::<AppState>();
    let ff = st.ff()?;
    let s = st.effective();
    let out_dir = PathBuf::from(&s.output_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| t!("No se pudo crear la carpeta de clips: {e}", "Couldn't create the clips folder: {e}"))?;
    let mut save = || {
        let size: u64 = segs.iter().flatten().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
        if s.instant_save() && library::free_space(&out_dir).is_some_and(|free| free < size + size / 10) {
            return Err(t!("No queda espacio para el clip en la carpeta de clips.", "There isn't enough space for the clip in the clips folder."));
        }
        let raw = encode::join(&ff, &segs, &tmp)?;
        let stem = library::unique_stem(&out_dir, &library::timestamp_name(), encode::extension(&s.format));
        if s.instant_save() {
            encode::remux(&ff, &raw, s.separate_tracks, &stem, progress)
        } else {
            encode::compress(&ff, &raw, keep_last, s.separate_tracks, &OutputSpec::from(&s), &stem, progress)
        }
    };
    let mut saved = match save() {
        Ok(saved) => saved,
        Err(e) => {
            // Lo grabado no se tira: queda en una carpeta que la app no limpia.
            let kept = st.cache.join("rescued").join(library::timestamp_name());
            let moved = std::fs::create_dir_all(st.cache.join("rescued")).and_then(|_| std::fs::rename(&tmp, &kept)).is_ok();
            let at = if moved { kept } else { tmp };
            return Err(t!("{e} Lo grabado sigue en {}", "{e} The recording is still in {}", at.display()));
        }
    };
    let _ = std::fs::remove_dir_all(&tmp);
    // El clip empieza en un segmento completo, algo antes del clic: las marcas se miden desde el final.
    let shift = (saved.duration - info.elapsed).max(0.0);
    let markers = info.markers.iter().map(|m| (m + shift).min(saved.duration)).collect();
    if let Err(e) = st.meta.set(&saved.path, Meta { favorite: false, game: info.game, markers }) {
        saved.notes.push(e); // el clip ya está guardado
    }
    auto_share(app.clone(), &saved);
    cleanup(app, &saved.path);
    Ok(saved)
}

/// Aplica el límite de espacio mandando a la papelera los clips más viejos.
fn cleanup(app: &AppHandle, keep: &Path) {
    let st = app.state::<AppState>();
    let s = st.settings();
    if s.max_gb <= 0.0 {
        return;
    }
    let dir = st.output_dir();
    let clips = library::list(&dir, &st.cache.join("thumbs"), st.ff().ok().as_deref(), &st.meta);
    let old = library::excess(&clips, s.max_gb, Some(keep), &st.meta);
    let n = old.iter().filter(|p| library::delete(&dir, p).is_ok()).count();
    if n > 0 {
        let what = if n == 1 { &t!("clip antiguo enviado", "old clip moved") } else { &t!("clips antiguos enviados", "old clips moved") };
        notice(app, "info", &t!("Límite de {} GB alcanzado: {n} {what} a la papelera.", "{} GB limit reached: {n} {what} to the Recycle Bin.", s.max_gb));
        let _ = app.emit("library", ());
    }
}

/// Tras guardar (si está activado): si cabe en Discord copia el archivo; si no, lo sube al proveedor y copia el enlace.
fn auto_share(app: AppHandle, saved: &Saved) {
    let s = app.state::<AppState>().settings();
    if !s.auto_share {
        return;
    }
    let path = saved.path.clone();
    let fits = saved.size as f64 <= s.discord_limit_mb * encode::MIB;
    std::thread::spawn(move || {
        if fits {
            match upload::copy_file(&path) {
                Ok(()) => notice(&app, "success", &t!("Clip copiado al portapapeles: pégalo con Ctrl+V en Discord.", "Clip copied to the clipboard: paste it into Discord with Ctrl+V.")),
                Err(e) => notice(&app, "error", &e),
            }
        } else if s.uploader.is_configured() {
            let name = if s.uploader.name.is_empty() { t!("tu proveedor", "your provider") } else { s.uploader.name.clone() };
            notice(&app, "info", &t!("El clip supera {} MB: subiéndolo a {name}…", "The clip is over {} MB: uploading it to {name}…", s.discord_limit_mb));
            match tauri::async_runtime::block_on(upload::upload(&s.uploader, &path)) {
                Ok(url) => {
                    let _ = upload::copy_text(&url);
                    let message = t!("Subido a {name}: {url}. Enlace copiado, pégalo en Discord.", "Uploaded to {name}: {url}. Link copied, paste it into Discord.");
                    let _ = app.emit("notice", json!({ "kind": "success", "message": message, "url": url }));
                }
                Err(e) => notice(&app, "error", &t!("No se pudo subir el clip: {e}", "Couldn't upload the clip: {e}")),
            }
        } else {
            notice(&app, "info", &t!("El clip supera {} MB y no hay proveedor de subida configurado.", "The clip is over {} MB and no upload provider is set up.", s.discord_limit_mb));
        }
    });
}

fn job_dir(st: &AppState) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    st.cache.join("jobs").join(nanos.to_string())
}

// ---------- acciones ----------

/// Guarda los últimos `secs` segundos (o los de los ajustes) y, si está configurado, los siguientes.
pub fn trigger_save(app: &AppHandle, secs: Option<u32>) -> Res<u32> {
    let st = app.state::<AppState>();
    let s = st.effective();
    let (secs, post) = (secs.unwrap_or(s.buffer_seconds), s.post_seconds);
    let nothing = {
        let r = st.rec.lock().unwrap();
        !r.running() && !r.has_recent(secs)
    };
    if nothing {
        return Err(t!("La grabación en segundo plano está apagada. Actívala en Inicio para poder guardar clips.", "Background recording is off. Turn it on in Home to save clips."));
    }
    let game = st.game_name();
    let title = t!("Guardando los últimos {secs} s", "Saving the last {secs} s");
    let text = if post > 0 { t!("Y sigo grabando {post} s más", "And recording {post} s more") } else { game.clone() };
    tell(app, "save", &title, &text, Sound::Ok);
    let app2 = app.clone();
    Ok(spawn_job(app, &title, move |p| {
        std::thread::sleep(Duration::from_secs(post as u64));
        let st = app2.state::<AppState>();
        let tmp = job_dir(&st);
        let segs = st.rec.lock().unwrap().snapshot(None, secs + post, &tmp)?;
        finish_clip(&app2, segs, tmp, Some((secs + post) as f64), Info { game, markers: vec![], elapsed: 0.0 }, p)
    }))
}

pub fn begin_recording(app: &AppHandle) -> Res<()> {
    let st = app.state::<AppState>();
    let s = st.effective();
    {
        let mut r = st.rec.lock().unwrap();
        if r.manual.is_some() {
            return Ok(());
        }
        if !r.running() {
            let ff = st.ff()?;
            r.start(&s, &ff, st.ctl.clone())?;
        }
        r.begin_manual();
    }
    let key = s.hotkeys.get("record").filter(|k| !k.is_empty());
    let hint = key.map_or(t!("Para y guarda desde ClipThat", "Stop and save from ClipThat"), |k| t!("{k} para parar y guardar", "{k} to stop and save"));
    tell(app, "rec", &t!("Grabando", "Recording"), &hint, Sound::Ok);
    Ok(())
}

pub fn end_recording(app: &AppHandle) -> Res<u32> {
    let st = app.state::<AppState>();
    let (first, elapsed, markers) = {
        let mut r = st.rec.lock().unwrap();
        let elapsed = r.manual_secs().unwrap_or(0.0);
        let (first, _) = r.manual.take().ok_or_else(|| t!("No hay ninguna grabación en curso.", "There's no recording in progress."))?;
        let out = (first, elapsed, std::mem::take(&mut r.markers));
        if !r.buffer_on {
            r.stop(); // cierra el último segmento antes de copiarlo
        }
        out
    };
    tell(app, "save", &t!("Grabación parada", "Recording stopped"), &t!("Guardando el clip…", "Saving the clip…"), Sound::Off);
    let tmp = job_dir(&st);
    let segs = st.rec.lock().unwrap().snapshot(Some(first), 0, &tmp)?;
    let game = st.game_name();
    let app2 = app.clone();
    Ok(spawn_job(app, &t!("Guardando la grabación", "Saving the recording"), move |p| finish_clip(&app2, segs, tmp, None, Info { game, markers, elapsed }, p)))
}

pub fn mark(app: &AppHandle) -> Res<usize> {
    let n = {
        let st = app.state::<AppState>();
        let mut r = st.rec.lock().unwrap();
        let at = r.manual_secs().ok_or_else(|| t!("Las marcas funcionan mientras grabas un clip. Empieza con «Grabar clip».", "Markers work while you record a clip. Start with \"Record clip\"."))?;
        r.markers.push(at);
        r.markers.len()
    };
    tell(app, "ok", &t!("Marca {n}", "Marker {n}"), &t!("La verás en el editor del clip", "You'll see it in the clip editor"), Sound::Ok);
    Ok(n)
}

fn toggle_mic(app: &AppHandle) -> Res<()> {
    let mut s = app.state::<AppState>().settings();
    s.mic.muted = !s.mic.muted;
    let muted = s.mic.muted;
    commit(app, s)?;
    let (kind, title, sound) = if muted { ("error", &t!("Micrófono silenciado", "Microphone muted"), Sound::Off) } else { ("ok", &t!("Micrófono activado", "Microphone on"), Sound::Ok) };
    tell(app, kind, title, "", sound);
    Ok(())
}

pub fn screenshot(app: &AppHandle) -> Res<PathBuf> {
    let st = app.state::<AppState>();
    let s = st.effective();
    let dir = PathBuf::from(&s.output_dir);
    std::fs::create_dir_all(&dir).map_err(|e| t!("No se pudo crear la carpeta de clips: {e}", "Couldn't create the clips folder: {e}"))?;
    let out = PathBuf::from(format!("{}.png", library::unique_stem(&dir, &library::timestamp_name(), "png").to_string_lossy()));
    sources::screenshot(&s.source, &*st.ff()?, &out)?;
    st.meta.set(&out, Meta { game: st.game_name(), ..Meta::default() })?;
    tell(app, "ok", &t!("Captura guardada", "Screenshot saved"), &t!("La tienes en la Biblioteca", "It's in your Library"), Sound::Ok);
    notice(app, "success", &t!("Captura guardada en la Biblioteca.", "Screenshot saved to your Library."));
    let _ = app.emit("library", ());
    Ok(out)
}

/// Enciende o apaga la grabación en segundo plano por decisión del usuario.
pub fn switch_buffer(app: &AppHandle, on: bool) -> Res<()> {
    let st = app.state::<AppState>();
    if let Some(g) = st.game.lock().unwrap().as_mut() {
        g.auto_started = false;
    }
    let eff = st.effective();
    {
        let mut r = st.rec.lock().unwrap();
        r.buffer_on = on;
        if on {
            let ff = st.ff().inspect_err(|_| r.buffer_on = false)?;
            // Si aún no se puede (juego cerrado o minimizado), `watch` lo sigue intentando.
            if let Err(e) = r.start(&eff, &ff, st.ctl.clone()) {
                r.error = Some(e);
            }
        } else if r.manual.is_none() {
            r.stop();
        }
    }
    let mut s = st.settings();
    s.buffer_enabled = on;
    commit(app, s)
}

/// Ejecuta la acción de una tecla rápida o del menú de la bandeja.
fn run_action(app: &AppHandle, action: &str) {
    let (recording, buffer_on) = {
        let st = app.state::<AppState>();
        let r = st.rec.lock().unwrap();
        (r.manual.is_some(), r.buffer_on)
    };
    let r = match action {
        "save" => trigger_save(app, None).map(drop),
        "record" if recording => end_recording(app).map(drop),
        "record" => begin_recording(app),
        "mic" => toggle_mic(app),
        "marker" => mark(app).map(drop),
        "shot" => screenshot(app).map(drop),
        "buffer" => switch_buffer(app, !buffer_on),
        a => a.strip_prefix("save:").and_then(|n| n.parse().ok()).map_or(Ok(()), |n| trigger_save(app, Some(n)).map(drop)),
    };
    if let Err(e) = r {
        tell(app, "error", "ClipThat", &e, Sound::Error);
        notice(app, "error", &e);
    }
}

/// Registra todas las teclas. Devuelve las que Windows rechazó y por qué.
pub fn register_hotkeys(app: &AppHandle, s: &Settings) -> Vec<(String, String)> {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let all = [("save".to_string(), s.hotkey.clone())].into_iter().chain(s.hotkeys.clone());
    all.filter(|(_, key)| !key.is_empty())
        .filter_map(|(action, key)| {
            gs.on_shortcut(key.as_str(), move |app, _, ev| {
                if ev.state() == ShortcutState::Pressed {
                    let (app, action) = (app.clone(), action.clone());
                    std::thread::spawn(move || run_action(&app, &action));
                }
            })
            .err()
            .map(|_| (key.clone(), t!("«{key}» ya la usa otra aplicación o no es válida. Prueba otra combinación.", "\"{key}\" is already used by another app or isn't valid. Try another shortcut.")))
        })
        .collect()
}

// ---------- juegos ----------

/// Detecta cuándo se abre o se cierra un juego.
fn watch_game(app: &AppHandle) {
    let active = app.state::<AppState>().game.lock().unwrap().clone();
    match active {
        Some(g) if games::alive(g.pid) => follow_window(app, g),
        Some(g) => game_closed(app, g),
        None => game_search(app),
    }
}

/// El juego cambió la ventana de carga por la definitiva.
fn follow_window(app: &AppHandle, g: ActiveGame) {
    let Some(src) = g.source else { return };
    let Some(hwnd) = sources::better_window(g.pid, src.hwnd) else { return };
    let st = app.state::<AppState>();
    let old = st.effective();
    if let Some(s) = st.game.lock().unwrap().as_mut().and_then(|g| g.source.as_mut()) {
        s.hwnd = hwnd;
    }
    let _ = st.restart_if_needed(&old, &st.effective());
}

fn game_closed(app: &AppHandle, g: ActiveGame) {
    let st = app.state::<AppState>();
    // Lo que se grababa era el juego: sin él no hay nada más que grabar.
    if g.source.is_some() && st.rec.lock().unwrap().manual.is_some() {
        if let Err(e) = end_recording(app) {
            notice(app, "error", &e);
        }
    }
    let old = st.effective();
    *st.game.lock().unwrap() = None;
    let stopped = {
        let mut r = st.rec.lock().unwrap();
        let stop = g.auto_started && r.buffer_on;
        if stop {
            r.buffer_on = false;
            r.error = None;
            if r.manual.is_none() {
                r.stop();
            }
        }
        stop
    };
    let _ = st.restart_if_needed(&old, &st.effective());
    if stopped {
        tell(app, "info", &t!("{} cerrado", "{} closed", g.name), &t!("Grabación en pausa", "Recording paused"), Sound::None);
    }
}

fn game_search(app: &AppHandle) {
    let st = app.state::<AppState>();
    let Ok(ff) = st.ff() else { return };
    let s = st.settings();
    let Some(f) = games::detect(&s.games) else { return };
    let old = st.effective();
    let start = s.auto_game && !st.rec.lock().unwrap().running();
    let source = start.then(|| Source {
        kind: "game".into(),
        monitor: sources::monitor_of(f.hwnd).unwrap_or(0),
        window_title: f.name.clone(),
        hwnd: f.hwnd.0 as isize,
        whole_screen: false,
    });
    *st.game.lock().unwrap() = Some(ActiveGame { pid: f.pid, exe: f.exe.clone(), name: f.name.clone(), source, auto_started: start });
    if !s.games.iter().any(|g| g.exe == f.exe) {
        let mut new = s.clone();
        new.games.push(Game {
            exe: f.exe,
            name: f.name.clone(),
            buffer_seconds: s.buffer_seconds,
            resolution: s.resolution,
            fps: s.fps,
            quality: s.quality.clone(),
            system_volume: s.system_audio.volume,
            mic_volume: s.mic.volume,
            ..Game::default()
        });
        let _ = commit(app, new);
    }
    let eff = st.effective();
    if !start {
        let _ = st.restart_if_needed(&old, &eff);
        return;
    }
    st.apply_controls(&eff);
    let result = {
        let mut r = st.rec.lock().unwrap();
        r.buffer_on = true;
        let result = r.start(&eff, &ff, st.ctl.clone());
        r.error = result.as_ref().err().cloned();
        result
    };
    match result {
        Ok(()) => tell(app, "rec", &t!("Grabando {}", "Recording {}", f.name), &t!("{} guarda los últimos {} s", "{} saves the last {} s", eff.hotkey, eff.buffer_seconds), Sound::Ok),
        Err(e) => notice(app, "error", &e),
    }
}

/// Vigila la captura cada segundo: la poda, la recupera si se cae, sigue a los juegos y avisa de lo que va mal.
pub fn watch(app: AppHandle, buffer_item: CheckMenuItem<Wry>) {
    let (mut fails, mut retry_at, mut tick, mut shown, mut resized) = (0u32, Instant::now(), 0u32, false, 0);
    let mut known: Vec<String> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        tick += 1;
        if tick % 2 == 0 {
            watch_game(&app);
        }
        let st = app.state::<AppState>();
        let eff = st.effective();
        let (crash, on, manual, warnings) = {
            let mut r = st.rec.lock().unwrap();
            let crash = r.check();
            if r.uptime() > 30.0 {
                fails = 0;
            }
            let manual = r.manual.is_some();
            // El tamaño tiene que aguantar dos segundos: al abrirse, los juegos cambian varias veces.
            resized = if r.window_changed() { resized + 1 } else { 0 };
            if resized >= 2 {
                resized = 0;
                retry_at = Instant::now();
                r.stop();
            }
            r.prune(eff.retain_seconds());
            (crash, r.buffer_on, manual, r.warnings())
        };
        if on != shown {
            shown = on;
            let _ = buffer_item.set_checked(on);
        }
        if let Some(w) = warnings.iter().find(|w| !known.contains(w)) {
            tell(&app, "error", &t!("Falta sonido", "Missing sound"), w, Sound::Error);
        }
        known = warnings;
        if manual && tick % 10 == 0 {
            stop_if_disk_is_full(&app);
        }
        if let Some(c) = crash {
            if !c.closed && fails == 0 {
                notice(&app, "error", &c.message);
            }
            fails += 1;
            retry_at = Instant::now() + Duration::from_secs(2);
        } else if (on || manual) && Instant::now() >= retry_at {
            // Cambiar de resolución o de pantalla completa tira la captura: se vuelve a levantar sola.
            if let Ok(ff) = st.ff() {
                let mut r = st.rec.lock().unwrap();
                if !r.running() {
                    let wait = match r.start(&eff, &ff, st.ctl.clone()) {
                        Ok(()) => (2 + fails as u64 * 2).min(15),
                        // Sin ventana o minimizada: mirarlo no cuesta nada y así vuelve enseguida.
                        Err(e) => {
                            r.error = Some(e);
                            2
                        }
                    };
                    retry_at = Instant::now() + Duration::from_secs(wait);
                }
            }
        }
    }
}

/// Para y guarda la grabación manual mientras todavía cabe en el disco.
fn stop_if_disk_is_full(app: &AppHandle) {
    const MARGIN: u64 = 1 << 30;
    let st = app.state::<AppState>();
    let size = st.rec.lock().unwrap().manual_bytes();
    let short = |dir: &Path, need: u64| library::free_space(dir).is_some_and(|free| free < need);
    if short(&st.cache, MARGIN) || short(&st.output_dir(), size + MARGIN) {
        notice(app, "error", &t!("Queda poco espacio en disco: he parado la grabación para poder guardarla.", "The disk is almost full: I stopped the recording so it can be saved."));
        if let Err(e) = end_recording(app) {
            notice(app, "error", &e);
        }
    }
}

// ---------- ventana y bandeja ----------

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Cierra la app, salvo que se fuera a perder una grabación o un clip a medio guardar.
pub fn quit(app: &AppHandle) {
    let st = app.state::<AppState>();
    let recording = st.rec.lock().unwrap().manual.is_some();
    if recording || st.busy.load(Ordering::Relaxed) > 0 {
        show_main(app);
        let why = if recording { &t!("Estás grabando un clip. Páralo y guárdalo antes de salir.", "You're recording a clip. Stop and save it before quitting.") } else { &t!("Aún se está guardando un clip. Espera a que termine para salir.", "A clip is still being saved. Wait for it to finish before quitting.") };
        notice(app, "error", why);
        return;
    }
    app.exit(0);
}

pub fn build_tray(app: &AppHandle) -> tauri::Result<CheckMenuItem<Wry>> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let sep = || PredefinedMenuItem::separator(app);
    let buffer = CheckMenuItem::with_id(app, "buffer", &t!("Grabación en segundo plano", "Background recording"), true, false, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &item("open", &t!("Abrir ClipThat", "Open ClipThat"))?,
            &sep()?,
            &buffer,
            &item("save", &t!("Guardar clip", "Save clip"))?,
            &item("record", &t!("Grabar o parar", "Record or stop"))?,
            &item("shot", &t!("Captura de pantalla", "Screenshot"))?,
            &sep()?,
            &item("quit", &t!("Salir", "Quit"))?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id("main").tooltip("ClipThat").menu(&menu).show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.on_menu_event(|app, e| match e.id().as_ref() {
        "open" => show_main(app),
        "quit" => quit(app),
        id => {
            let (app, id) = (app.clone(), id.to_string());
            std::thread::spawn(move || run_action(&app, &id));
        }
    })
    .on_tray_icon_event(|tray, e| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            show_main(tray.app_handle());
        }
    })
    .build(app)?;
    Ok(buffer)
}
