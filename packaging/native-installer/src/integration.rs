//! Per-installation, current-user Windows integration. Receipt paths are never trusted.
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}};
use crate::install::{self, Receipt};

pub const UNINSTALLER: &str = "limecraft-uninstall.exe";
const DESKTOP: &str = "desktop";
const PROGRAMS: &str = "programs";

fn id(dir: &Path) -> String {
    install::hash(dir.to_string_lossy().to_lowercase().as_bytes())[..16].into()
}
fn shortcut_path(base: &Path, dir: &Path) -> PathBuf {
    base.join(format!("LimeCraft-{}.lnk", id(dir)))
}
fn artifact_path(dir: &Path, name: &str, desktop: &Path, programs: &Path) -> Result<PathBuf, String> {
    match name {
        UNINSTALLER => Ok(dir.join(UNINSTALLER)),
        DESKTOP => Ok(shortcut_path(desktop, dir)),
        PROGRAMS => Ok(shortcut_path(programs, dir)),
        _ => Err("Неизвестный файл в квитанции; удаление отменено".into()),
    }
}
fn owned(path: &Path, expected: Option<&String>) -> Result<(), String> {
    install::safe(path)?;
    match fs::read(path) {
        Ok(bytes) if expected.is_some_and(|h| *h == install::hash(&bytes)) => Ok(()),
        Ok(_) => Err(format!("Файл не принадлежит установке или изменён: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
fn replace_owned(dir: &Path, receipt: &mut Receipt, name: &str, path: &Path, bytes: &[u8]) -> Result<(), String> {
    owned(path, receipt.artifacts.get(name))?;
    let stage = path.with_extension("limecraft-stage");
    install::safe(&stage)?;
    install::new_file(&stage, bytes)?;
    let previous = receipt.artifacts.insert(name.into(), install::hash(bytes));
    // Record ownership before publishing. A failed move is recoverable, never permission to overwrite unknown content.
    if let Err(e) = install::write_receipt(dir, receipt) {
        match previous { Some(h) => { receipt.artifacts.insert(name.into(), h); }, None => { receipt.artifacts.remove(name); } }
        let _ = fs::remove_file(&stage);
        return Err(e);
    }
    if let Err(e) = fs::rename(&stage, path) {
        match previous { Some(h) => { receipt.artifacts.insert(name.into(), h); }, None => { receipt.artifacts.remove(name); } }
        let recovery = install::write_receipt(dir, receipt);
        let _ = fs::remove_file(&stage);
        return Err(format!("Не удалось заменить {}: {e}; восстановление квитанции: {recovery:?}", path.display()));
    }
    Ok(())
}

pub fn install(dir: &Path) -> Result<(), String> {
    let dir = fs::canonicalize(dir).map_err(|e| e.to_string())?;
    install::safe(&dir)?;
    let mut receipt = install::read_receipt(&dir)?;
    owned(&dir.join(install::EXE), Some(&receipt.sha256))?;
    let (desktop, programs) = native::folders()?;
    native::check_registration(&dir)?;
    let self_bytes = fs::read(std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    replace_owned(&dir, &mut receipt, UNINSTALLER, &dir.join(UNINSTALLER), &self_bytes)?;
    for (name, base) in [(DESKTOP, desktop), (PROGRAMS, programs)] {
        install::safe(&base)?;
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        let path = shortcut_path(&base, &dir);
        owned(&path, receipt.artifacts.get(name))?;
        let bytes = native::shortcut(&dir)?;
        replace_owned(&dir, &mut receipt, name, &path, &bytes)?;
    }
    native::register(&dir)
}

fn remove_files(dir: &Path, desktop: &Path, programs: &Path, receipt: &Receipt) -> Result<(), String> {
    owned(&dir.join(install::EXE), Some(&receipt.sha256))?;
    for (name, h) in &receipt.artifacts {
        owned(&artifact_path(dir, name, desktop, programs)?, Some(h))?;
    }
    // No directory traversal, pointer reads or recursive deletion: data may live inside the app directory.
    for name in receipt.artifacts.keys().filter(|n| n.as_str() != UNINSTALLER) {
        remove_if_present(&artifact_path(dir, name, desktop, programs)?)?;
    }
    remove_if_present(&dir.join(install::EXE))
}
fn remove_if_present(path: &Path) -> Result<(), String> {
    install::safe(path)?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Закройте приложение и повторите удаление: {}: {e}", path.display())),
    }
}

pub fn uninstall(dir: &Path) -> Result<String, String> {
    install::safe(dir)?;
    let dir = fs::canonicalize(dir).map_err(|e| e.to_string())?;
    let receipt = install::read_receipt(&dir)?;
    let (desktop, programs) = native::folders()?;
    native::check_registration(&dir)?;
    remove_files(&dir, &desktop, &programs, &receipt)?;
    native::unregister(&dir)?;
    // Windows can lock the running uninstaller. Keep its receipt if self-removal is not supported.
    if receipt.artifacts.contains_key(UNINSTALLER) {
        if let Err(e) = remove_if_present(&dir.join(UNINSTALLER)) {
            return Ok(format!("Приложение удалено. Все игровые данные и limecraft-data.json сохранены. Windows оставила деинсталлятор и квитанцию: {e}. Их можно удалить вручную."));
        }
    }
    remove_if_present(&dir.join(install::RECEIPT))?;
    Ok("LimeCraft удалён. Все игровые данные и limecraft-data.json сохранены. Папка установки не удалялась.".into())
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{ffi::{c_void, OsStr}, os::windows::ffi::OsStrExt};
    use windows::{core::{Interface, PCWSTR}, Win32::{System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED}, UI::Shell::{IShellLinkW, ShellLink, SHGetKnownFolderPath, FOLDERID_Desktop, FOLDERID_Programs, KF_FLAG_DEFAULT}}};
    use windows_sys::Win32::{Foundation::ERROR_SUCCESS, System::Registry::*};
    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> { s.as_ref().encode_wide().chain(Some(0)).collect() }
    fn folder(which: &windows::core::GUID) -> Result<PathBuf, String> {
        unsafe {
            let p = SHGetKnownFolderPath(which, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
            let result = p.to_string().map(PathBuf::from).map_err(|e| e.to_string());
            CoTaskMemFree(Some(p.0 as *const c_void));
            result
        }
    }
    pub fn folders() -> Result<(PathBuf, PathBuf), String> { Ok((folder(&FOLDERID_Desktop)?, folder(&FOLDERID_Programs)?)) }
    pub fn shortcut(dir: &Path) -> Result<Vec<u8>, String> {
        install::safe(dir)?;
        let stage = dir.join(".limecraft-link-stage");
        fs::create_dir(&stage).map_err(|e| e.to_string())?;
        let path = stage.join("launcher.lnk");
        let result = (|| unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
            struct Com; impl Drop for Com { fn drop(&mut self) { unsafe { CoUninitialize() } } }
            let _com = Com;
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
            link.SetPath(PCWSTR(wide(dir.join(install::EXE)).as_ptr())).map_err(|e| e.to_string())?;
            link.SetWorkingDirectory(PCWSTR(wide(dir).as_ptr())).map_err(|e| e.to_string())?;
            link.SetIconLocation(PCWSTR(wide(dir.join(install::EXE)).as_ptr()), 0).map_err(|e| e.to_string())?;
            let persist: IPersistFile = link.cast().map_err(|e| e.to_string())?;
            persist.Save(PCWSTR(wide(&path).as_ptr()), true).map_err(|e| e.to_string())?;
            fs::read(&path).map_err(|e| e.to_string())
        })();
        let _ = fs::remove_file(path); let _ = fs::remove_dir(stage);
        result
    }
    fn key(dir: &Path) -> Vec<u16> { wide(format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\LimeCraft-{}", id(dir))) }
    struct Key(HKEY);
    impl Drop for Key { fn drop(&mut self) { unsafe { RegCloseKey(self.0); } } }
    fn status(code: u32) -> Result<(), String> { if code == ERROR_SUCCESS { Ok(()) } else { Err(format!("Реестр Windows: {code}")) } }
    fn get(key: HKEY, name: &str) -> Result<String, String> {
        let mut bytes = 0; let mut kind = 0;
        unsafe {
            status(RegQueryValueExW(key, wide(name).as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut bytes))?;
            if kind != REG_SZ || bytes > 65536 || bytes % 2 != 0 { return Err("Некорректная регистрация LimeCraft".into()); }
            let mut value = vec![0u16; bytes as usize / 2];
            status(RegQueryValueExW(key, wide(name).as_ptr(), std::ptr::null(), &mut kind, value.as_mut_ptr().cast(), &mut bytes))?;
            Ok(String::from_utf16_lossy(&value).trim_end_matches('\0').into())
        }
    }
    pub fn check_registration(dir: &Path) -> Result<(), String> {
        unsafe {
            let mut h = std::ptr::null_mut();
            let code = RegOpenKeyExW(HKEY_CURRENT_USER, key(dir).as_ptr(), 0, KEY_READ, &mut h);
            if code == 2 { return Ok(()); } status(code)?;
            let h = Key(h);
            if get(h.0, "InstallLocation")? != dir.to_string_lossy() || get(h.0, "UninstallString")? != uninstall_command(dir) {
                return Err("Регистрация принадлежит другой установке; изменение отменено".into());
            }
            Ok(())
        }
    }
    fn uninstall_command(dir: &Path) -> String { format!("\"{}\" --uninstall", dir.join(UNINSTALLER).display()) }
    pub fn register(dir: &Path) -> Result<(), String> {
        check_registration(dir)?;
        unsafe {
            let mut h = std::ptr::null_mut();
            status(RegCreateKeyExW(HKEY_CURRENT_USER, key(dir).as_ptr(), 0, std::ptr::null(), 0, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()))?;
            let h = Key(h);
            for (name, value) in [("InstallLocation", dir.display().to_string()), ("UninstallString", uninstall_command(dir)), ("DisplayName", "LimeCraft".into()), ("DisplayVersion", env!("CARGO_PKG_VERSION").into()), ("Publisher", "LimeCraft".into()), ("DisplayIcon", format!("\"{}\",0", dir.join(install::EXE).display()))] {
                let value = wide(value);
                status(RegSetValueExW(h.0, wide(name).as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32))?;
            }
            for name in ["NoModify", "NoRepair"] {
                status(RegSetValueExW(h.0, wide(name).as_ptr(), 0, REG_DWORD, (&1u32 as *const u32).cast(), 4))?;
            }
            Ok(())
        }
    }
    pub fn unregister(dir: &Path) -> Result<(), String> {
        check_registration(dir)?;
        // RegDeleteKeyEx, not RegDeleteTree: never delete an unexpected subtree.
        let code = unsafe { RegDeleteKeyExW(HKEY_CURRENT_USER, key(dir).as_ptr(), 0, 0) };
        if code == 2 { Ok(()) } else { status(code) }
    }
}
#[cfg(not(windows))]
mod native {
    use super::*;
    pub fn folders() -> Result<(PathBuf, PathBuf), String> { Err("Интеграция доступна только в Windows".into()) }
    pub fn shortcut(_: &Path) -> Result<Vec<u8>, String> { Err("Требуется Windows".into()) }
    pub fn check_registration(_: &Path) -> Result<(), String> { Err("Требуется Windows".into()) }
    pub fn register(_: &Path) -> Result<(), String> { Err("Требуется Windows".into()) }
    pub fn unregister(_: &Path) -> Result<(), String> { Err("Требуется Windows".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (PathBuf, PathBuf, PathBuf, Receipt) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".test-work").join(format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let app = root.join("app"); let desktop = root.join("desktop"); let programs = root.join("programs");
        for p in [&app, &desktop, &programs] { fs::create_dir_all(p).unwrap(); }
        let mut r = Receipt { product: "LimeCraft".into(), sha256: install::hash(b"MZapp"), artifacts: BTreeMap::new() };
        fs::write(app.join(install::EXE), b"MZapp").unwrap();
        for (name, base) in [(DESKTOP, &desktop), (PROGRAMS, &programs)] {
            fs::write(shortcut_path(base, &app), b"link").unwrap(); r.artifacts.insert(name.into(), install::hash(b"link"));
        }
        (app, desktop, programs, r)
    }
    #[test] fn removal_preserves_in_place_data_pointer_and_unknown_files() {
        let (app, desktop, programs, r) = fixture();
        fs::create_dir(app.join("instances")).unwrap();
        fs::write(app.join("instances").join("world"), b"world").unwrap();
        for name in ["limecraft-data.json", "launcher_state.json", "unknown.exe"] { fs::write(app.join(name), b"keep").unwrap(); }
        remove_files(&app, &desktop, &programs, &r).unwrap();
        remove_files(&app, &desktop, &programs, &r).unwrap();
        assert!(!app.join(install::EXE).exists());
        assert_eq!(fs::read(app.join("instances").join("world")).unwrap(), b"world");
        for name in ["limecraft-data.json", "launcher_state.json", "unknown.exe"] { assert_eq!(fs::read(app.join(name)).unwrap(), b"keep"); }
        fs::remove_dir_all(app.parent().unwrap()).unwrap();
    }
    #[test] fn refuses_modified_shortcut_and_receipt_path_injection() {
        let (app, desktop, programs, mut r) = fixture();
        fs::write(shortcut_path(&desktop, &app), b"user link").unwrap();
        assert!(remove_files(&app, &desktop, &programs, &r).is_err());
        assert!(app.join(install::EXE).exists());
        r.artifacts.insert("..\\world".into(), install::hash(b"world"));
        assert!(remove_files(&app, &desktop, &programs, &r).is_err());
        fs::remove_dir_all(app.parent().unwrap()).unwrap();
    }
    #[test] fn reinstall_preserves_ownership_and_refuses_unknown_shortcuts() {
        let (app, desktop, programs, mut r) = fixture();
        install::write_receipt(&app, &r).unwrap();
        install::install(&app, b"MZupdated", &install::hash(b"MZupdated"), &std::sync::atomic::AtomicUsize::new(0)).unwrap();
        assert_eq!(install::read_receipt(&app).unwrap().artifacts, r.artifacts);
        let path = shortcut_path(&desktop, &app);
        replace_owned(&app, &mut r, DESKTOP, &path, b"new link").unwrap();
        fs::write(&path, b"user").unwrap();
        assert!(replace_owned(&app, &mut r, DESKTOP, &path, b"overwrite").is_err());
        assert_eq!(fs::read(path).unwrap(), b"user");
        assert!(programs.exists()); fs::remove_dir_all(app.parent().unwrap()).unwrap();
    }
    #[cfg(windows)]
    #[test] fn refuses_junction_or_symlink_before_deleting() {
        let (app, desktop, programs, r) = fixture();
        let target = app.parent().unwrap().join("outside"); fs::create_dir(&target).unwrap();
        fs::write(target.join("world"), b"world").unwrap();
        let link = app.join("linked");
        let output = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap();
        assert!(output.status.success());
        assert!(install::safe(&link).is_err());
        fs::remove_dir(&link).unwrap();
        assert!(remove_files(&app, &desktop, &programs, &r).is_ok());
        assert_eq!(fs::read(target.join("world")).unwrap(), b"world");
        fs::remove_dir_all(app.parent().unwrap()).unwrap();
    }
}
