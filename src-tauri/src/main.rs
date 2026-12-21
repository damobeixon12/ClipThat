#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod core;
mod edit;
mod encode;
mod ffmpeg;
mod games;
mod library;
mod notify;
mod settings;
mod startup;
mod upload;

use crate::core::*;
use capture::audio::{self, Controls};
use capture::recorder::Recorder;
use capture::sources;
use encode::{OutputSpec, Saved};
use ffmpeg::Ffmpeg;
use library::{Meta, MetaStore};
use notify::Sound;
use serde_json::{json, Value};
use settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

fn ffmpeg_info(st: &AppState) -> Value {
    match st.ff() {
        Ok(f) => json!({ "ok": true, "info": *f }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
fn get_state(st: State<AppState>) -> Value {
    json!({ "settings": st.settings(), "ffmpeg": ffmpeg_info(&st), "status": st.status(), "upload_token": upload::has_token() })
}

#[tauri::command]
fn get_status(st: State<AppState>) -> Value {
    st.status()
}

#[tauri::command]
async fn refresh_ffmpeg(app: AppHandle) -> Value {
    let custom = app.state::<AppState>().settings().ffmpeg_path;
    let found = tauri::async_runtime::spawn_blocking(move || ffmpeg::locate(&custom)).await.unwrap_or_else(|e| Err(e.to_string()));
    let st = app.state::<AppState>();
    *st.ff.lock().unwrap() = found.map(Arc::new);
    ffmpeg_info(&st)
}

#[tauri::command]
fn list_sources() -> Value {
    json!({
        "monitors": sources::monitors(),
        "windows": sources::windows(),
        "inputs": audio::input_devices(),
        "outputs": audio::output_devices(),
    })
}

#[tauri::command]
async fn capture_preview(app: AppHandle) -> Res<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        // En la bandeja o minimizada nadie la ve: no gastar recursos mientras se juega.
        if !app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(true) && !w.is_minimized().unwrap_or(false)) {
            return Err("Vista previa en pausa.".into());
        }
        let ff = st.ff()?;
        let out = st.cache.join("preview.jpg");
        sources::preview(&st.effective().source, &ff, &out)?;
        Ok(out.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn update_settings(app: AppHandle, mut new: Settings) -> Res<Value> {
    let st = app.state::<AppState>();
    new.sanitize();
    let old = st.settings();
    new.webhooks = old.webhooks.clone(); // se cambian con add_webhook / remove_webhook
    if new.uploader != old.uploader && new.uploader.is_configured() {
        upload::validate(&new.uploader)?;
    }
    if new.hotkey != old.hotkey || new.hotkeys != old.hotkeys {
        let keys: Vec<&String> = new.hotkeys.values().chain([&new.hotkey]).filter(|k| !k.is_empty()).collect();
        if new.hotkey.is_empty() || keys.iter().enumerate().any(|(i, k)| keys[..i].contains(k)) {
            return Err("Esa combinación ya está asignada a otra acción de ClipThat.".into());
        }
        let errors = register_hotkeys(&app, &new);
        // Solo frena el cambio si falla una tecla nueva; las que ya fallaban siguen avisadas en Ajustes.
        if let Some((_, e)) = errors.iter().find(|(k, _)| *k != old.hotkey && !old.hotkeys.values().any(|o| o == k)) {
            let e = e.clone();
            register_hotkeys(&app, &old);
            return Err(e);
        }
        *st.hotkey_errors.lock().unwrap() = errors.into_iter().map(|(_, e)| e).collect();
    }
    if new.output_dir != old.output_dir {
        std::fs::create_dir_all(&new.output_dir).map_err(|e| format!("No se pudo usar esa carpeta: {e}"))?;
        let _ = app.asset_protocol_scope().allow_directory(&new.output_dir, false);
    }
    if new.start_with_windows != old.start_with_windows {
        startup::set(new.start_with_windows)?;
    }
    if new.source != old.source {
        // El usuario manda: su origen sustituye a la pantalla del juego detectado.
        if let Some(g) = st.game.lock().unwrap().as_mut() {
            g.source = None;
        }
    }
    commit(&app, new)?;
    Ok(st.status())
}

#[tauri::command]
async fn set_buffer(app: AppHandle, on: bool) -> Res<Value> {
    switch_buffer(&app, on)?;
    Ok(app.state::<AppState>().status())
}

#[tauri::command]
fn save_clip(app: AppHandle) -> Res<u32> {
    trigger_save(&app, None)
}

#[tauri::command]
async fn start_recording(app: AppHandle) -> Res<Value> {
    begin_recording(&app)?;
    Ok(app.state::<AppState>().status())
}

#[tauri::command]
async fn stop_recording(app: AppHandle) -> Res<u32> {
    end_recording(&app)
}

#[tauri::command]
fn add_marker(app: AppHandle) -> Res<usize> {
    mark(&app)
}

#[tauri::command]
async fn take_screenshot(app: AppHandle) -> Res<PathBuf> {
    screenshot(&app)
}

/// Aplicaciones que están sonando, para elegir cuáles entran en el clip.
#[tauri::command]
async fn list_apps() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(capture::apps::audible_apps).await.unwrap_or_default()
}

#[tauri::command]
fn set_clip_meta(st: State<AppState>, path: PathBuf, favorite: bool, game: String) -> Res<()> {
    let p = library::ensure_in_library(&st.output_dir(), &path)?;
    let old = st.meta.get(&p).unwrap_or_default();
    st.meta.set(&p, Meta { favorite, game: game.trim().chars().take(60).collect(), ..old })
}

/// Crea un clip nuevo en la biblioteca a partir de otro, heredando el juego.
fn derive(app: &AppHandle, from: &Path, title: &str, suffix: &str, format: &str, work: impl FnOnce(&Ffmpeg, &Path, &mut dyn FnMut(f64)) -> Res<Saved> + Send + 'static) -> Res<u32> {
    let st = app.state::<AppState>();
    let ff = st.ff()?;
    let meta = st.meta.get(from).unwrap_or_default();
    let base = format!("{} ({suffix})", from.file_stem().unwrap_or_default().to_string_lossy());
    let stem = library::unique_stem(&st.output_dir(), &base, encode::extension(format));
    let app2 = app.clone();
    Ok(spawn_job(app, title, move |p| {
        let saved = work(&ff, &stem, p)?;
        app2.state::<AppState>().meta.set(&saved.path, Meta { game: meta.game, ..Meta::default() })?;
        Ok(saved)
    }))
}

#[tauri::command]
fn edit_clip(app: AppHandle, st: State<AppState>, path: PathBuf, edit: edit::Edit, target_mb: f64) -> Res<u32> {
    let p = library::ensure_in_library(&st.output_dir(), &path)?;
    let mut spec = OutputSpec::from(&st.settings());
    spec.target_mb = if target_mb.is_finite() { target_mb.max(0.0) } else { 0.0 };
    let suffix = if edit.vertical { "vertical" } else { "editado" };
    let format = spec.format.clone();
    derive(&app, &p.clone(), "Creando el clip editado", suffix, &format, move |ff, stem, prog| edit::export(ff, &p, edit, &spec, stem, prog))
}

#[tauri::command]
fn merge_clips(app: AppHandle, st: State<AppState>, paths: Vec<PathBuf>, transition: String) -> Res<u32> {
    let dir = st.output_dir();
    let inputs = paths.iter().map(|p| library::ensure_in_library(&dir, p)).collect::<Res<Vec<_>>>()?;
    let first = inputs.first().ok_or("Elige al menos dos clips.")?.clone();
    let spec = OutputSpec { target_mb: 0.0, ..OutputSpec::from(&st.settings()) };
    let format = spec.format.clone();
    derive(&app, &first, "Creando el montaje", "montaje", &format, move |ff, stem, prog| edit::merge(ff, &inputs, &transition, &spec, stem, prog))
}

#[tauri::command]
async fn save_frame(app: AppHandle, path: PathBuf, at: f64) -> Res<PathBuf> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let dir = st.output_dir();
        let p = library::ensure_in_library(&dir, &path)?;
        let base = format!("{} (fotograma)", p.file_stem().unwrap_or_default().to_string_lossy());
        let out = PathBuf::from(format!("{}.png", library::unique_stem(&dir, &base, "png").to_string_lossy()));
        edit::frame(&*st.ff()?, &p, at, &out)?;
        st.meta.set(&out, Meta { game: st.meta.get(&p).unwrap_or_default().game, ..Meta::default() })?;
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn add_webhook(app: AppHandle, name: String, url: String) -> Res<()> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("Ponle al canal un nombre de hasta 40 caracteres.".into());
    }
    if app.state::<AppState>().settings().webhooks.contains(&name) {
        return Err("Ya hay un canal con ese nombre.".into());
    }
    upload::add_webhook(&name, &url).await?;
    let mut s = app.state::<AppState>().settings();
    s.webhooks.push(name);
    commit(&app, s)
}

