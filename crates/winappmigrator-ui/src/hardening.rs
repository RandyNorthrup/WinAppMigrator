//! Process hardening for the two elevated, signed-or-signable executables.
//!
//! This is the one place the workspace allows `unsafe_code`: the Windows `kernel32` calls
//! below have no safe `std` wrappers (`SetDefaultDllDirectories` must run before anything
//! else can load a DLL, and `QueryFullProcessImageNameW` / `GetFinalPathNameByHandleW` let
//! the installer open and verify its own live executable even if the file is renamed after launch).
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::path::PathBuf;

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

#[cfg(windows)]
const PROCESS_NAME_WIN32: u32 = 0;
#[cfg(windows)]
const PROCESS_NAME_NATIVE: u32 = 1;
#[cfg(windows)]
const VOLUME_NAME_NT: u32 = 0x0000_0002;
#[cfg(windows)]
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
#[cfg(windows)]
const FILE_SHARE_READ: u32 = 0x0000_0001;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const INITIAL_PATH_UTF16: usize = 512;
#[cfg(windows)]
const MAX_PATH_UTF16: usize = 32_768;
#[cfg(windows)]
const MAX_SELF_OPEN_ATTEMPTS: usize = 8;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    // Takes flags by value and touches no caller memory, so it is safe to call.
    safe fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    // Returns the constant pseudo-handle for the current process and touches no memory.
    safe fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut core::ffi::c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn GetFinalPathNameByHandleW(
        h_file: *mut core::ffi::c_void,
        lpsz_file_path: *mut u16,
        cch_file_path: u32,
        dw_flags: u32,
    ) -> u32;
}

/// Resolve DLLs loaded at runtime from System32 only. Windows would otherwise look
/// in the executable's own folder first, so a `d3d12.dll` dropped beside this
/// program in Downloads would run elevated under its publisher's name. Call this
/// first in `main`. Imports listed in the executable itself are covered separately
/// by the `/DEPENDENTLOADFLAG` linker option in each `build.rs`.
pub fn restrict_dll_search() {
    #[cfg(windows)]
    {
        // Failure leaves the default search order. Not fatal, and nothing can be
        // shown yet: no window exists at this point.
        let _succeeded = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Open the executable file backing this running process, lock it with `FILE_SHARE_READ` only
/// (blocking rename, deletion, and write opens while the returned [`File`] stays alive), and
/// verify that the locked handle matches the kernel's current image path.
///
/// Unlike [`std::env::current_exe`] (`GetModuleFileNameW`), which reads the path cached in the
/// PEB at process creation and can be fooled if an unprivileged process renames the `.exe` after
/// UAC and drops a decoy at the old name, `QueryFullProcessImageNameW` asks the kernel for the
/// live path of the running image. Comparing the native NT path (`\Device\...`) of the locked
/// handle against the kernel's live native NT image path while rename/delete sharing is denied
/// ensures no other file can stand in for the running image.
pub fn open_running_executable() -> io::Result<(File, PathBuf)> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::fs::OpenOptions;
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::fs::OpenOptionsExt;

        let mut last_error = None;
        for _ in 0..MAX_SELF_OPEN_ATTEMPTS {
            let live_win32 = query_process_image_name(PROCESS_NAME_WIN32)?;
            let path = PathBuf::from(OsString::from_wide(&live_win32));
            let file = match OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // Renamed between querying the live path and opening it; retry.
                    last_error = Some(error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            // While `file` is open with `FILE_SHARE_READ` only, nothing can rename, delete,
            // or overwrite it, so matching its final NT path against the kernel's live image
            // NT path proves this handle refers to the exact running executable.
            let handle_nt = final_nt_path(&file)?;
            let running_nt = query_process_image_name(PROCESS_NAME_NATIVE)?;
            if utf16_eq_ignore_case(&handle_nt, &running_nt) {
                return Ok((file, path));
            }
        }
        Err(last_error.unwrap_or_else(|| {
            io::Error::other(
                "the running executable was moved or replaced before it could be locked",
            )
        }))
    }
    #[cfg(not(windows))]
    {
        let path = std::env::current_exe()?;
        let file = File::open(&path)?;
        Ok((file, path))
    }
}

#[cfg(windows)]
fn query_process_image_name(flags: u32) -> io::Result<Vec<u16>> {
    let mut capacity = INITIAL_PATH_UTF16;
    loop {
        let mut buffer = vec![0_u16; capacity];
        let mut size = u32::try_from(buffer.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable path length overflow",
            )
        })?;
        // SAFETY: `GetCurrentProcess()` returns the valid current-process pseudo-handle, and
        // `buffer` has writable capacity for `size` `u16` elements (including the trailing NUL).
        let ok = unsafe {
            QueryFullProcessImageNameW(GetCurrentProcess(), flags, buffer.as_mut_ptr(), &mut size)
        };
        if ok != 0 {
            let written = usize::try_from(size).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "executable path length overflow",
                )
            })?;
            buffer.truncate(written.min(buffer.len()));
            return Ok(buffer);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER) && capacity < MAX_PATH_UTF16 {
            capacity = capacity.saturating_mul(2).min(MAX_PATH_UTF16);
            continue;
        }
        return Err(error);
    }
}

