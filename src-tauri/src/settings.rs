//! Ajustes persistentes (JSON en la carpeta de configuración de la app).
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Source {
    /// "monitor" | "window" | "game"
    pub kind: String,
    /// Índice de salida DXGI (monitor).
    pub monitor: u32,
    /// Título exacto de la ventana (window / game).
    pub window_title: String,
    /// Ventana del juego detectado; manda sobre el título. No se guarda: cambia cada vez.
    #[serde(skip)]
    pub hwnd: isize,
    /// Con un juego, grabar toda su pantalla en vez de solo la ventana. Sale de `Settings::game_window_only`.
    #[serde(skip)]
    pub whole_screen: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self { kind: "monitor".into(), monitor: 0, window_title: String::new(), hwnd: 0, whole_screen: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct AudioSource {
    /// Nombre del dispositivo; vacío = predeterminado de Windows.
    pub device: String,
    /// 0.0 – 2.0
    pub volume: f32,
    pub muted: bool,
}

impl Default for AudioSource {
    fn default() -> Self {
        Self { device: String::new(), volume: 1.0, muted: false }
    }
}

/// Qué aplicaciones suenan en el clip.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct AppAudio {
    /// "all" | "only" | "except"
    pub mode: String,
    /// Ejecutables en minúsculas ("spotify.exe").
    pub apps: Vec<String>,
}

impl Default for AppAudio {
    fn default() -> Self {
        Self { mode: "all".into(), apps: Vec::new() }
    }
}

/// Un juego conocido. Con `custom`, sus valores sustituyen a los generales mientras está abierto.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Game {
    /// Ejecutable en minúsculas.
    pub exe: String,
    pub name: String,
    /// false = no grabarlo automáticamente.
    pub enabled: bool,
    pub custom: bool,
    pub buffer_seconds: u32,
    pub resolution: u32,
    pub fps: u32,
    pub quality: String,
    pub system_volume: f32,
    pub mic_volume: f32,
}

impl Default for Game {
    fn default() -> Self {
        Self {
            exe: String::new(),
            name: String::new(),
            enabled: true,
            custom: false,
            buffer_seconds: 30,
            resolution: 1080,
            fps: 60,
            quality: "medium".into(),
            system_volume: 1.0,
            mic_volume: 1.0,
        }
    }
}

/// Teclas secundarias: acción → combinación (vacía = sin asignar). La principal es `Settings::hotkey`.
pub const HOTKEY_ACTIONS: [(&str, &str); 7] =
    [("record", "Alt+F10"), ("mic", "Alt+F11"), ("marker", "Alt+F8"), ("shot", "Alt+F7"), ("save:15", ""), ("save:30", ""), ("save:120", "")];

fn default_hotkeys() -> BTreeMap<String, String> {
    HOTKEY_ACTIONS.iter().map(|(a, k)| (a.to_string(), k.to_string())).collect()
}

/// Proveedor de subida genérico configurado por el usuario (estilo "uploader personalizado").
/// El token se guarda en el Administrador de credenciales de Windows, nunca aquí.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Uploader {
    pub name: String,
    pub endpoint: String,
    pub file_field: String,
    pub auth_header: String,
    /// Ruta dentro del JSON de respuesta (p. ej. "data.url"); vacío = la respuesta es el enlace.
    pub url_json_path: String,
    /// Campos de formulario adicionales, "clave=valor&clave2=valor2".
    pub extra_fields: String,
}

