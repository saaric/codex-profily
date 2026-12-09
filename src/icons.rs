use std::collections::HashMap;
use std::ffi::{OsStr, OsString, c_void};
use std::mem::{align_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, HANDLE, HLOCAL, HWND, LPARAM, LocalFree, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, PROPERTYKEY, SHGetPropertyStoreForWindow,
};
use windows::Win32::UI::Shell::{CommandLineToArgvW, SHStrDupW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PROPVARIANT, PWSTR, imp, w};

use crate::Result;
use crate::win::{Handle, NamedLock, equal_ordinal, from_wide, wide};

const GROUP: &str = "CodexProfily.Desktop.work";
const HANDOFF_WAIT: Duration = Duration::from_secs(15);
const VT_LPWSTR: u16 = 31;

pub fn icon_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let path = exe.with_file_name("Icons").join("work.ico");
    if path.is_file() {
        Ok(path)
    } else {
        Err(
            "Chybí ikona firemního profilu. Vedle spouštěče musí být složka Icons s work.ico."
                .into(),
        )
    }
}

pub fn start(
    executable: PathBuf,
    desktop: PathBuf,
    icon: PathBuf,
    child: Child,
) -> Result<JoinHandle<()>> {
    Ok(thread::Builder::new()
        .name("Codex Profily: work".into())
        .spawn(move || {
            if let Err(error) = monitor(&executable, &desktop, &icon, child) {
                eprintln!("Codex Profily (work): {error}");
            }
        })?)
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

struct Icon(HICON);

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

fn monitor(executable: &Path, desktop: &Path, icon: &Path, child: Child) -> Result<()> {
    let Some(_lock) = NamedLock::acquire(w!(r"Local\CodexProfilyWindowIcons.work"), 0)? else {
        return Ok(());
    };
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _apartment = Apartment;
    let mut session = 0;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session)? };
    let mut process = Some(Target::Launched(child));
    let mut missing_since = Instant::now();
    let mut icons = HashMap::new();
    let mut relaunch = OsString::from("\"");
    relaunch.push(std::env::current_exe()?);
    relaunch.push("\" work");
    let mut resource = icon.as_os_str().to_os_string();
    resource.push(",0");

    while missing_since.elapsed() < HANDOFF_WAIT {
        if process.as_mut().is_some_and(|target| !target.is_alive()) {
            process = None;
            missing_since = Instant::now();
        }
        if process.is_none() {
            process = find_existing(executable, desktop, session);
        }
        let Some(target) = &process else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        missing_since = Instant::now();

        let pid = target.pid();
        let windows = taskbar_windows(pid)?;
        for &window in &windows {
            if owns_taskbar_window(window, pid) {
                // A window can disappear between enumeration and each Win32 call.
                let _ = set_window_icons(window, icon, &mut icons);
                let _ = set_taskbar_properties(window, &relaunch, &resource);
            }
        }
        thread::sleep(Duration::from_millis(if windows.is_empty() {
            500
        } else {
            1500
        }));
    }
    Ok(())
}

enum Target {
    Launched(Child),
    Reused { pid: u32, process: Handle },
}

impl Target {
    fn pid(&self) -> u32 {
        match self {
            Self::Launched(child) => child.id(),
            Self::Reused { pid, .. } => *pid,
        }
    }

    fn is_alive(&mut self) -> bool {
        match self {
            Self::Launched(child) => matches!(child.try_wait(), Ok(None)),
            Self::Reused { process, .. } => unsafe {
                WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT
            },
        }
    }
}

fn find_existing(executable: &Path, desktop: &Path, session: u32) -> Option<Target> {
    let name = executable.file_name()?;
    let snapshot = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()? });
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe { Process32FirstW(snapshot.0, &mut entry).ok()? };
    loop {
        let pid = entry.th32ProcessID;
        if equal_ordinal(&from_wide(&entry.szExeFile), name)
            && let Some(process) = matching_process(pid, executable, desktop, session)
        {
            return Some(Target::Reused { pid, process });
        }
        unsafe { Process32NextW(snapshot.0, &mut entry).ok()? };
    }
}

