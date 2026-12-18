use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use std::process::Command;

use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ,
};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

const DLL_BYTES: &[u8] = include_bytes!("../../target/release/psd_thumbnail_provider.dll");

const CLSID: &str = "{7e4d3a91-5c2b-4f8e-9a10-3c6d8e2f1b47}";
const THUMB_HANDLER_IID: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";
const EXTENSIONS: &[&str] = &[
    ".psd", ".psb", ".ai", ".pdf", ".svg", ".svgz", ".jpeg", ".tga", ".hdr", ".qoi", ".webp",
];
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FastThumbnails";
const FOLDER_TYPES: &[&str] = &[
    "{5c4f28b5-f869-4e84-8e60-f11db97c5cc7}", // Generic
    "{b3690e58-e961-423b-b687-386ebfd83239}", // Pictures
    "{7d49d726-3c21-4f05-99aa-fdc2c9474656}", // Documents
    "{885a186e-a440-4ada-812b-db871b942259}", // Downloads
];

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_set_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let res = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()), &mut hkey) };
    if res.is_err() {
        return Err(format!("RegCreateKeyW({subkey}): {res:?}"));
    }

    let val_w = to_wide(value);
    let val_bytes = unsafe {
        std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2)
    };
    let name_w = name.map(to_wide);
    let name_ptr = match &name_w {
        Some(w) => PCWSTR(w.as_ptr()),
        None => PCWSTR::null(),
    };

    let set_res = unsafe { RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(val_bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_res.is_err() {
        return Err(format!("RegSetValueExW({subkey}): {set_res:?}"));
    }
    Ok(())
}

fn reg_set_dword(subkey: &str, name: &str, value: u32) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let res = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()), &mut hkey) };
    if res.is_err() {
        return Err(format!("RegCreateKeyW({subkey}): {res:?}"));
    }
    let name_w = to_wide(name);
    let bytes = value.to_le_bytes();
    let set_res = unsafe { RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_res.is_err() {
        return Err(format!("RegSetValueExW({subkey}): {set_res:?}"));
    }
    Ok(())
}

fn reg_get_sz(subkey: &str, name: &str) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if res.is_err() {
        return None;
    }
    let name_w = to_wide(name);
    let mut buf = [0u16; 260];
    let mut byte_len = (buf.len() * 2) as u32;
    let qres = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name_w.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if qres.is_err() || byte_len < 2 {
        return None;
    }
    let len = (byte_len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn reg_delete_tree(subkey: &str) {
    let subkey_w = to_wide(subkey);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
    }
}

fn install_dir() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    base.join("FastThumbnails")
}

fn notify_shell() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

fn do_install() -> Result<(), String> {
    let dir = install_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Impossible de créer {}: {e}", dir.display()))?;

    let dll_path = dir.join("psd_thumbnail_provider.dll");
    fs::write(&dll_path, DLL_BYTES)
        .map_err(|e| format!("Impossible d'écrire la DLL (fermez l'Explorateur si elle est verrouillée) : {e}"))?;

    let uninstaller_path = dir.join("FastThumbnails-Uninstall.exe");
    if let Ok(current_exe) = env::current_exe() {
        if current_exe != uninstaller_path {
            let _ = fs::copy(&current_exe, &uninstaller_path);
        }
    }

    let clsid_key = format!(r"Software\Classes\CLSID\{CLSID}");
    let inproc_key = format!(r"{clsid_key}\InprocServer32");
    reg_set_sz(&clsid_key, None, "FastThumbnails Provider (Rust)")?;
    reg_set_dword(&clsid_key, "DisableProcessIsolation", 1)?;
    reg_set_sz(&inproc_key, None, &dll_path.to_string_lossy())?;
    reg_set_sz(&inproc_key, Some("ThreadingModel"), "Both")?;

    // Autoriser AppContainer (ALL APPLICATION PACKAGES) à lire la DLL
    let _ = Command::new("icacls")
        .args([&dir.to_string_lossy().to_string(), "/grant", "*S-1-15-2-1:(OI)(CI)(RX)", "/Q"])
        .output();

    for ext in EXTENSIONS {
        let shellex_key = format!(r"Software\Classes\{ext}\ShellEx\{THUMB_HANDLER_IID}");
        reg_set_sz(&shellex_key, None, CLSID)?;

        let uc_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice");
        if let Some(prog_id) = reg_get_sz(&uc_key, "ProgId") {
            if !prog_id.is_empty() {
                let prog_shellex = format!(r"Software\Classes\{prog_id}\ShellEx\{THUMB_HANDLER_IID}");
                let _ = reg_set_sz(&prog_shellex, None, CLSID);
            }
        }
    }

    // Entrée dans Paramètres Windows -> Applications installées
    reg_set_sz(UNINSTALL_KEY, Some("DisplayName"), "FastThumbnails (PSD, AI, SVG, TGA, HDR, QOI)")?;
    reg_set_sz(UNINSTALL_KEY, Some("Publisher"), "Mael (Rust)")?;
    reg_set_sz(UNINSTALL_KEY, Some("DisplayVersion"), env!("CARGO_PKG_VERSION"))?;
    reg_set_sz(UNINSTALL_KEY, Some("InstallLocation"), &dir.to_string_lossy())?;
    let uninstall_cmd = format!("\"{}\" --uninstall", uninstaller_path.display());
    reg_set_sz(UNINSTALL_KEY, Some("UninstallString"), &uninstall_cmd)?;

    notify_shell();

    println!("==========================================");
    println!("  FastThumbnails installe avec succes !");
    println!("==========================================");
    println!("Dossier  : {}", dir.display());
    println!("Formats  : {}", EXTENSIONS.join(", "));
    println!();
    println!("Si une icone reste en cache dans l'Explorateur, appuie sur F5.");
    Ok(())
}

