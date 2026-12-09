use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, HANDLE};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{CREATE_NEW_CONSOLE, INFINITE};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
use windows::core::{PCWSTR, PWSTR, w};

use crate::win::{NamedLock, from_wide, wide};
use crate::{Result, icons};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Personal,
    Work,
}

impl Profile {
    pub fn id(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Personal => "Osobní",
            Self::Work => "Firemní",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    DeviceLogin,
}

pub fn launch(profile: Profile, action: Action) -> Result<Option<JoinHandle<()>>> {
    let app = find_app_directory()?;
    let root = local_app_data()?.join("CodexProfily").join(profile.id());
    launch_profile(&app, &root, profile, action)
}

fn launch_profile(
    app: &Path,
    root: &Path,
    profile: Profile,
    action: Action,
) -> Result<Option<JoinHandle<()>>> {
    let codex = root.join("codex");
    let desktop = root.join("desktop");
    fs::create_dir_all(&codex)?;
    fs::create_dir_all(&desktop)?;
    initialize_config(&codex)?;

    let executable = match action {
        Action::Open => app.join("ChatGPT.exe"),
        Action::DeviceLogin => app.join("resources").join("codex.exe"),
    };
    if !executable.is_file() {
        return Err(format!(
            "Součást nainstalovaného Codexu nebyla nalezena: {}",
            executable.display()
        )
        .into());
    }
    let work_icon = if profile == Profile::Work && action == Action::Open {
        Some(icons::icon_path()?)
    } else {
        None
    };

    let mut command = match action {
        Action::Open => {
            let mut command = Command::new(&executable);
            let mut data_dir = OsString::from("--user-data-dir=");
            data_dir.push(&desktop);
            command.arg(data_dir);
            command
        }
        Action::DeviceLogin => device_login(&executable)?,
    };
    command
        .current_dir(app)
        .env("CODEX_HOME", &codex)
        .env("CODEX_SQLITE_HOME", &codex);
    for name in [
        "CODEX_THREAD_ID",
        "CODEX_ACCESS_TOKEN",
        "CODEX_IDENTITY_TOKEN",
        "OPENAI_API_KEY",
        "OPENAI_ACCESS_TOKEN",
    ] {
        command.env_remove(name);
    }

    let mut child = command.spawn()?;
    if action == Action::Open {
        check_startup(&mut child)?;
    }
    work_icon
        .map(|icon| icons::start(executable, desktop, icon, child))
        .transpose()
}

fn check_startup(child: &mut Child) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(800);
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(()); // Electron may have delegated to the open profile.
            }
            return Err(format!(
                "Desktopový Codex se nepodařilo otevřít (kód {}).",
                status.code().unwrap_or_default()
            )
            .into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(40)));
    }
}

fn device_login(executable: &Path) -> Result<Command> {
    let mut system = vec![0; 32768];
    let size = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    if size == 0 || size >= system.len() {
        return Err("Nepodařilo se najít systémovou složku pro PowerShell.".into());
    }
    let powershell =
        PathBuf::from(from_wide(&system[..size])).join(r"WindowsPowerShell\v1.0\powershell.exe");
    // A PowerShell single-quoted literal doubles embedded apostrophes.
    let escaped = executable.as_os_str().to_string_lossy().replace('\'', "''");
    let utf16: Vec<_> = format!("& '{escaped}' login --device-auth")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut command = Command::new(powershell);
    command
        .args(["-NoLogo", "-NoProfile", "-NoExit", "-EncodedCommand"])
        .arg(STANDARD.encode(utf16))
        .creation_flags(CREATE_NEW_CONSOLE.0);
    Ok(command)
}

fn initialize_config(directory: &Path) -> Result<()> {
    let _lock = NamedLock::acquire(w!(r"Local\CodexProfilyConfig"), INFINITE)?
        .ok_or("Nepodařilo se uzamknout konfiguraci profilu.")?;
    let path = directory.join("config.toml");
    if !path.try_exists()? {
        fs::write(path, b"cli_auth_credentials_store = \"file\"\r\n")?;
    }
    Ok(())
}

fn local_app_data() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KNOWN_FOLDER_FLAG(0),
            HANDLE::default(),
        )?;
        let value = PathBuf::from(from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(value)
    }
}

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn find_app_directory() -> Result<PathBuf> {
    const REPOSITORY: PCWSTR = w!(
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages"
    );
    let not_found = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Nenašla se aplikace ChatGPT s Codexem z Microsoft Storu.",
        )
    };
    let mut key = RegistryKey(HKEY::default());
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, REPOSITORY, 0, KEY_READ, &mut key.0) }
        .ok()
        .map_err(|_| not_found())?;
    let mut best = None;
    for index in 0.. {
        let mut name = [0; 256];
        let mut size = name.len() as u32;
        let result = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                PWSTR(name.as_mut_ptr()),
                &mut size,
                None,
                PWSTR::null(),
                None,
                None,
            )
        };
        if result == ERROR_NO_MORE_ITEMS {
            break;
        }
        result.ok()?;
        let package = from_wide(&name[..size as usize]);
        let Some(version) = package_version(&package) else {
            continue;
        };
        if best
            .as_ref()
            .is_some_and(|(current, _)| *current >= version)
        {
            continue;
        }
        if let Ok(root) = package_root(&key, &package) {
            let app = root.join("app");
            if app.join("ChatGPT.exe").is_file() {
                best = Some((version, app));
            }
        }
    }
    best.map(|(_, app)| app).ok_or_else(|| not_found().into())
}

fn package_version(name: &OsStr) -> Option<[u32; 4]> {
    let name = name.to_str()?;
    let [product, version, _, _, publisher] =
        name.split('_').collect::<Vec<_>>().try_into().ok()?;
    if product != "OpenAI.Codex" || publisher != "2p2nqsd0c76g0" {
        return None;
    }
    version
        .split('.')
        .map(str::parse)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?
        .try_into()
        .ok()
}

fn package_root(key: &RegistryKey, package: &OsStr) -> Result<PathBuf> {
    let subkey = wide(package);
    let subkey = PCWSTR(subkey.as_ptr());
    let mut bytes = 0;
    unsafe {
        RegGetValueW(
            key.0,
            subkey,
            w!("PackageRootFolder"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
        .ok()?;
        let mut value = vec![0u16; (bytes as usize).div_ceil(2)];
        RegGetValueW(
            key.0,
            subkey,
            w!("PackageRootFolder"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()?;
        Ok(PathBuf::from(from_wide(&value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_device_login_for_paths_with_spaces_and_apostrophes() {
        let exe = Path::new(r"C:\Test's Profile\resources\codex.exe");
        let command = device_login(exe).unwrap();
        let encoded = command.get_args().last().unwrap().to_str().unwrap();
        let bytes = STANDARD.decode(encoded).unwrap();
        let (pairs, remainder) = bytes.as_chunks::<2>();
        assert!(remainder.is_empty());
        let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        assert_eq!(
            String::from_utf16(&units).unwrap(),
            r"& 'C:\Test''s Profile\resources\codex.exe' login --device-auth"
        );
    }

    #[test]
    fn orders_store_versions_numerically_and_checks_publisher() {
        let older = OsStr::new("OpenAI.Codex_26.9.4.0_x64__2p2nqsd0c76g0");
        let newer = OsStr::new("OpenAI.Codex_26.10.0.0_x64__2p2nqsd0c76g0");
        let other = OsStr::new("OpenAI.Codex_26.11.0.0_x64__other");
        assert_eq!(package_version(older), Some([26, 9, 4, 0]));
        assert!(package_version(newer) > package_version(older));
        assert_eq!(package_version(other), None);
    }
}
