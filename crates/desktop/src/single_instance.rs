use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

/// Keeps the named mutex alive for the entire desktop session.
pub struct InstanceGuard(HANDLE);

impl InstanceGuard {
    pub fn acquire() -> io::Result<Option<Self>> {
        // Local confines the mutex to the current Windows logon session.
        let name: Vec<u16> = "Local\\PxPaste.SingleInstance"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: The name is NUL-terminated and lives through the call. A null
        // security descriptor requests the default access control.
        let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        // GetLastError must be read immediately after CreateMutexW: an existing
        // mutex still returns a valid handle, but identifies a second launch.
        let already_running = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
        if already_running {
            // SAFETY: CreateMutexW returned a valid handle above.
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }

        Ok(Some(Self(handle)))
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: This guard owns the valid handle from CreateMutexW.
        unsafe { CloseHandle(self.0) };
    }
}
