use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::{Error, PCWSTR};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub fn from_wide(text: &[u16]) -> OsString {
    OsString::from_wide(text.split(|&unit| unit == 0).next().unwrap_or_default())
}

pub fn equal_ordinal(left: &OsStr, right: &OsStr) -> bool {
    let left = wide(left);
    let right = wide(right);
    unsafe { CompareStringOrdinal(&left, &right, true) == CSTR_EQUAL }
}

pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub struct NamedLock(Handle);

impl NamedLock {
    pub fn acquire(name: PCWSTR, timeout: u32) -> windows::core::Result<Option<Self>> {
        let handle = Handle(unsafe { CreateMutexW(None, false, name)? });
        match unsafe { WaitForSingleObject(handle.0, timeout) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Self(handle))),
            WAIT_TIMEOUT => Ok(None),
            _ => Err(Error::from_win32()),
        }
    }
}

impl Drop for NamedLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0.0);
        }
    }
}