#[tauri::command]
async fn remove_webhook(app: AppHandle, name: String) -> Res<()> {
    upload::remove_webhook(&name)?;
    let mut s = app.state::<AppState>().settings();
    s.webhooks.retain(|n| *n != name);
    commit(&app, s)
}

/// Publica en un canal: el archivo (`path`) o solo el mensaje (para enlaces).
#[tauri::command]
async fn send_webhook(app: AppHandle, name: String, message: String, path: Option<PathBuf>) -> Res<()> {
    let dir = app.state::<AppState>().output_dir();
    let file = path.map(|p| library::ensure_in_library(&dir, &p)).transpose()?;
    upload::send_webhook(&name, &message, file.as_deref()).await
}

#[tauri::command]
async fn list_clips(app: AppHandle) -> Res<Vec<library::Clip>> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let ff = st.ff().ok();
        library::list(&st.output_dir(), &st.cache.join("thumbs"), ff.as_deref(), &st.meta)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn rename_clip(st: State<AppState>, path: PathBuf, name: String) -> Res<PathBuf> {
    let meta = st.meta.get(&path);
    let to = library::rename(&st.output_dir(), &path, &name)?;
    if let Some(m) = meta {
        st.meta.set(&to, m)?;
    }
    Ok(to)
}

#[tauri::command]
fn delete_clip(st: State<AppState>, path: PathBuf) -> Res<()> {
    library::delete(&st.output_dir(), &path)
}

