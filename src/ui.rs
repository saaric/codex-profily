use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, w};

use crate::launcher::{Action, Profile};
use crate::win::wide;
use crate::{Result, launch};

const STATUS: i32 = 100;
const OPEN_PERSONAL: i32 = 101;
const OPEN_WORK: i32 = 102;
const LOGIN_PERSONAL: i32 = 103;
const LOGIN_WORK: i32 = 104;

pub fn run() -> Result<()> {
    // This window uses fixed Win32 controls scaled to the system DPI.
    unsafe {
        let _ = SetProcessDPIAware();
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: w!("CodexProfilyLauncher"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_win32().into());
        }

        let dpi = GetDpiForSystem() as i32;
        let scale = |position: i32| (position * dpi + 48) / 96;
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut size = RECT {
            right: scale(475),
            bottom: scale(245),
            ..Default::default()
        };
        AdjustWindowRect(&mut size, style, false)?;
        let width = size.right - size.left;
        let height = size.bottom - size.top;
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.lpszClassName,
            w!("Codex Profily"),
            style,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
            width,
            height,
            None,
            None,
            instance,
            None,
        );
        if window.0 == 0 {
            return Err(Error::from_win32().into());
        }

        for (role, text, id, rect) in [
            (w!("STATIC"), "Otevřít Codex", 0, [26, 22, 425, 25]),
            (
                w!("STATIC"),
                "Při prvním otevření se v každém profilu přihlas správným účtem.",
                0,
                [26, 57, 425, 39],
            ),
            (
                w!("BUTTON"),
                Profile::Personal.label(),
                OPEN_PERSONAL,
                [26, 104, 205, 43],
            ),
            (
                w!("BUTTON"),
                Profile::Work.label(),
                OPEN_WORK,
                [244, 104, 205, 43],
            ),
            (
                w!("BUTTON"),
                "Přihlásit osobní kódem",
                LOGIN_PERSONAL,
                [26, 154, 205, 30],
            ),
            (
                w!("BUTTON"),
                "Přihlásit firemní kódem",
                LOGIN_WORK,
                [244, 154, 205, 30],
            ),
            (
                w!("STATIC"),
                "Místní projekt přidáš v otevřeném okně Codexu.",
                STATUS,
                [26, 200, 425, 32],
            ),
        ] {
            let [x, y, w, h] = rect.map(scale);
            let mut style = WS_CHILD | WS_VISIBLE;
            if matches!(id, OPEN_PERSONAL | OPEN_WORK | LOGIN_PERSONAL | LOGIN_WORK) {
                style |= WS_TABSTOP;
            }
            let caption = wide(text);
            let control = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                role,
                PCWSTR(caption.as_ptr()),
                style,
                x,
                y,
                w,
                h,
                window,
                HMENU(id as isize),
                instance,
                None,
            );
            if control.0 == 0 {
                let error = Error::from_win32();
                let _ = DestroyWindow(window);
                return Err(error.into());
            }
            let font = GetStockObject(DEFAULT_GUI_FONT);
            SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
        }

        let _ = ShowWindow(window, SW_SHOW);
        let mut message = MSG::default();
        loop {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => return Err(Error::from_win32().into()),
                0 => return Ok(()),
                _ if IsDialogMessageW(window, &message).as_bool() => (),
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_COMMAND if wparam.0 >> 16 == 0 => {
                let (profile, action) = match wparam.0 as u16 as i32 {
                    OPEN_PERSONAL => (Profile::Personal, Action::Open),
                    OPEN_WORK => (Profile::Work, Action::Open),
                    LOGIN_PERSONAL => (Profile::Personal, Action::DeviceLogin),
                    LOGIN_WORK => (Profile::Work, Action::DeviceLogin),
                    _ => return DefWindowProcW(window, message, wparam, lparam),
                };
                match launch(profile, action) {
                    Ok(()) => {
                        let label = profile.label();
                        let text = wide(match action {
                            Action::Open => format!("Otevírám profil {label}."),
                            Action::DeviceLogin => format!("Po přihlášení otevři profil {label}."),
                        });
                        let _ = SetWindowTextW(GetDlgItem(window, STATUS), PCWSTR(text.as_ptr()));
                    }
                    Err(error) => show_error(window, &error.to_string()),
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

pub fn show_error(owner: HWND, message: &str) {
    let text = wide(message);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(text.as_ptr()),
            w!("Codex Profily"),
            MB_OK | MB_ICONERROR,
        );
    }
}
