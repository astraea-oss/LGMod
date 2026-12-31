//! Free space, to refuse what cannot fit before it is written.
use anyhow::{Context, Result};
use std::{ffi::CString, io, os::unix::ffi::OsStrExt, path::Path};

/// Bytes that this user can still write to the filesystem of `path`.
pub fn free(path: &Path) -> Result<u64> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut status = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), status.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error()).context("Cannot check the free disk space");
    }
    let status = unsafe { status.assume_init() };
    Ok(status.f_bavail.saturating_mul(status.f_frsize))
}
