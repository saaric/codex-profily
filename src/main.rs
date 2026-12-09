#![windows_subsystem = "windows"]
#![allow(non_snake_case)] // Preserve the launcher executable name on Windows.

mod icons;
mod launcher;
mod ui;
mod win;

use std::cell::RefCell;
use std::thread::JoinHandle;

use launcher::{Action, Profile};
use windows::Win32::Foundation::HWND;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

thread_local! {
    static ICON_WORKERS: RefCell<Vec<JoinHandle<()>>> = const { RefCell::new(Vec::new()) };
}

fn launch(profile: Profile, action: Action) -> Result<()> {
    if let Some(worker) = launcher::launch(profile, action)? {
        ICON_WORKERS.with_borrow_mut(|workers| {
            workers.retain(|worker| !worker.is_finished());
            workers.push(worker);
        });
    }
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => ui::run(),
        [arg] if arg == "personal" => launch(Profile::Personal, Action::Open),
        [arg] if arg == "work" => launch(Profile::Work, Action::Open),
        _ => Err("Použijte profil personal nebo work.".into()),
    }
}

fn main() -> std::process::ExitCode {
    let result = run();
    if let Err(error) = &result {
        ui::show_error(HWND::default(), &error.to_string());
    }

    // The launcher owns the native HICON handles until the work windows close.
    for worker in ICON_WORKERS.take() {
        let _ = worker.join();
    }
    if result.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
