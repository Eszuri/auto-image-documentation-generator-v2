use crate::image_item::SUPPORTED_EXTENSIONS;

const KEY_NAME: &str = "DokumentasiGambarAutoGenerator";
const MENU_TITLE: &str = "📄 Buat Dokumentasi DOCX";

#[cfg(windows)]
pub fn is_registered() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let subkey = format!(
        r"Software\Classes\SystemFileAssociations\.png\shell\{}",
        KEY_NAME
    );
    hkcu.open_subkey(subkey).is_ok()
}

#[cfg(not(windows))]
pub fn is_registered() -> bool {
    false
}

#[cfg(windows)]
pub fn register_context_menu() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let exe_path = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => return false,
    };

    let command_str = format!("\"{}\" --silent \"%1\"", exe_path);
    let icon_str = format!("\"{}\"", exe_path);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    for ext in SUPPORTED_EXTENSIONS {
        let subkey_path = format!(
            r"Software\Classes\SystemFileAssociations\{}\shell\{}",
            ext, KEY_NAME
        );
        let Ok((shell_key, _)) = hkcu.create_subkey(&subkey_path) else {
            return false;
        };
        if shell_key.set_value("", &MENU_TITLE).is_err() {
            return false;
        }
        let _ = shell_key.set_value("Icon", &icon_str);
        let _ = shell_key.set_value("MultiSelectModel", &"Player");

        let Ok((cmd_key, _)) = shell_key.create_subkey("command") else {
            return false;
        };
        if cmd_key.set_value("", &command_str).is_err() {
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
pub fn register_context_menu() -> bool {
    false
}

#[cfg(windows)]
pub fn unregister_context_menu() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for ext in SUPPORTED_EXTENSIONS {
        let subkey_path = format!(
            r"Software\Classes\SystemFileAssociations\{}\shell\{}",
            ext, KEY_NAME
        );
        let _ = hkcu.delete_subkey_all(subkey_path);
    }
    true
}

#[cfg(not(windows))]
pub fn unregister_context_menu() -> bool {
    false
}
