//! Process hardening for the two elevated, signed-or-signable executables.
//!
//! This is the one place the workspace allows `unsafe_code`: the Windows `kernel32` / `ntdll`
//! calls below have no safe `std` wrappers (`SetDefaultDllDirectories` must run before anything
//! else can load a DLL, and `QueryFullProcessImageNameW` + `NtAreMappedFilesTheSame` let the
//! installer open, lock, and verify its exact backing image even across 8.3 short paths,
//! directory junctions, direct executable renames, or parent-directory renames).
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::path::PathBuf;

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

#[cfg(windows)]
const PROCESS_NAME_WIN32: u32 = 0;
#[cfg(windows)]
const VOLUME_NAME_DOS: u32 = 0x0000_0000;
#[cfg(windows)]
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
#[cfg(windows)]
const FILE_SHARE_READ: u32 = 0x0000_0001;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const PAGE_READONLY: u32 = 0x0000_0002;
#[cfg(windows)]
const FILE_MAP_READ: u32 = 0x0000_0004;
#[cfg(windows)]
const STATUS_SUCCESS: i32 = 0;
#[cfg(windows)]
const INITIAL_PATH_UTF16: usize = 512;
#[cfg(windows)]
const MAX_PATH_UTF16: usize = 32_768;
#[cfg(any(windows, test))]
const MAX_LEGACY_PATH_UTF16: usize = 260;
#[cfg(windows)]
const MAX_SELF_OPEN_ATTEMPTS: usize = 8;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    // Takes flags by value and touches no caller memory, so it is safe to call.
    safe fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    // Returns the constant pseudo-handle for the current process and touches no memory.
    safe fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut core::ffi::c_void;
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
    fn CreateFileMappingW(
        h_file: *mut core::ffi::c_void,
        lp_file_mapping_attributes: *mut core::ffi::c_void,
        fl_protect: u32,
        dw_maximum_size_high: u32,
        dw_maximum_size_low: u32,
        lp_name: *const u16,
    ) -> *mut core::ffi::c_void;
    fn MapViewOfFile(
        h_file_mapping_object: *mut core::ffi::c_void,
        dw_desired_access: u32,
        dw_file_offset_high: u32,
        dw_file_offset_low: u32,
        dw_number_of_bytes_to_map: usize,
    ) -> *mut core::ffi::c_void;
    fn UnmapViewOfFile(lp_base_address: *const core::ffi::c_void) -> i32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtAreMappedFilesTheSame(
        file_1_mapped_as_an_image: *const core::ffi::c_void,
        file_2_mapped_as_file: *const core::ffi::c_void,
    ) -> i32;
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
/// verify via `NtAreMappedFilesTheSame` that the locked handle backs the exact same kernel file
/// object (`SECTION_OBJECT_POINTERS`) as the running process image.
///
/// Unlike [`std::env::current_exe`] (`GetModuleFileNameW`), which reads the path cached in the
/// PEB at process creation, `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` follows live renames
/// of the executable, and comparing a 1-byte read-only mapping against `GetModuleHandleW(NULL)`
/// with `NtAreMappedFilesTheSame` works identically across 8.3 short paths (`RUNNER~1`),
/// directory junctions, direct file renames, and parent-directory renames — rejecting even a
/// byte-for-byte copy dropped as a decoy. The returned [`PathBuf`] is the canonical normalized
/// DOS path of the locked handle (`GetFinalPathNameByHandleW`).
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
            let candidate = PathBuf::from(OsString::from_wide(&live_win32));
            let file = match OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&candidate)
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
            // or overwrite it (or rename its parent folders). Verify the kernel backs both
            // this handle and our mapped executable image with the same file object.
            if is_same_as_running_image(&file)? {
                let verified_path = final_dos_path(&file)
                    .map(|wide| PathBuf::from(OsString::from_wide(&strip_verbatim_dos(&wide))))
                    .unwrap_or(candidate);
                return Ok((file, verified_path));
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
struct OwnedWinHandle(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid owned handle returned by `CreateFileMappingW`.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
struct MappedView(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for MappedView {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid view address returned by `MapViewOfFile`.
        unsafe {
            let _ = UnmapViewOfFile(self.0);
        }
    }
}

#[cfg(windows)]
fn is_same_as_running_image(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;

    // SAFETY: Passing NULL returns the base address of the current process's executable image.
    let image_base = unsafe { GetModuleHandleW(core::ptr::null()) };
    if image_base.is_null() {
        return Err(io::Error::last_os_error());
    }
    // Map only 1 byte (one 4 KiB page) so even a multi-gigabyte self-extracting installer
    // reserves almost no virtual address space during identity verification.
    // SAFETY: `file.as_raw_handle()` is borrowed from the live `File`; NULL attributes and name
    // create an unnamed read-only section object owned by `mapping`.
    let mapping_raw = unsafe {
        CreateFileMappingW(
            file.as_raw_handle(),
            core::ptr::null_mut(),
            PAGE_READONLY,
            0,
            1,
            core::ptr::null(),
        )
    };
    if mapping_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mapping = OwnedWinHandle(mapping_raw);
    // SAFETY: `mapping.0` is a valid read-only file mapping handle with length >= 1 byte.
    let view_raw = unsafe { MapViewOfFile(mapping.0, FILE_MAP_READ, 0, 0, 1) };
    if view_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let view = MappedView(view_raw);
    // SAFETY: Both `image_base` and `view.0` are live mapped views in the current process.
    let status = unsafe { NtAreMappedFilesTheSame(image_base, view.0) };
    Ok(status == STATUS_SUCCESS)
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
fn final_dos_path(file: &File) -> io::Result<Vec<u16>> {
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
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buf_len, VOLUME_NAME_DOS)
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

/// Remove `\\?\` (or turn `\\?\UNC\` into `\\`) when the resulting Win32 path fits below
/// `MAX_PATH`, keeping callers such as `Get-AuthenticodeSignature` on standard paths while
/// preserving extended-length syntax for paths at or above 260 UTF-16 code units.
#[cfg(any(windows, test))]
fn strip_verbatim_dos(wide: &[u16]) -> Vec<u16> {
    const BACKSLASH: u16 = b'\\' as u16;
    const QUESTION: u16 = b'?' as u16;
    const COLON: u16 = b':' as u16;

    if wide.len() >= 8
        && wide[..4] == [BACKSLASH, BACKSLASH, QUESTION, BACKSLASH]
        && wide[4].to_ascii_uppercase_u16() == b'U' as u16
        && wide[5].to_ascii_uppercase_u16() == b'N' as u16
        && wide[6].to_ascii_uppercase_u16() == b'C' as u16
        && wide[7] == BACKSLASH
    {
        let stripped_len = 2 + (wide.len() - 8);
        if stripped_len < MAX_LEGACY_PATH_UTF16 {
            let mut out = Vec::with_capacity(stripped_len);
            out.push(BACKSLASH);
            out.push(BACKSLASH);
            out.extend_from_slice(&wide[8..]);
            return out;
        }
    } else if wide.len() >= 7
        && wide[..4] == [BACKSLASH, BACKSLASH, QUESTION, BACKSLASH]
        && wide[5] == COLON
        && wide[6] == BACKSLASH
    {
        let stripped = &wide[4..];
        if stripped.len() < MAX_LEGACY_PATH_UTF16 {
            return stripped.to_vec();
        }
    }
    wide.to_vec()
}

#[cfg(any(windows, test))]
trait AsciiUpperU16 {
    fn to_ascii_uppercase_u16(self) -> u16;
}

#[cfg(any(windows, test))]
impl AsciiUpperU16 for u16 {
    fn to_ascii_uppercase_u16(self) -> u16 {
        if (b'a' as u16..=b'z' as u16).contains(&self) {
            self - 32
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_dos_normalizes_drive_and_unc_paths() {
        let to_wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let from_wide = |w: Vec<u16>| String::from_utf16_lossy(&w);

        assert_eq!(
            from_wide(strip_verbatim_dos(&to_wide(r"\\?\C:\Users\app.exe"))),
            r"C:\Users\app.exe"
        );
        assert_eq!(
            from_wide(strip_verbatim_dos(&to_wide(r"\\?\UNC\srv\share\app.exe"))),
            r"\\srv\share\app.exe"
        );
        assert_eq!(
            from_wide(strip_verbatim_dos(&to_wide(r"\\?\Volume{abc}\app.exe"))),
            r"\\?\Volume{abc}\app.exe"
        );
        let long = format!(r"\\?\C:\{}\app.exe", "a".repeat(260));
        assert_eq!(from_wide(strip_verbatim_dos(&to_wide(&long))), long);
    }

    #[cfg(windows)]
    #[test]
    fn open_running_executable_locks_and_verifies_the_live_image() -> io::Result<()> {
        use std::ffi::OsString;
        use std::fs::OpenOptions;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetShortPathNameW(
                lpsz_long_path: *const u16,
                lpsz_short_path: *mut u16,
                cch_buffer: u32,
            ) -> u32;
        }

        let (file, path) = open_running_executable()?;
        assert!(path.is_file());
        assert!(file.metadata()?.len() > 0);
        // `FILE_SHARE_READ` denies write opens while the handle is held.
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        // Additional read-only opens (including through an 8.3 short alias) match the live image.
        let second = File::open(&path)?;
        assert_eq!(second.metadata()?.len(), file.metadata()?.len());
        assert!(is_same_as_running_image(&second)?);

        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut short_buf = vec![0_u16; INITIAL_PATH_UTF16];
        // SAFETY: `wide` is NUL-terminated and `short_buf` has capacity `short_buf.len()`.
        let short_len = unsafe {
            GetShortPathNameW(
                wide.as_ptr(),
                short_buf.as_mut_ptr(),
                short_buf.len() as u32,
            )
        };
        if short_len > 0 && (short_len as usize) < short_buf.len() {
            let short_path = PathBuf::from(OsString::from_wide(&short_buf[..short_len as usize]));
            let via_short = File::open(&short_path)?;
            assert!(is_same_as_running_image(&via_short)?);
        }

        // An exact byte-for-byte copy is NOT the same backing file object and is rejected.
        struct RemoveOnDrop(PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let decoy = RemoveOnDrop(
            std::env::temp_dir().join(format!("wam-hardening-decoy-{}.exe", std::process::id())),
        );
        std::fs::copy(&path, &decoy.0)?;
        let decoy_file = File::open(&decoy.0)?;
        assert!(!is_same_as_running_image(&decoy_file)?);
        drop(decoy_file);
        Ok(())
    }
}
