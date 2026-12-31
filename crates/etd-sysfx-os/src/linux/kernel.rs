//! Linux service kernels can recover another program's DNS files even with
//! Magic DNS disabled. Keep the resolver tree read-only for their lifetime.
use std::{fs, io, path::Path, ptr};

/// Called only on the dedicated process worker before spawning the kernel.
/// A private namespace dies with the worker and its children. No host mount
/// is changed, even if setup fails part way through.
pub fn prepare_kernel() -> io::Result<()> {
    // SAFETY: unshare takes only a flag and detaches the calling thread.
    if unsafe { libc::unshare(libc::CLONE_NEWNS) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let etc = c"/etc".as_ptr();
    // SAFETY: static NUL-terminated paths, unused arguments null. Break
    // propagation before creating any bind mounts in the new namespace.
    if unsafe {
        libc::mount(
            ptr::null(),
            c"/".as_ptr(),
            ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both paths are static C strings, bind ignores type and data.
    if unsafe {
        libc::mount(
            etc,
            etc,
            ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let attr = libc::mount_attr {
        attr_set: libc::MOUNT_ATTR_RDONLY,
        attr_clr: 0,
        propagation: 0,
        userns_fd: 0,
    };
    // SAFETY: the path and initialized mount_attr live through the call.
    // Recursive application covers separate mounts below /etc as well.
    if unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            libc::AT_FDCWD,
            etc,
            libc::AT_RECURSIVE,
            &attr,
            std::mem::size_of_val(&attr),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    check_recovery(Path::new("/etc"))
}

fn check_recovery(etc: &Path) -> io::Result<()> {
    let refused = || io::Error::other("external EasyTier DNS recovery pending");
    let store = etc.join(".easytier-dns");
    match fs::symlink_metadata(&store) {
        Ok(meta) if meta.is_dir() => {
            // A lock inode alone survives normal upstream cleanup.
            for name in ["original.conf", "recovery.json"] {
                match fs::symlink_metadata(store.join(name)) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                    Ok(_) => return Err(refused()),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(_) => return Err(refused()),
    }
    let path = etc.join("resolv.conf");
    match fs::symlink_metadata(&path) {
        // The startup recovery path skips symlinks including resolved's stub.
        Ok(meta) if meta.is_symlink() => Ok(()),
        Ok(meta) if meta.is_file() => {
            if fs::read(path)?.starts_with(b"# Configured by EasyTier Magic DNS") {
                return Err(refused());
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(refused()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_external_recovery_even_without_dns_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let etc = temp.path();
        let store = etc.join(".easytier-dns");
        fs::create_dir(&store).unwrap();
        fs::write(store.join("lock"), "").unwrap();
        check_recovery(etc).unwrap();
        for name in ["original.conf", "recovery.json"] {
            let path = store.join(name);
            fs::write(&path, "foreign").unwrap();
            assert_eq!(
                check_recovery(etc).unwrap_err().kind(),
                io::ErrorKind::Other
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");
            fs::remove_file(path).unwrap();
        }
        let path = etc.join("resolv.conf");
        fs::write(
            &path,
            "# Configured by EasyTier Magic DNS\nnameserver 127.0.0.53",
        )
        .unwrap();
        assert_eq!(
            check_recovery(etc).unwrap_err().kind(),
            io::ErrorKind::Other
        );
        fs::write(path, "nameserver 127.0.0.53").unwrap();
        check_recovery(etc).unwrap();
    }
}
