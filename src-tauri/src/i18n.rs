//! Idioma de los mensajes: `t!("español", "english", argumentos…)` da un String en el idioma elegido.
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn en() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// "es", "en" o vacío (el de Windows).
pub fn set(lang: &str) {
    const SPANISH: u16 = 0x0A;
    let en = match lang {
        "es" => false,
        "en" => true,
        _ => (unsafe { GetUserDefaultUILanguage() } & 0x3FF) != SPANISH,
    };
    ENGLISH.store(en, Ordering::Relaxed);
}

/// Un decimal, con coma en español.
pub fn decimal(v: f64) -> String {
    let s = format!("{v:.1}");
    if en() { s } else { s.replace('.', ",") }
}

#[macro_export]
macro_rules! t {
    ($es:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if $crate::i18n::en() { format!($en $(, $a)*) } else { format!($es $(, $a)*) }
    };
}
