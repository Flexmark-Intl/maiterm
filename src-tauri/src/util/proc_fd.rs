//! The files another process has open for writing (`written`).
//!
//! - macOS: `proc_pidfdinfo` `PROC_PIDFDVNODEPATHINFO`.
//! - Linux: `/proc/<pid>/fd/<fd>`, `/proc/<pid>/fdinfo/<fd>`.

use std::path::PathBuf;

/// The files `pid` has open for writing, lowest descriptor first. Empty when the process is gone
/// or not ours to read.
pub fn written(pid: u32) -> Vec<PathBuf> {
    list(pid).into_iter().filter_map(|fd| file(pid, fd)).filter(|f| f.1).map(|f| f.0).collect()
}

/// The file on `fd` and whether it is open for writing. None when it is closed or not a file.
#[cfg(target_os = "macos")]
fn file(pid: u32, fd: i32) -> Option<(PathBuf, bool)> {
    use std::os::unix::ffi::OsStrExt;

    // `<sys/proc_info.h>`; not in the libc crate.
    const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
    // `<sys/fcntl.h>`: the kernel's own flag, not `O_WRONLY` or `O_RDWR`.
    const FWRITE: u32 = 2;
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
    let writes = info.file.openflags & FWRITE != 0;
    (len > 0).then(|| (PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..len])), writes))
}

#[cfg(target_os = "linux")]
fn file(pid: u32, fd: i32) -> Option<(PathBuf, bool)> {
    let link = std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).ok()?;
    // The kernel marks a file removed since; macOS just goes on giving its path.
    let path = match link.to_str().and_then(|l| l.strip_suffix(" (deleted)")) {
        Some(was) => PathBuf::from(was),
        None => link,
    };
    // `flags:` is the open flags in octal; the low two bits are the access mode, 0 for read-only.
    let info = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}")).ok()?;
    let flags = info.lines().find_map(|l| l.strip_prefix("flags:"))?;
    Some((path, u32::from_str_radix(flags.trim(), 8).ok()? & 3 != 0))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn file(_pid: u32, _fd: i32) -> Option<(PathBuf, bool)> {
    None
}

/// `pid`'s open descriptors that could be files, lowest first. Empty when it can't be read.
#[cfg(target_os = "macos")]
fn list(pid: u32) -> Vec<i32> {
    let Ok(pid) = libc::c_int::try_from(pid) else { return Vec::new() };
    let one = std::mem::size_of::<libc::proc_fdinfo>();
    let mut fds = vec![libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; 128];
    loop {
        let size = fds.len() * one;
        // SAFETY: `fds` is `size` bytes long and the kernel writes at most `size` into it.
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size as libc::c_int)
        };
        let written = usize::try_from(written).unwrap_or(0);
        if written < size {
            fds.truncate(written / one);
            break;
        }
        // Full, so there may be more.
        fds.resize(fds.len() * 2, libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 });
    }
    let mut fds: Vec<i32> =
        fds.iter().filter(|f| f.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32).map(|f| f.proc_fd).collect();
    fds.sort_unstable();
    fds
}

#[cfg(target_os = "linux")]
fn list(pid: u32) -> Vec<i32> {
    let mut fds: Vec<i32> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    fds.sort_unstable();
    fds
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn list(_pid: u32) -> Vec<i32> {
    Vec::new()
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    #[test]
    fn only_files_open_for_writing_are_given() {
        let file = |kind: &str| std::env::temp_dir().join(format!("maiterm-fd-{kind}-{}", uuid::Uuid::new_v4()));
        let (read, write) = (file("read"), file("write"));
        std::fs::write(&read, "").unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdin(std::fs::File::open(&read).unwrap())
            .stdout(std::fs::File::create(&write).unwrap())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let given = super::written(child.id());
        let (stdin, closed) = (super::file(child.id(), 0), super::file(child.id(), 99));
        let _ = child.kill();
        let _ = child.wait();
        let (real_read, real_write) = (std::fs::canonicalize(&read).unwrap(), std::fs::canonicalize(&write).unwrap());
        let _ = (std::fs::remove_file(&read), std::fs::remove_file(&write));
        // Linux names the stderr pipe too (`pipe:[…]`).
        assert_eq!(given.iter().filter(|p| p.is_absolute()).collect::<Vec<_>>(), [&real_write]);
        assert_eq!(stdin, Some((real_read, false)));
        assert_eq!(closed, None);
        assert_eq!(super::written(child.id()), Vec::<std::path::PathBuf>::new(), "gone");
    }
}