#[tauri::command]
fn reveal_clip(app: AppHandle, st: State<AppState>, path: PathBuf) -> Res<()> {
    let p = library::ensure_in_library(&st.output_dir(), &path)?;
    app.opener().reveal_item_in_dir(p).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_clip(app: AppHandle, st: State<AppState>, path: PathBuf) -> Res<()> {
    let p = library::ensure_in_library(&st.output_dir(), &path)?;
    app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_folder(app: AppHandle, st: State<AppState>) -> Res<()> {
    let dir = st.output_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

/// Estimación previa para el diálogo de recompresión.
#[tauri::command]
async fn estimate(app: AppHandle, path: PathBuf, spec: OutputSpec) -> Res<encode::Plan> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let p = library::ensure_in_library(&st.output_dir(), &path)?;
        let v = st.ff()?.probe(&p)?;
        encode::plan(&spec, v.height, v.fps, v.duration, v.audio.min(1))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn recompress_clip(app: AppHandle, st: State<AppState>, path: PathBuf, spec: OutputSpec) -> Res<u32> {
    let p = library::ensure_in_library(&st.output_dir(), &path)?;
    let format = spec.format.clone();
    derive(&app, &p.clone(), "Comprimiendo de nuevo", "comprimido", &format, move |ff, stem, prog| encode::compress(ff, &p, None, false, &spec, stem, prog))
}

#[tauri::command]
fn copy_clip_file(st: State<AppState>, path: PathBuf) -> Res<()> {
    upload::copy_file(&library::ensure_in_library(&st.output_dir(), &path)?)
}

#[tauri::command]
fn copy_text(text: String) -> Res<()> {
    upload::copy_text(&text)
}

#[tauri::command]
fn open_discord(app: AppHandle) -> Res<()> {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let installed = ["Discord", "DiscordPTB", "DiscordCanary"].iter().any(|d| Path::new(&local).join(d).join("Update.exe").exists());
    if !installed {
        return Err("No encontré la app de Discord instalada. Abre Discord en el navegador y pega con Ctrl+V en el chat.".into());
    }
    app.opener().open_url("discord://-/channels/@me", None::<&str>).map_err(|e| format!("No se pudo abrir Discord: {e}"))
}

#[tauri::command]
async fn upload_clip(app: AppHandle, path: PathBuf) -> Res<String> {
    let (cfg, p) = {
        let st = app.state::<AppState>();
        (st.settings().uploader, library::ensure_in_library(&st.output_dir(), &path)?)
    };
    upload::upload(&cfg, &p).await
}

#[tauri::command]
fn set_upload_token(token: String) -> Res<bool> {
    upload::set_token(&token)?;
    Ok(upload::has_token())
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .ok()
        .flatten()
        .and_then(|f| f.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_ffmpeg(app: AppHandle) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || app.dialog().file().add_filter("ffmpeg.exe", &["exe"]).blocking_pick_file())
        .await
        .ok()
        .flatten()
        .and_then(|f| f.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

fn main() {
    tauri::Builder::default()
        // Debe ir primero: abrirla otra vez enseña la que ya está en la bandeja.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_main(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .on_window_event(|w, ev| {
            if let ("main", WindowEvent::CloseRequested { api, .. }) = (w.label(), ev) {
                api.prevent_close();
                let app = w.app_handle();
                if app.state::<AppState>().settings().close_to_tray {
                    let _ = w.hide();
                    tell(app, "info", "ClipThat sigue abierto", "Lo tienes junto al reloj", Sound::None);
                } else {
                    quit(app);
                }
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let paths = app.path();
            let settings_path = paths.app_config_dir()?.join("settings.json");
            let cache = paths.app_local_data_dir()?;
            let default_out = paths.video_dir().unwrap_or_else(|_| cache.clone()).join("ClipThat");
            let s = Settings::load(&settings_path, default_out);
            let _ = std::fs::create_dir_all(&s.output_dir);
            let _ = std::fs::create_dir_all(&cache);
            let _ = std::fs::remove_dir_all(cache.join("jobs"));
            let scope = app.asset_protocol_scope();
            let _ = scope.allow_directory(&s.output_dir, false);
            let _ = scope.allow_directory(&cache, true);

            let ctl = Arc::new(Controls::default());
            let initial = s.clone();
            let buffer_enabled = s.buffer_enabled;
            let meta = MetaStore::load(settings_path.with_file_name("clips.json"));
            app.manage(AppState {
                settings: Mutex::new(s),
                settings_path,
                ff: Mutex::new(Err("Buscando FFmpeg…".into())),
                rec: Mutex::new(Recorder::new(cache.join("buffer"))),
                ctl,
                cache,
                next_job: AtomicU32::new(1),
                busy: AtomicU32::new(0),
                game: Mutex::new(None),
                meta,
                hotkey_errors: Mutex::new(Vec::new()),
            });
            let st = handle.state::<AppState>();
            st.apply_controls(&initial);
            *st.hotkey_errors.lock().unwrap() = register_hotkeys(&handle, &initial).into_iter().map(|(_, e)| e).collect();
            if initial.start_with_windows {
                let _ = startup::set(true); // por si el ejecutable cambió de sitio
            }
            notify::create(&handle)?;
            let buffer_item = build_tray(&handle)?;
            if !std::env::args().any(|a| a == "--hidden") {
                show_main(&handle);
            }

            // Localizar FFmpeg (prueba los codificadores por GPU, tarda un poco) y reanudar el búfer si estaba activo.
            let h = handle.clone();
            std::thread::spawn(move || {
                let st = h.state::<AppState>();
                let found = ffmpeg::locate(&st.settings().ffmpeg_path).map(Arc::new);
                *st.ff.lock().unwrap() = found.clone();
                let _ = h.emit("ffmpeg", ffmpeg_info(&st));
                if let (Ok(ff), true) = (found, buffer_enabled) {
                    let eff = st.effective();
                    let mut r = st.rec.lock().unwrap();
                    r.buffer_on = true;
                    if let Err(e) = r.start(&eff, &ff, st.ctl.clone()) {
                        r.error = Some(e);
                    }
                }
            });

            std::thread::spawn(move || watch(handle, buffer_item));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state, get_status, refresh_ffmpeg, list_sources, capture_preview, update_settings, set_buffer,
            save_clip, start_recording, stop_recording, list_clips, rename_clip, delete_clip, reveal_clip,
            open_clip, open_folder, estimate, recompress_clip, copy_clip_file, copy_text, open_discord,
            upload_clip, set_upload_token, pick_folder, pick_ffmpeg, add_marker, take_screenshot, list_apps, set_clip_meta,
            edit_clip, merge_clips, save_frame, add_webhook, remove_webhook, send_webhook
        ])
        .build(tauri::generate_context!())
        .expect("no se pudo iniciar ClipThat")
        .run(|app, ev| {
            if let RunEvent::Exit = ev {
                app.state::<AppState>().rec.lock().unwrap().stop();
            }
        });
}
