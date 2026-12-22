//! Detección de juegos: mira la ventana en primer plano y decide si es un juego por dónde está instalado
//! o porque el usuario lo añadió a la lista.
use crate::settings::Game;
use std::path::{Path, PathBuf};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, WAIT_TIMEOUT};
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId};

pub struct Found {
    pub hwnd: HWND,
    pub pid: u32,
    pub exe: String,
    pub name: String,
}

/// Carpetas donde las tiendas instalan juegos; lo siguiente en la ruta es la carpeta del juego.
const STORES: [&str; 13] =
    ["\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\xboxgames\\", "\\gog galaxy\\games\\", "\\gog games\\", "\\ea games\\", "\\ubisoft game launcher\\games\\",
     "\\rockstar games\\", "\\amazon games\\library\\", "\\itch\\apps\\", "\\hoyoplay\\games\\", "\\battlestate games\\"];
/// Juegos que se instalan en cualquier carpeta (los de Battle.net, sobre todo).
const KNOWN: [(&str, &str); 14] = [
    ("overwatch.exe", "Overwatch 2"), ("wow.exe", "World of Warcraft"), ("wowclassic.exe", "World of Warcraft Classic"),
    ("diablo iv.exe", "Diablo IV"), ("diablo iii64.exe", "Diablo III"), ("d2r.exe", "Diablo II: Resurrected"),
    ("hearthstone.exe", "Hearthstone"), ("sc2_x64.exe", "StarCraft II"), ("warcraft iii.exe", "Warcraft III"),
    ("heroesofthestorm_x64.exe", "Heroes of the Storm"), ("cod.exe", "Call of Duty"),
    ("osu!.exe", "osu!"), ("genshinimpact.exe", "Genshin Impact"), ("escapefromtarkov.exe", "Escape from Tarkov"),
];
/// Programas que viven en esas carpetas y no son juegos.
const NOT_GAMES: [&str; 12] =
    ["launcher", "crash", "setup", "unins", "webhelper", "wallpaper", "riotclient", "easyanticheat", "overlay", "blender", "robloxstudio", "redist"];

pub fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

pub fn window_exe(hwnd: HWND) -> Option<(u32, PathBuf)> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some((pid, PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))))
    }
}

/// Nombre del juego si la ruta o el título lo delatan.
pub fn recognize(path: &str, title: &str) -> Option<String> {
    let p = path.to_lowercase();
    let exe = p.rsplit('\\').next().unwrap_or("");
    if exe == "javaw.exe" || exe == "java.exe" {
        return title.starts_with("Minecraft").then(|| "Minecraft".into());
    }
    if NOT_GAMES.iter().any(|n| exe.contains(n)) {
        return None;
    }
    if exe == "robloxplayerbeta.exe" {
        return Some("Roblox".into());
    }
    if exe == "minecraft.windows.exe" {
        return Some("Minecraft".into());
    }
    if let Some((_, name)) = KNOWN.iter().find(|(e, _)| *e == exe) {
        return Some(name.to_string());
    }
    let at = STORES.iter().find_map(|s| p.find(s).map(|i| i + s.len()))?;
    let folder = path.get(at..)?.split('\\').next().unwrap_or("");
    Some(tidy_title(title).unwrap_or_else(|| folder.to_string()))
}

fn tidy_title(title: &str) -> Option<String> {
    // «Rocket League (64-bit, DX11, Cooked)» → «Rocket League»
    let title = title.split(" (").next().unwrap_or("").trim();
    (!title.is_empty() && title.len() <= 50).then(|| title.to_string())
}

