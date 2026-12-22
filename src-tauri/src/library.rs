//! Biblioteca: lista de clips y capturas de la carpeta de salida, datos propios (juego, favorito, marcas),
//! miniaturas en caché, límite de espacio y operaciones de archivo.
use crate::t;
use crate::ffmpeg::{Ffmpeg, Probe};
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

const EXTS: [&str; 4] = ["mp4", "webm", "mkv", "png"];

fn is_image(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

/// Lo que ClipThat sabe de un clip y no cabe en el propio archivo.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Meta {
    pub favorite: bool,
    pub game: String,
    /// Segundos dentro del clip.
    pub markers: Vec<f64>,
}

/// Datos por clip, guardados en un JSON. La clave es la ruta del archivo.
pub struct MetaStore {
    path: PathBuf,
    map: Mutex<HashMap<String, Meta>>,
}

impl MetaStore {
    /// Los datos guardados y `true` si se perdieron (archivo dañado y sin copia).
    pub fn load(path: PathBuf) -> (Self, bool) {
        let (map, lost) = match store::load(&path) {
            store::Found::Ok(m) => (m.unwrap_or_default(), false),
            store::Found::Recovered(m) => (m, false),
            store::Found::Lost => (HashMap::new(), true),
        };
        (Self { path, map: Mutex::new(map) }, lost)
    }
    fn key(p: &Path) -> String {
        let s = p.to_string_lossy().to_lowercase();
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    }
    pub fn get(&self, p: &Path) -> Option<Meta> {
        self.map.lock().unwrap().get(&Self::key(p)).cloned()
    }
    pub fn set(&self, p: &Path, m: Meta) -> Result<(), String> {
        let mut map = self.map.lock().unwrap();
        map.insert(Self::key(p), m);
        let text = serde_json::to_string_pretty(&*map).map_err(|e| e.to_string())?;
        store::save(&self.path, &text)
    }
}

/// Clips que sobran para bajar de `max_gb`, del más viejo al más nuevo. Nunca favoritos, capturas,
/// el clip `keep` ni vídeos que no haya creado ClipThat (la carpeta puede tener otros).
pub fn excess(clips: &[Clip], max_gb: f64, keep: Option<&Path>, meta: &MetaStore) -> Vec<PathBuf> {
    if max_gb <= 0.0 {
        return Vec::new();
    }
    let limit = max_gb * 1024.0 * 1024.0 * 1024.0;
    let mut total: f64 = clips.iter().map(|c| c.size as f64).sum();
    let ours = |c: &Clip| c.name.starts_with("ClipThat ") || c.name.starts_with("ClipForge ") || meta.get(&c.path).is_some();
    let mut old: Vec<&Clip> = clips.iter().filter(|c| !c.favorite && !c.image && Some(c.path.as_path()) != keep && ours(c)).collect();
    old.sort_by_key(|c| c.modified);
    let mut out = Vec::new();
    for c in old {
        if total <= limit {
            break;
        }
        total -= c.size as f64;
        out.push(c.path.clone());
    }
    out
}

#[derive(Serialize, Clone, Debug)]
pub struct Clip {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// Segundos desde 1970.
    pub modified: u64,
    pub duration: f64,
    pub thumb: Option<PathBuf>,
    pub image: bool,
    pub width: u32,
    pub height: u32,
    /// Pistas de audio: con 3 se puede cambiar el volumen del juego y del micro por separado.
    pub audio: u32,
    pub favorite: bool,
    pub game: String,
    pub markers: Vec<f64>,
}

/// Lee la carpeta; las miniaturas/duraciones se calculan una vez y se guardan en `cache`.
pub fn list(dir: &Path, cache: &Path, ff: Option<&Ffmpeg>, meta_store: &MetaStore) -> Vec<Clip> {
    let _ = std::fs::create_dir_all(cache);
    let mut clips: Vec<Clip> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let ext = path.extension()?.to_string_lossy().to_lowercase();
            if !EXTS.contains(&ext.as_str()) {
                return None;
            }
            let meta = e.metadata().ok()?;
            let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            let mut h = DefaultHasher::new();
            (&path, meta.len(), modified).hash(&mut h);
            let key = format!("{:016x}", h.finish());
            let thumb = cache.join(format!("{key}.jpg"));
            let info_file = cache.join(format!("{key}.json"));
            let mut info: Option<Probe> = std::fs::read_to_string(&info_file).ok().and_then(|t| serde_json::from_str(&t).ok());
            if let (None, Some(ff)) = (&info, ff) {
                if let Ok(p) = ff.probe(&path) {
                    let _ = std::fs::write(&info_file, serde_json::to_string(&p).unwrap_or_default());
                    info = Some(p);
                }
            }
            let info = info.unwrap_or_default();
            let image = is_image(&path);
            let duration = if image { 0.0 } else { info.duration };
            if !thumb.exists() {
                if let Some(ff) = ff {
                    let at = format!("{:.2}", (duration * 0.3).min(3.0));
                    let _ = ff.run(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &at, "-i", &path.to_string_lossy(),
                        "-frames:v", "1", "-vf", "scale=480:-2", "-q:v", "5", &thumb.to_string_lossy()].map(String::from));
                }
            }
            let m = meta_store.get(&path).unwrap_or_default();
            Some(Clip {
                name: path.file_stem()?.to_string_lossy().into_owned(),
                thumb: thumb.exists().then_some(thumb),
                path,
                size: meta.len(),
                modified,
                duration,
                image,
                width: info.width,
                height: info.height,
                audio: info.audio,
                favorite: m.favorite,
                game: m.game,
                markers: m.markers,
            })
        })
        .collect();
    clips.sort_by(|a, b| b.modified.cmp(&a.modified));
    clips
}