fn set_default_large_icons() -> Result<(), String> {
    for ft in FOLDER_TYPES {
        let key = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\{ft}\TopViews\{{00000000-0000-0000-0000-000000000000}}"
        );
        reg_set_dword(&key, "LogicalViewMode", 3)?;
        reg_set_dword(&key, "IconSize", 96)?;
    }

    // Réinitialiser l'historique des vues de dossiers pour appliquer immédiatement
    reg_delete_tree(r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\Bags");

    // Redémarrer l'Explorateur pour appliquer les nouvelles vues par défaut
    let _ = Command::new("taskkill").args(["/F", "/IM", "explorer.exe"]).output();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let _ = Command::new(r"C:\Windows\explorer.exe").spawn();
    Ok(())
}

fn do_uninstall() {
    for ext in EXTENSIONS {
        let shellex_key = format!(r"Software\Classes\{ext}\ShellEx\{THUMB_HANDLER_IID}");
        reg_delete_tree(&shellex_key);
        let uc_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice");
        if let Some(prog_id) = reg_get_sz(&uc_key, "ProgId") {
            if !prog_id.is_empty() {
                let prog_shellex = format!(r"Software\Classes\{prog_id}\ShellEx\{THUMB_HANDLER_IID}");
                reg_delete_tree(&prog_shellex);
            }
        }
    }
    for ft in FOLDER_TYPES {
        let key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\{ft}");
        reg_delete_tree(&key);
    }
    reg_delete_tree(&format!(r"Software\Classes\CLSID\{CLSID}"));
    reg_delete_tree(UNINSTALL_KEY);
    notify_shell();

    let dir = install_dir();
    if Path::new(&dir).exists() {
        let _ = fs::remove_file(dir.join("psd_thumbnail_provider.dll"));
    }

    println!("FastThumbnails desinstalle proprement.");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let uninstall = args.iter().any(|a| a == "--uninstall" || a == "-u");
    let quiet = args.iter().any(|a| a == "--quiet" || a == "-q");
    let large_icons_flag = args.iter().any(|a| a == "--large-icons");

    if uninstall {
        do_uninstall();
    } else if let Err(e) = do_install() {
        eprintln!("Erreur : {e}");
        if !quiet {
            println!("\nAppuie sur Entree pour fermer...");
            let mut buf = String::new();
            let _ = std::io::stdin().read_line(&mut buf);
        }
        std::process::exit(1);
    } else {
        let apply_large = if large_icons_flag {
            true
        } else if !quiet {
            print!("\nMettre \"Grandes icones\" par defaut dans l'Explorateur (reinitialise les vues de dossiers) ? [o/N] : ");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let mut ans = String::new();
            let _ = std::io::stdin().read_line(&mut ans);
            let a = ans.trim().to_lowercase();
            a == "o" || a == "oui" || a == "y" || a == "yes"
        } else {
            false
        };

        if apply_large {
            match set_default_large_icons() {
                Ok(()) => println!("Vue \"Grandes icones\" appliquee par defaut !"),
                Err(e) => eprintln!("Impossible d'appliquer Grandes icones : {e}"),
            }
        }
    }

    if !quiet {
        println!("\nAppuie sur Entree pour fermer...");
        let mut buf = String::new();
        let _ = std::io::stdin().read_line(&mut buf);
    }
}