/// Los programas que Windows (la barra de juegos) ya tiene por juegos. Cubre los que no vienen de una tienda conocida.
fn windows_says_game(path: &str) -> bool {
    const CHILDREN: PCWSTR = w!("System\\GameConfigStore\\Children");
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, CHILDREN, None, KEY_READ, &mut root).is_err() {
            return false;
        }
        let (mut i, mut found) = (0, false);
        loop {
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            let mut exe = [0u16; 1024];
            let mut bytes = size_of_val(&exe) as u32;
            if RegGetValueW(root, PCWSTR(name.as_ptr()), w!("MatchedExeFullPath"), RRF_RT_REG_SZ, None, Some(exe.as_mut_ptr() as *mut _), Some(&mut bytes)).is_ok() {
                let len = exe.iter().position(|&c| c == 0).unwrap_or(0);
                found = String::from_utf16_lossy(&exe[..len]).eq_ignore_ascii_case(path);
                if found {
                    break;
                }
            }
            i += 1;
        }
        let _ = RegCloseKey(root);
        found
    }
}

/// `recognize` y, si no basta, lo que diga Windows.
fn identify(path: &str, title: &str) -> Option<String> {
    let exe = path.rsplit('\\').next().unwrap_or("").to_lowercase();
    let skip = exe.starts_with("java") || NOT_GAMES.iter().any(|n| exe.contains(n));
    recognize(path, title).or_else(|| (!skip && windows_says_game(path)).then(|| tidy_title(title).unwrap_or_else(|| exe.trim_end_matches(".exe").to_string())))
}

/// El juego en primer plano, si lo hay y no está desactivado en la lista.
pub fn detect(games: &[Game]) -> Option<Found> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }
    let (pid, path) = window_exe(hwnd)?;
    if pid == std::process::id() {
        return None;
    }
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
    let title = String::from_utf16_lossy(&buf[..n]);
    let exe = file_name(&path);
    let auto = identify(&path.to_string_lossy(), &title);
    let name = match games.iter().find(|g| g.exe == exe) {
        Some(g) if !g.enabled => return None,
        Some(_) if exe.starts_with("java") && auto.is_none() => return None, // otra app Java, no Minecraft
        Some(g) => g.name.clone(),
        None => auto?,
    };
    Some(Found { hwnd, pid, exe, name })
}

pub fn alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return false };
        let r = WaitForSingleObject(h, 0);
        let _ = CloseHandle(h);
        r == WAIT_TIMEOUT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_games_and_skips_launchers() {
        let r = |p: &str, t: &str| recognize(p, t);
        assert_eq!(r(r"D:\Steam\steamapps\common\Hades II\Hades2.exe", "Hades II"), Some("Hades II".into()));
        assert_eq!(r(r"C:\Program Files\Epic Games\rocketleague\Binaries\Win64\RocketLeague.exe", "Rocket League (64-bit, DX11, Cooked)"), Some("Rocket League".into()));
        assert_eq!(r(r"D:\SteamLibrary\steamapps\common\Portal 2\portal2.exe", ""), Some("Portal 2".into()));
        assert_eq!(r(r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe", "Epic"), None);
        assert_eq!(r(r"C:\Users\x\AppData\Local\Roblox\Versions\v1\RobloxPlayerBeta.exe", "Roblox"), Some("Roblox".into()));
        assert_eq!(r(r"C:\x\RobloxStudioBeta.exe", "Roblox Studio"), None);
        assert_eq!(r(r"C:\java\bin\javaw.exe", "Minecraft 1.21"), Some("Minecraft".into()));
        assert_eq!(r(r"C:\java\bin\javaw.exe", "Otra app"), None);
        assert_eq!(r(r"C:\Program Files (x86)\Overwatch\_retail_\Overwatch.exe", "Overwatch"), Some("Overwatch 2".into()));
        assert_eq!(r(r"D:\Juegos\World of Warcraft\_retail_\Wow.exe", "World of Warcraft"), Some("World of Warcraft".into()));
        assert_eq!(r(r"C:\Program Files\Rockstar Games\Grand Theft Auto V\GTA5.exe", ""), Some("Grand Theft Auto V".into()));
        assert_eq!(r(r"C:\Windows\notepad.exe", "Bloc de notas"), None);
    }
}