/// Comprueba que la ruta que llega de la interfaz es un clip de la biblioteca y no otro archivo.
pub fn ensure_in_library(dir: &Path, path: &Path) -> Result<PathBuf, String> {
    let p = path.canonicalize().map_err(|_| t!("El clip ya no existe.", "The clip no longer exists."))?;
    let d = dir.canonicalize().map_err(|_| t!("La carpeta de clips no existe.", "The clips folder doesn't exist."))?;
    let ext_ok = p.extension().map(|e| EXTS.contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false);
    if p.parent() == Some(d.as_path()) && ext_ok {
        Ok(p)
    } else {
        Err(t!("Ese archivo no pertenece a la biblioteca.", "That file isn't in the library."))
    }
}

pub fn valid_name(name: &str) -> Result<String, String> {
    let n = name.trim().trim_end_matches('.');
    if n.is_empty() {
        return Err(t!("Escribe un nombre.", "Enter a name."));
    }
    if n.chars().any(|c| "<>:\"/\\|?*".contains(c) || c.is_control()) {
        return Err(t!("El nombre no puede contener < > : \" / \\ | ? *", "The name can't contain < > : \" / \\ | ? *"));
    }
    if n.len() > 180 {
        return Err(t!("El nombre es demasiado largo.", "The name is too long."));
    }
    Ok(n.to_string())
}

pub fn rename(dir: &Path, path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let p = ensure_in_library(dir, path)?;
    let name = valid_name(new_name)?;
    let ext = p.extension().unwrap_or_default().to_string_lossy().into_owned();
    let to = p.with_file_name(format!("{name}.{ext}"));
    if to.exists() {
        return Err(t!("Ya hay un clip con ese nombre.", "There's already a clip with that name."));
    }
    std::fs::rename(&p, &to).map_err(|e| t!("No se pudo renombrar: {e}", "Couldn't rename it: {e}"))?;
    Ok(to)
}

/// Envía a la Papelera de reciclaje (recuperable), no borra definitivamente.
pub fn delete(dir: &Path, path: &Path) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    let p = ensure_in_library(dir, path)?;
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s); // SHFileOperation no acepta rutas \\?\
    let from: Vec<u16> = s.encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r == 0 && !op.fAnyOperationsAborted.as_bool() { Ok(()) } else { Err(t!("Windows no pudo mover el clip a la papelera (código {r}).", "Windows couldn't move the clip to the Recycle Bin (code {r}).")) }
}

/// Bytes libres en el disco de `dir`.
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(windows::core::PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Ruta libre con el nombre dado (añade " (2)", " (3)"... si existe). Sin extensión.
pub fn unique_stem(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 { base.to_string() } else { format!("{base} ({n})") };
        if !dir.join(format!("{name}.{ext}")).exists() {
            return dir.join(name);
        }
        n += 1;
    }
}

/// "ClipThat 2026-12-14 23-05-12" con la hora local de Windows.
pub fn timestamp_name() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("ClipThat {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_validated() {
        assert_eq!(valid_name("  Mi jugada. ").unwrap(), "Mi jugada");
        assert!(valid_name("../x").is_err());
        assert!(valid_name("a:b").is_err());
        assert!(valid_name("   ").is_err());
    }

    #[test]
    fn cleanup_spares_favorites_images_and_foreign_files() {
        let file = std::env::temp_dir().join("clipthat_test_meta.json");
        let _ = std::fs::remove_file(&file);
        let (meta, _) = MetaStore::load(file.clone());
        let gb = 1u64 << 30;
        let clip = |name: &str, modified: u64, favorite: bool| Clip {
            path: PathBuf::from(format!("C:\\v\\{name}.mp4")), name: name.into(), size: gb, modified, duration: 1.0, thumb: None,
            image: name.contains("captura"), width: 0, height: 0, audio: 1, favorite, game: String::new(), markers: vec![],
        };
        let clips = [clip("ClipThat a", 1, true), clip("Vacaciones", 2, false), clip("ClipThat b", 3, false), clip("ClipThat captura", 4, false), clip("Mi jugada", 5, false), clip("ClipThat c", 6, false)];
        meta.set(&clips[4].path, Meta::default()).unwrap();
        let names = |gb: f64, keep: Option<&Path>| excess(&clips, gb, keep, &meta).iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert!(names(0.0, None).is_empty() && names(6.0, None).is_empty());
        assert_eq!(names(5.0, None), ["ClipThat b"]);
        assert_eq!(names(1.0, Some(&clips[5].path)), ["ClipThat b", "Mi jugada"]);
        // La ruta larga de Windows y las mayúsculas apuntan al mismo clip, también tras recargar.
        meta.set(Path::new(r"\\?\C:\V\Uno.mp4"), Meta { favorite: true, ..Meta::default() }).unwrap();
        assert!(MetaStore::load(file).0.get(Path::new(r"c:\v\uno.mp4")).unwrap().favorite);
    }

    #[test]
    fn library_rejects_outside_paths() {
        let dir = std::env::temp_dir().join("clipthat_test_lib");
        std::fs::create_dir_all(&dir).unwrap();
        let inside = dir.join("a.mp4");
        std::fs::write(&inside, b"x").unwrap();
        assert!(ensure_in_library(&dir, &inside).is_ok());
        let other = std::env::temp_dir().join("clipthat_test_other.mp4");
        std::fs::write(&other, b"x").unwrap();
        assert!(ensure_in_library(&dir, &other).is_err());
        let txt = dir.join("b.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(ensure_in_library(&dir, &txt).is_err());
    }
}
