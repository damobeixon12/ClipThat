//! Guardado de JSON a prueba de cortes de luz: se escribe aparte, se cambia de golpe y queda una copia anterior.
use crate::t;
use serde::de::{DeserializeOwned, IgnoredAny};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn backup(path: &Path) -> PathBuf {
    path.with_extension("bak.json")
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn save(path: &Path, text: &str) -> Result<(), String> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        // Un archivo ya dañado no debe pisar la copia buena.
        if read::<IgnoredAny>(path).is_some() {
            std::fs::copy(path, backup(path))?;
        }
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| t!("No se pudo guardar {}: {e}", "Couldn't save {}: {e}", path.display()))
}

#[derive(PartialEq, Debug)]
pub enum Found<T> {
    /// Leído, o no existía todavía.
    Ok(Option<T>),
    /// Estaba dañado y se recuperó la copia anterior.
    Recovered(T),
    /// Dañado y sin copia que valga.
    Lost,
}

pub fn load<T: DeserializeOwned>(path: &Path) -> Found<T> {
    if let Some(v) = read(path) {
        return Found::Ok(Some(v));
    }
    let existed = path.exists() || backup(path).exists();
    match read(&backup(path)) {
        Some(v) => Found::Recovered(v),
        None if existed => Found::Lost,
        None => Found::Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_file_falls_back_to_the_previous_copy() {
        let dir = std::env::temp_dir().join(format!("clipthat_test_store_{}", std::process::id()));
        let f = dir.join("a.json");
        assert_eq!(load::<Vec<u32>>(&f), Found::Ok(None));
        save(&f, "[1]").unwrap();
        save(&f, "[2]").unwrap();
        assert_eq!(load(&f), Found::Ok(Some(vec![2])));
        std::fs::write(&f, "[2").unwrap(); // corte a media escritura
        assert_eq!(load(&f), Found::Recovered(vec![1]));
        save(&f, "[3]").unwrap(); // lo dañado no pisa la copia buena
        std::fs::write(&f, "").unwrap();
        assert_eq!(load(&f), Found::Recovered(vec![1]));
        std::fs::write(dir.join("a.bak.json"), "x").unwrap();
        assert_eq!(load::<Vec<u32>>(&f), Found::Lost);
        let _ = std::fs::remove_dir_all(dir);
    }
}