impl Uploader {
    /// Catbox: gratis, sin cuenta, hasta 200 MB, enlaces permanentes y públicos.
    pub fn catbox() -> Self {
        Self {
            name: "Catbox".into(),
            endpoint: "https://catbox.moe/user/api.php".into(),
            file_field: "fileToUpload".into(),
            auth_header: String::new(),
            url_json_path: String::new(),
            extra_fields: "reqtype=fileupload".into(),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.endpoint.trim().is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub output_dir: String,
    pub ffmpeg_path: String,
    pub source: Source,
    pub buffer_enabled: bool,
    pub buffer_seconds: u32,
    pub hotkey: String,
    pub profile: String,
    /// Altura de salida; 0 = nativa.
    pub resolution: u32,
    pub fps: u32,
    /// "mp4_h264" | "mp4_hevc" | "webm_vp9"
    pub format: String,
    /// "high" | "medium" | "low"
    pub quality: String,
    /// Límite de tamaño al guardar (MB); 0 = sin límite.
    pub target_mb: f64,
    pub system_audio: AudioSource,
    pub mic: AudioSource,
    pub discord_limit_mb: f64,
    pub uploader: Uploader,
    /// Al guardar: si cabe en Discord copia el archivo; si no, lo sube (enlace público) y copia el enlace.
    pub auto_share: bool,
    /// "es" | "en"; vacío = el de Windows.
    pub language: String,
    /// De un juego, grabar solo su ventana: lo demás que haya en la pantalla no sale.
    pub game_window_only: bool,
    /// Buscar versiones nuevas al abrir.
    pub check_updates: bool,
    pub hotkeys: BTreeMap<String, String>,
    /// Segundos que se siguen grabando tras pulsar la tecla de guardar.
    pub post_seconds: u32,
    /// Guarda mezcla + juego + micro en tres pistas para poder cambiar el volumen después.
    pub separate_tracks: bool,
    pub app_audio: AppAudio,
    pub auto_game: bool,
    pub games: Vec<Game>,
    pub notify_sound: bool,
    pub notify_overlay: bool,
    pub close_to_tray: bool,
    pub start_with_windows: bool,
    /// Espacio máximo de la biblioteca en GB; 0 = sin límite.
    pub max_gb: f64,
    /// Nombres de los canales de Discord; sus direcciones están en el Administrador de credenciales.
    pub webhooks: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_dir: String::new(),
            ffmpeg_path: String::new(),
            source: Source::default(),
            buffer_enabled: false,
            buffer_seconds: 30,
            hotkey: "Alt+F9".into(),
            profile: "balanced".into(),
            resolution: 1080,
            fps: 60,
            format: "mp4_h264".into(),
            quality: "medium".into(),
            target_mb: 0.0,
            system_audio: AudioSource::default(),
            mic: AudioSource { muted: true, ..AudioSource::default() },
            discord_limit_mb: 10.0,
            uploader: Uploader::catbox(),
            auto_share: false,
            language: String::new(),
            game_window_only: true,
            check_updates: true,
            hotkeys: default_hotkeys(),
            post_seconds: 0,
            separate_tracks: true,
            app_audio: AppAudio::default(),
            auto_game: true,
            games: Vec::new(),
            notify_sound: true,
            notify_overlay: true,
            close_to_tray: true,
            start_with_windows: false,
            max_gb: 0.0,
            webhooks: Vec::new(),
        }
    }
}

impl Settings {
    /// Los ajustes guardados y, si el archivo estaba dañado, `true`.
    pub fn load(path: &Path, default_output: PathBuf) -> (Self, bool) {
        let (mut s, damaged) = match store::load::<Settings>(path) {
            store::Found::Ok(s) => (s.unwrap_or_default(), false),
            store::Found::Recovered(s) => (s, true),
            store::Found::Lost => (Settings::default(), true),
        };
        if s.output_dir.trim().is_empty() {
            s.output_dir = default_output.to_string_lossy().into_owned();
        }
        s.sanitize();
        (s, damaged)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        store::save(path, &serde_json::to_string_pretty(self).map_err(|e| e.to_string())?)
    }

    /// Valores dentro de rangos razonables, venga lo que venga del JSON o de la UI.
    pub fn sanitize(&mut self) {
        self.buffer_seconds = self.buffer_seconds.clamp(5, 600);
        self.fps = self.fps.clamp(15, 144);
        if !["mp4_h264", "mp4_hevc", "webm_vp9"].contains(&self.format.as_str()) {
            self.format = "mp4_h264".into();
        }
        if !["high", "medium", "low"].contains(&self.quality.as_str()) {
            self.quality = "medium".into();
        }
        if !["", "es", "en"].contains(&self.language.as_str()) {
            self.language.clear();
        }
        self.target_mb = self.target_mb.clamp(0.0, 100_000.0);
        self.discord_limit_mb = self.discord_limit_mb.clamp(1.0, 100_000.0);
        for a in [&mut self.system_audio, &mut self.mic] {
            a.volume = a.volume.clamp(0.0, 2.0);
        }
        self.post_seconds = self.post_seconds.min(30);
        self.max_gb = self.max_gb.clamp(0.0, 100_000.0);
        if !["all", "only", "except"].contains(&self.app_audio.mode.as_str()) {
            self.app_audio.mode = "all".into();
        }
        self.app_audio.apps.iter_mut().for_each(|a| *a = a.to_lowercase());
        for (action, key) in default_hotkeys() {
            self.hotkeys.entry(action).or_insert(key);
        }
        self.hotkeys.retain(|a, _| HOTKEY_ACTIONS.iter().any(|(k, _)| k == a));
        self.games.retain(|g| !g.exe.trim().is_empty());
        for g in &mut self.games {
            g.exe = g.exe.trim().to_lowercase();
            g.buffer_seconds = g.buffer_seconds.clamp(5, 600);
            g.fps = g.fps.clamp(15, 144);
            g.system_volume = g.system_volume.clamp(0.0, 2.0);
            g.mic_volume = g.mic_volume.clamp(0.0, 2.0);
            if !["high", "medium", "low"].contains(&g.quality.as_str()) {
                g.quality = "medium".into();
            }
        }
    }

