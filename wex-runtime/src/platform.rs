use std::{fs, io, path::Path};

#[cfg(not(windows))]
pub(crate) use std::fs::rename;

#[cfg(not(windows))]
pub(crate) fn sync_dir(path: impl AsRef<Path>) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(target_os = "linux")]
pub(crate) fn allocated(_: &Path, meta: &fs::Metadata) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().checked_mul(512).ok_or_else(|| io::Error::other("allocation overflow"))
}

#[cfg(windows)]
pub(crate) use win::*;

#[cfg(windows)]
mod win {
    use super::*;
    use std::{ffi::c_void, os::windows::{ffi::OsStrExt, io::AsRawHandle}, ptr};

    #[repr(C)]
    #[derive(Default)]
    struct StandardInfo {
        allocation: i64,
        end: i64,
        links: u32,
        deleted: u8,
        directory: u8,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all: *mut u64) -> i32;
        fn GetFileInformationByHandleEx(handle: *mut c_void, class: i32,
            info: *mut StandardInfo, size: u32) -> i32;
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }

    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
        if name.contains(&0) { return Err(io::ErrorKind::InvalidInput.into()); }
        name.push(0);
        Ok(name)
    }

    fn check(result: i32) -> io::Result<()> {
        if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub(crate) fn available(path: &Path) -> io::Result<u64> {
        let path = wide(path)?;
        let mut free = 0;
        // NUL-terminated directory and writable ULARGE_INTEGER. Other outputs optional.
        check(unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut()) })?;
        Ok(free)
    }

    pub(crate) fn allocated(path: &Path, _: &fs::Metadata) -> io::Result<u64> {
        let file = fs::File::open(path)?;
        let mut info = StandardInfo::default();
        // FileStandardInfo (1), live handle and matching FILE_STANDARD_INFO buffer.
        check(unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), 1,
            &mut info, std::mem::size_of::<StandardInfo>() as u32) })?;
        info.allocation.try_into().map_err(|_| io::Error::other("negative allocation"))
    }

    pub(crate) fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let from = wide(from.as_ref())?;
        let to = wide(to.as_ref())?;
        // Both buffers remain live. REPLACE_EXISTING | WRITE_THROUGH, no cross-volume copy.
        check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 1 | 8) })
    }

    // Windows has no equivalent directory fsync. Flush files before write-through moves.
    pub(crate) fn sync_dir(_: impl AsRef<Path>) -> io::Result<()> { Ok(()) }
}
