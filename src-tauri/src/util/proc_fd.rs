//! The file another process has open on one of its descriptors.
//!
//! - macOS: `proc_pidfdinfo` `PROC_PIDFDVNODEPATHINFO`.
//! - Linux: `/proc/<pid>/fd/<fd>`.
//!
//! None when the process is gone or not ours to read, or the descriptor is closed or not a file.

use std::path::PathBuf;

#[cfg(target_os = "macos")]
pub fn path(pid: u32, fd: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    // `<sys/proc_info.h>`; not in the libc crate.
    const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
    #[repr(C)]
    struct ProcFileInfo {
        openflags: u32,
        status: u32,
        offset: i64,
        kind: i32,
        guardflags: u32,
    }
    #[repr(C)]
    struct VnodeFdInfoWithPath {
        file: ProcFileInfo,
        vnode: libc::vnode_info_path,
    }

    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<VnodeFdInfoWithPath>::zeroed();
    let size = std::mem::size_of::<VnodeFdInfoWithPath>() as libc::c_int;
    // SAFETY: `info` is `size` zeroed bytes and the kernel writes at most `size` into it.
    let written = unsafe { libc::proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, info.as_mut_ptr().cast(), size) };
    if written != size {
        return None;
    }
    // SAFETY: plain integers and bytes, all of them written by the kernel.
    let info = unsafe { info.assume_init() };
    let raw = &info.vnode.vip_path;
    // SAFETY: the same bytes, seen as bytes.
    let bytes = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), std::mem::size_of_val(raw)) };
    let len = bytes.iter().position(|b| *b == 0)?;
    (len > 0).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..len])))
}

#[cfg(target_os = "linux")]
pub fn path(pid: u32, fd: i32) -> Option<PathBuf> {
    let link = std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).ok()?;
    // The kernel marks a file removed since; macOS just goes on giving its path.
    match link.to_str().and_then(|l| l.strip_suffix(" (deleted)")) {
        Some(was) => Some(PathBuf::from(was)),
        None => Some(link),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn path(_pid: u32, _fd: i32) -> Option<PathBuf> {
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    #[test]
    fn a_childs_open_file_is_named_and_a_pipe_is_not() {
        let file = std::env::temp_dir().join(format!("maiterm-fd-{}", uuid::Uuid::new_v4()));
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdout(std::fs::File::create(&file).unwrap())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (out, err, closed) = (super::path(child.id(), 1), super::path(child.id(), 2), super::path(child.id(), 99));
        let _ = child.kill();
        let _ = child.wait();
        let real = std::fs::canonicalize(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert_eq!(out, Some(real));
        assert!(err.is_none_or(|p| !p.is_absolute()));
        assert_eq!(closed, None);
        assert_eq!(super::path(child.id(), 1), None, "gone");
    }
}