fn matching_process(pid: u32, executable: &Path, desktop: &Path, session: u32) -> Option<Handle> {
    let mut candidate_session = 0;
    unsafe { ProcessIdToSessionId(pid, &mut candidate_session).ok()? };
    if candidate_session != session {
        return None;
    }
    let process = Handle(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
        .ok()?
    });
    let mut image = vec![0; 32768];
    let mut length = image.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_FORMAT(0),
            PWSTR(image.as_mut_ptr()),
            &mut length,
        )
        .ok()?;
    }
    if !equal_ordinal(
        &from_wide(&image[..length as usize]),
        executable.as_os_str(),
    ) {
        return None;
    }
    let command = read_command_line(process.0)?;
    matches_profile(&command, desktop).then_some(process)
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    max_length: u16,
    buffer: *const u16,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: HANDLE,
        information: u32,
        buffer: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

fn read_command_line(process: HANDLE) -> Option<Vec<u16>> {
    // Same Windows query as the original launcher; it copies the command line
    // without opening the process for virtual-memory reads.
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    let mut bytes = 0u32;
    unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut bytes,
        );
    }
    if !(size_of::<UnicodeString>()..=128 * 1024).contains(&(bytes as usize)) {
        return None;
    }
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let address = buffer.as_mut_ptr();
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE_INFORMATION,
            address.cast(),
            bytes,
            &mut bytes,
        )
    };
    if status != 0 || bytes as usize > buffer.len() * size_of::<usize>() {
        return None;
    }
    let command = unsafe { &*address.cast::<UnicodeString>() };
    let offset = (command.buffer as usize).checked_sub(address as usize)?;
    let length = usize::from(command.length);
    if offset < size_of::<UnicodeString>()
        || offset.checked_add(length)? > bytes as usize
        || !offset.is_multiple_of(align_of::<u16>())
        || length == 0
        || !length.is_multiple_of(size_of::<u16>())
    {
        return None;
    }
    let start = unsafe { address.cast::<u8>().add(offset).cast::<u16>() };
    let mut text = unsafe { std::slice::from_raw_parts(start, length / size_of::<u16>()) }.to_vec();
    text.push(0);
    Some(text)
}

fn matches_profile(command: &[u16], desktop: &Path) -> bool {
    let mut count = 0;
    let args = unsafe { CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count) };
    if args.is_null() {
        return false;
    }
    let parsed: Vec<_> = (1..count)
        .map(|index| unsafe { OsString::from_wide((*args.add(index as usize)).as_wide()) })
        .collect();
    unsafe {
        let _ = LocalFree(HLOCAL(args.cast()));
    }
    let mut directory = None;
    let mut args = parsed.iter();
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str() else { continue };
        if text == "--type" || text.starts_with("--type=") {
            return false;
        }
        if let Some(path) = text.strip_prefix("--user-data-dir=") {
            directory = Some(OsStr::new(path));
        } else if text == "--user-data-dir" {
            directory = args.next().map(OsString::as_os_str);
        }
    }
    directory.is_some_and(|path| equal_ordinal(path, desktop.as_os_str()))
}

struct WindowSearch {
    pid: u32,
    windows: Vec<HWND>,
}

fn taskbar_windows(pid: u32) -> windows::core::Result<Vec<HWND>> {
    let mut search = WindowSearch {
        pid,
        windows: Vec::new(),
    };
    // EnumWindows calls back synchronously while search is in scope.
    unsafe {
        EnumWindows(
            Some(collect_window),
            LPARAM((&mut search as *mut WindowSearch) as isize),
        )?
    };
    Ok(search.windows)
}

unsafe extern "system" fn collect_window(window: HWND, context: LPARAM) -> BOOL {
    let search = unsafe { &mut *(context.0 as *mut WindowSearch) };
    if owns_taskbar_window(window, search.pid) {
        search.windows.push(window);
    }
    BOOL(1)
}

fn owns_taskbar_window(window: HWND, pid: u32) -> bool {
    unsafe {
        let mut owner = 0;
        GetWindowThreadProcessId(window, Some(&mut owner));
        if owner != pid || !IsWindowVisible(window).as_bool() {
            return false;
        }
        let style = WINDOW_EX_STYLE(GetWindowLongW(window, GWL_EXSTYLE) as u32);
        style.contains(WS_EX_APPWINDOW)
            || (!style.contains(WS_EX_TOOLWINDOW) && GetWindow(window, GW_OWNER).0 == 0)
    }
}