#[cfg(windows)]
fn final_nt_path(file: &File) -> io::Result<Vec<u16>> {
    use std::os::windows::io::AsRawHandle;

    let handle = file.as_raw_handle();
    let mut capacity = INITIAL_PATH_UTF16;
    loop {
        let mut buffer = vec![0_u16; capacity];
        let buf_len = u32::try_from(buffer.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "final path length overflow")
        })?;
        // SAFETY: `handle` is borrowed from the live `File` for the duration of this call, and
        // `buffer` has writable capacity for `buf_len` `u16` elements.
        let returned = unsafe {
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buf_len, VOLUME_NAME_NT)
        };
        if returned == 0 {
            return Err(io::Error::last_os_error());
        }
        let len = usize::try_from(returned).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "final path length overflow")
        })?;
        if len < buffer.len() {
            buffer.truncate(len);
            return Ok(buffer);
        }
        if len > MAX_PATH_UTF16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "executable path exceeds Windows limit",
            ));
        }
        capacity = len;
    }
}

#[cfg(any(windows, test))]
fn utf16_eq_ignore_case(left: &[u16], right: &[u16]) -> bool {
    #[derive(PartialEq, Eq)]
    enum Unit {
        Char(char),
        Surrogate(u16),
    }

    fn units(slice: &[u16]) -> impl Iterator<Item = Unit> + '_ {
        char::decode_utf16(slice.iter().copied()).flat_map(|decoded| match decoded {
            Ok(ch) => ch.to_lowercase().map(Unit::Char).collect::<Vec<_>>(),
            Err(err) => vec![Unit::Surrogate(err.unpaired_surrogate())],
        })
    }

    units(left).eq(units(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_comparison_handles_unicode_case_and_surrogates() {
        let a: Vec<u16> = r"\Device\HarddiskVolume3\Über\App.EXE"
            .encode_utf16()
            .collect();
        let b: Vec<u16> = r"\device\harddiskvolume3\über\app.exe"
            .encode_utf16()
            .collect();
        assert!(utf16_eq_ignore_case(&a, &b));

        let c = [0xD800_u16, b'A' as u16];
        let d = [0xD801_u16, b'a' as u16];
        assert!(!utf16_eq_ignore_case(&c, &d));
        let e = [0xD800_u16, b'a' as u16];
        assert!(utf16_eq_ignore_case(&c, &e));
    }

    #[cfg(windows)]
    #[test]
    fn open_running_executable_locks_the_live_image() -> io::Result<()> {
        use std::fs::OpenOptions;

        let (file, path) = open_running_executable()?;
        assert!(path.is_file());
        assert!(file.metadata()?.len() > 0);
        // `FILE_SHARE_READ` denies write opens while the handle is held.
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        // Additional read-only opens (such as Authenticode signature verification) still succeed.
        let second = File::open(&path)?;
        assert_eq!(second.metadata()?.len(), file.metadata()?.len());
        Ok(())
    }
}