    /// Ajustes con los valores propios del juego `exe` aplicados encima (si los tiene).
    pub fn for_game(&self, exe: &str) -> Self {
        let mut s = self.clone();
        if let Some(g) = self.games.iter().find(|g| g.exe == exe && g.custom) {
            s.buffer_seconds = g.buffer_seconds;
            s.resolution = g.resolution;
            s.fps = g.fps;
            s.quality = g.quality.clone();
            s.system_audio.volume = g.system_volume;
            s.mic.volume = g.mic_volume;
        }
        s
    }

    /// Duraciones de las teclas «guardar N segundos» que tienen combinación.
    pub fn save_lengths(&self) -> impl Iterator<Item = u32> + '_ {
        self.hotkeys.iter().filter(|(_, k)| !k.is_empty()).filter_map(|(a, _)| a.strip_prefix("save:")?.parse().ok())
    }

    /// Segundos que debe conservar el búfer para atender cualquier tecla de guardar.
    pub fn retain_seconds(&self) -> u32 {
        self.save_lengths().chain([self.buffer_seconds]).max().unwrap_or(30) + self.post_seconds
    }

    /// La captura ya tiene el formato final: el clip se guarda copiándola, sin recomprimir.
    pub fn instant_save(&self) -> bool {
        self.format == "mp4_h264" && self.target_mb == 0.0
    }

    /// Calidad de la captura: la final si no se va a recomprimir; si se va a recomprimir, la mejor.
    pub fn live_quality(&self) -> &str {
        if self.instant_save() { &self.quality } else { "high" }
    }

    /// Lo que obliga a reiniciar la captura en curso si cambia.
    /// (Las apps que suenan no están aquí: se cambian en vivo.)
    pub fn capture_key(&self) -> (Source, u32, u32, String, String, String, String) {
        (
            self.source.clone(),
            self.resolution,
            self.fps,
            self.live_quality().to_string(),
            self.ffmpeg_path.clone(),
            self.system_audio.device.clone(),
            self.mic.device.clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_profile_overrides_only_when_custom() {
        let mut s = Settings { games: vec![Game { exe: "g.exe".into(), custom: true, fps: 30, buffer_seconds: 60, ..Game::default() }], ..Settings::default() };
        assert_eq!((s.for_game("g.exe").fps, s.for_game("g.exe").buffer_seconds), (30, 60));
        assert_eq!(s.for_game("otro.exe").fps, 60);
        s.games[0].custom = false;
        assert_eq!(s.for_game("g.exe").fps, 60);
    }

    #[test]
    fn sharing_is_opt_in_and_live_quality_follows_the_format() {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        assert!(!s.auto_share);
        assert_eq!((s.instant_save(), s.live_quality()), (true, "medium"));
        s.target_mb = 10.0; // se recomprimirá: la captura, a la mejor calidad
        assert_eq!((s.instant_save(), s.live_quality()), (false, "high"));
    }

    #[test]
    fn old_settings_get_new_fields_and_buffer_covers_longest_key() {
        let mut s: Settings = serde_json::from_str(r#"{"hotkey":"Alt+F9","hotkeys":{"save:120":"Alt+F6","raro":"X"}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.hotkeys["record"], "Alt+F10");
        assert!(!s.hotkeys.contains_key("raro"));
        s.post_seconds = 10;
        assert_eq!(s.retain_seconds(), 130);
    }
}