fn set_window_icons(
    window: HWND,
    file: &Path,
    icons: &mut HashMap<(i32, i32), Icon>,
) -> Result<()> {
    let dpi = unsafe { GetDpiForWindow(window) };
    if dpi == 0 {
        return Ok(());
    }
    for (kind, cx, cy) in [
        (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
        (ICON_BIG, SM_CXICON, SM_CYICON),
    ] {
        let size = unsafe {
            (
                GetSystemMetricsForDpi(cx, dpi),
                GetSystemMetricsForDpi(cy, dpi),
            )
        };
        let icon = match icons.entry(size) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let name = wide(file);
                let image = unsafe {
                    LoadImageW(
                        None,
                        PCWSTR(name.as_ptr()),
                        IMAGE_ICON,
                        size.0,
                        size.1,
                        LR_LOADFROMFILE,
                    )?
                };
                entry.insert(Icon(HICON(image.0)))
            }
        };
        let mut current = 0;
        let flags = SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT;
        unsafe {
            if SendMessageTimeoutW(
                window,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                flags,
                250,
                Some(&mut current),
            )
            .0 != 0
                && current != icon.0.0 as usize
            {
                SendMessageTimeoutW(
                    window,
                    WM_SETICON,
                    WPARAM(kind as usize),
                    LPARAM(icon.0.0),
                    flags,
                    250,
                    None,
                );
            }
        }
    }
    Ok(())
}

fn set_taskbar_properties(window: HWND, relaunch: &OsStr, resource: &OsStr) -> Result<()> {
    let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(window)? };
    let same = |key: &PROPERTYKEY, expected: &OsStr| -> windows::core::Result<bool> {
        let value = unsafe { store.GetValue(key)? };
        let raw = unsafe { value.as_raw().Anonymous.Anonymous };
        if raw.vt != VT_LPWSTR {
            return Ok(false);
        }
        let pointer = unsafe { PWSTR(raw.Anonymous.pwszVal) };
        Ok(!pointer.is_null() && unsafe { from_wide(pointer.as_wide()) } == expected)
    };
    let group = OsStr::new(GROUP);
    if same(&PKEY_AppUserModel_ID, group)?
        && same(&PKEY_AppUserModel_RelaunchIconResource, resource)?
        && same(&PKEY_AppUserModel_RelaunchCommand, relaunch)?
    {
        return Ok(());
    }
    for (key, text) in [
        (&PKEY_AppUserModel_RelaunchCommand, relaunch),
        (&PKEY_AppUserModel_RelaunchIconResource, resource),
        (
            &PKEY_AppUserModel_RelaunchDisplayNameResource,
            OsStr::new("Codex – firemní"),
        ),
        // Explorer refreshes its per-window metadata when the AppUserModelID changes.
        (&PKEY_AppUserModel_ID, group),
    ] {
        let text = wide(text);
        unsafe {
            let ptr = SHStrDupW(PCWSTR(text.as_ptr()))?;
            let mut raw = std::mem::zeroed::<imp::PROPVARIANT>();
            raw.Anonymous.Anonymous.vt = VT_LPWSTR;
            raw.Anonymous.Anonymous.Anonymous.pwszVal = ptr.0;
            let value = PROPVARIANT::from_raw(raw);
            store.SetValue(key, &value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_only_the_requested_electron_profile() {
        let desktop = Path::new(r"C:\Test Profiles\work\desktop");
        for line in [
            r#"ChatGPT.exe "--user-data-dir=C:\Test Profiles\work\desktop""#,
            r#"ChatGPT.exe --user-data-dir "c:\test profiles\WORK\desktop""#,
            r#"ChatGPT.exe --user-data-dir="C:\Test Profiles\work\desktop""#,
        ] {
            assert!(matches_profile(&wide(line), desktop), "{line}");
        }
        for line in [
            r#"ChatGPT.exe --user-data-dir="C:\Test Profiles\personal\desktop""#,
            r#"ChatGPT.exe --user-data-dir="C:\Test Profiles\work\desktop-test""#,
            r#"ChatGPT.exe --user-data-dir="C:\Test Profiles\work\desktop" --type=renderer"#,
            r#"ChatGPT.exe --user-data-dir"#,
        ] {
            assert!(!matches_profile(&wide(line), desktop), "{line}");
        }
    }

    #[test]
    fn reads_current_process_command_line() {
        let handle = Handle(unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, std::process::id()).unwrap()
        });
        assert!(read_command_line(handle.0).is_some());
    }
}
