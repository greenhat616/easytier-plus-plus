use super::*;
mod recovery;
use crate::{Listener, OsGroupId, PeerIdentity};
use futures_util::future::{Either, select};
use nix::unistd::{Gid, Group, Uid};
use std::{
    ffi::CString,
    fs::{self, DirBuilder, Metadata},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    },
    path::Component,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::watch,
};

pub(super) fn current_user() -> io::Result<OsUserId> {
    Ok(OsUserId::UnixUid(Uid::effective().as_raw()))
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod os;

pub use os::user_runtime_dir;

fn path(endpoint: &Endpoint) -> io::Result<&Path> {
    let Endpoint::UnixSocket(path) = endpoint else {
        return Err(invalid("expected a Unix domain socket"));
    };
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(invalid(
            "expected an absolute socket path without parent traversal",
        ));
    }
    Ok(path)
}

/// Resolve each link before moving to the next component. Checking just
/// the final path would miss replaceable directories between two links.
fn service_directory(path: &Path, links: &mut u8) -> io::Result<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return Err(denied("untrusted service socket path"));
    }
    let mut dir = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => continue,
            Component::ParentDir => {
                dir.pop();
                continue;
            }
            Component::Normal(name) => dir.push(name),
            Component::Prefix(_) => return Err(denied("untrusted service socket path")),
        }
        let meta = fs::symlink_metadata(&dir)?;
        if meta.uid() != 0 {
            return Err(denied("untrusted service socket path"));
        }
        if meta.is_symlink() {
            *links = links
                .checked_sub(1)
                .ok_or_else(|| denied("untrusted service socket path"))?;
            let target = fs::read_link(&dir)?;
            dir.pop();
            dir = service_directory(&dir.join(target), links)?;
            continue;
        }
        let admin = meta.gid() == 0 || (cfg!(target_os = "macos") && meta.gid() == 80);
        if !meta.is_dir() || meta.mode() & 0o002 != 0 || (meta.mode() & 0o020 != 0 && !admin) {
            return Err(denied("untrusted service socket path"));
        }
    }
    Ok(dir)
}

/// The socket parent is ours. System ancestors may be managed by an admin group.
fn directory_chain(path: &Path, uid: u32, form: HostForm) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| invalid("missing socket parent"))?;
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o022 != 0 {
        return Err(denied("untrusted socket directory"));
    }
    if form == HostForm::Service {
        service_directory(dir, &mut 40)?;
    }
    if form == HostForm::User {
        if m.mode() & 0o077 != 0 {
            return Err(denied("user socket requires a private directory"));
        }
        #[cfg(target_os = "linux")]
        {
            let runtime = os::runtime_base().unwrap_or_else(user_runtime_dir);
            if !runtime.is_absolute() || !dir.starts_with(&runtime) {
                return Err(denied("user socket outside runtime directory"));
            }
            let root = fs::symlink_metadata(runtime)?;
            if !root.is_dir() || root.uid() != uid || root.mode() & 0o022 != 0 {
                return Err(denied("invalid user runtime directory"));
            }
        }
    }
    Ok(())
}

fn socket_identity(path: &Path, form: HostForm) -> io::Result<(u64, u64)> {
    let uid = if form == HostForm::Service {
        0
    } else {
        Uid::effective().as_raw()
    };
    directory_chain(path, uid, form)?;
    let m = fs::symlink_metadata(path)?;
    if m.uid() != uid || !m.file_type().is_socket() {
        return Err(denied("unexpected socket type or owner"));
    }
    Ok(inode(&m))
}

fn inode(m: &Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}

struct Published {
    form: HostForm,
    path: PathBuf,
    id: (u64, u64),
}
impl Published {
    fn still_owned(&self) -> bool {
        socket_identity(&self.path, self.form).is_ok_and(|id| id == self.id)
    }
}
impl Drop for Published {
    fn drop(&mut self) {
        if self.still_owned() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

// A socket bound directly at the public name would initially have the
// process umask and possibly an inherited ACL. Stage it in a private
// directory, apply the complete policy, then publish in one filesystem op.
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("s"));
        let _ = fs::remove_dir(&self.0);
    }
}
fn stage(path: &Path, policy: &ListenerPolicy) -> io::Result<(Stage, UnixListener, (u64, u64))> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap();
    let stage = loop {
        let temp = dir.join(format!(
            ".i{:x}.{:x}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match DirBuilder::new().mode(0o700).create(&temp) {
            Ok(()) => break Stage(temp),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let temp = stage.0.join("s");
    let listener = UnixListener::bind(&temp)?;
    let group = match policy.unix_group.as_ref() {
        None => None,
        Some(name) => Some(
            Group::from_name(name)?
                .ok_or_else(|| invalid("unknown socket group"))?
                .gid,
        ),
    };
    let mut users = Vec::new();
    for id in &policy.allow_users {
        let OsUserId::UnixUid(id) = id else {
            return Err(invalid("expected Unix uid"));
        };
        users.push(*id);
    }
    let mut groups = Vec::new();
    for id in &policy.allow_groups {
        let OsGroupId::UnixGid(id) = id else {
            return Err(invalid("expected Unix gid"));
        };
        groups.push(*id);
    }
    if let Some(group) = group {
        nix::unistd::chown(&temp, None, Some(group))?;
    }
    fs::set_permissions(
        &temp,
        fs::Permissions::from_mode(if group.is_some() { 0o660 } else { 0o600 }),
    )?;
    os::set_acl(
        &CString::new(temp.as_os_str().as_bytes())?,
        group,
        users,
        groups,
    )?;
    Ok((stage, listener, inode(&fs::symlink_metadata(temp)?)))
}

struct State {
    endpoint: Published,
    change: watch::Sender<Arc<UnixListener>>,
}

#[derive(Clone)]
pub struct PolicyHandle(Weak<Mutex<State>>);
impl PolicyHandle {
    /// Atomically publish the new mode, owning group and named ACLs and
    /// wake accept even when it is waiting on the previous socket. Clients
    /// must reconnect on ECONNRESET or ECONNREFUSED during the swap. An old
    /// backlog can outlive publication but cannot guarantee request delivery.
    pub fn update(&self, policy: &ListenerPolicy) -> io::Result<()> {
        let state = self.0.upgrade().ok_or(io::ErrorKind::NotConnected)?;
        let mut state = state
            .lock()
            .map_err(|_| io::Error::other("socket policy lock poisoned"))?;
        if !state.endpoint.still_owned() {
            return Err(denied("socket endpoint was replaced"));
        }
        let (staged, listener, id) = stage(&state.endpoint.path, policy)?;
        if !state.endpoint.still_owned() {
            return Err(denied("socket endpoint was replaced"));
        }
        fs::rename(staged.0.join("s"), &state.endpoint.path)?;
        state.endpoint.id = id;
        state.change.send_replace(Arc::new(listener));
        Ok(())
    }
}

pub struct LocalListener {
    active: Arc<UnixListener>,
    state: Arc<Mutex<State>>,
    change: watch::Receiver<Arc<UnixListener>>,
}

impl LocalListener {
    pub(super) fn bind_native(
        form: HostForm,
        endpoint: &Endpoint,
        policy: &ListenerPolicy,
    ) -> io::Result<Self> {
        Self::publish(form, endpoint, policy, false)
    }
    pub(super) fn bind_locked(
        form: HostForm,
        endpoint: &Endpoint,
        policy: &ListenerPolicy,
    ) -> io::Result<Self> {
        Self::publish(form, endpoint, policy, true)
    }
    fn publish(
        form: HostForm,
        endpoint: &Endpoint,
        policy: &ListenerPolicy,
        recover: bool,
    ) -> io::Result<Self> {
        let path = path(endpoint)?;
        let uid = Uid::effective().as_raw();
        if form == HostForm::ElevatedSession {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the elevated session host is Windows-only",
            ));
        }
        if form == HostForm::Service && uid != 0 {
            return Err(denied("service socket requires root"));
        }
        directory_chain(path, uid, form)?;
        let (staged, listener, id) = stage(path, policy)?;
        if recover {
            recovery::recover(path, uid)?;
        }
        fs::hard_link(staged.0.join("s"), path)?;
        let endpoint = Published {
            form,
            path: path.to_owned(),
            id,
        };
        let active = Arc::new(listener);
        let (sender, change) = watch::channel(active.clone());
        Ok(Self {
            active,
            state: Arc::new(Mutex::new(State {
                endpoint,
                change: sender,
            })),
            change,
        })
    }
    pub fn policy_handle(&self) -> PolicyHandle {
        PolicyHandle(Arc::downgrade(&self.state))
    }
}

#[async_trait::async_trait]
impl Listener for LocalListener {
    async fn accept(&mut self) -> io::Result<(BoxConn, PeerIdentity)> {
        loop {
            // Prioritize a ready accept, including the old listener's bounded
            // backlog after rename. Once it would block, switch to the newest
            // published listener without waiting for a connection on the old one.
            match select(
                Box::pin(self.active.accept()),
                Box::pin(self.change.changed()),
            )
            .await
            {
                Either::Left((result, _)) => {
                    let (stream, _) = result?;
                    let peer = os::peer(&stream)?;
                    return Ok((Box::new(stream), peer));
                }
                Either::Right((result, _)) => {
                    result.map_err(|_| io::ErrorKind::NotConnected)?;
                }
            }
            self.active = self.change.borrow_and_update().clone();
        }
    }
}

pub(super) async fn connect(
    endpoint: &Endpoint,
    expect: &ServerExpectation,
) -> io::Result<(BoxConn, ServerIdentity)> {
    let proof = proof(expect)?;
    let path = path(endpoint)?;
    let form = if proof.privileged {
        HostForm::Service
    } else {
        HostForm::User
    };
    // Nothing is connected or sent yet, so a host which is simply not there
    // is reported as such. Every other failure is a refusal.
    let id = socket_identity(path, form).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => error,
        _ => denied(error),
    })?;
    let stream = UnixStream::connect(path).await?;
    let peer = os::peer(&stream).map_err(denied)?;
    verify_user(proof, &peer.user, current_user()?, OsUserId::UnixUid(0))?;
    if id != socket_identity(path, form).map_err(denied)? {
        return Err(denied("socket changed during connect"));
    }
    #[cfg(target_os = "linux")]
    let exe = {
        if !proof.privileged && peer.user != current_user()? {
            return Err(denied("user host must run as the current user"));
        }
        os::verified_image(
            &expect.exe_dir,
            proof.privileged,
            peer.pid,
            os::pidfd(&stream),
        )?
    };
    #[cfg(target_os = "macos")]
    let exe = if let Some(expected) = std::env::var_os("ETD_PKG_EXPECT_PID") {
        // Installer probe only. Bind *every* reconnect to the launchd PID.
        // Never accept the normal unreadable-image fallback in this mode.
        if !proof.privileged
            || !Uid::effective().is_root()
            || expected.to_str().and_then(|s| s.parse().ok()) != Some(peer.pid)
        {
            return Err(denied("unexpected installer probe peer"));
        }
        let image = os::image(&stream, peer.pid).map_err(denied)?;
        let legacy = Path::new("/Library/Application Support/easytier-desk");
        if expect.exe_dir == legacy && path == legacy.join("run/host.sock") {
            verify_named_image(legacy, &image, "etd-host")?
        } else {
            verify_image(&expect.exe_dir, &image)?
        }
    } else {
        match os::image(&stream, peer.pid) {
            Ok(image) => verify_image(&expect.exe_dir, &image)?,
            Err(e)
                if proof.privileged
                    && matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                    ) =>
            {
                PathBuf::new()
            }
            Err(e) => return Err(denied(e)),
        }
    };
    Ok((Box::new(stream), ServerIdentity { peer, exe }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdListener;

    // The service form needs a root-owned directory chain, which these
    // system directories offer to an unprivileged test.
    #[cfg(target_os = "linux")]
    const ROOT_DIR: &str = "/usr";
    #[cfg(target_os = "macos")]
    const ROOT_DIR: &str = "/Library";

    async fn failure(socket: PathBuf, privileged: bool) -> io::ErrorKind {
        let expect = ServerExpectation {
            exe_dir: ROOT_DIR.into(),
            requirement: if privileged {
                ServerRequirement::Service
            } else {
                ServerRequirement::CurrentUser
            },
        };
        match connect(&Endpoint::UnixSocket(socket), &expect).await {
            Ok(_) => panic!("connected"),
            Err(error) => error.kind(),
        }
    }

    #[tokio::test]
    async fn a_missing_socket_is_not_found() {
        let socket = Path::new(ROOT_DIR).join("etd-no-such-host.sock");
        assert_eq!(failure(socket, true).await, io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn a_missing_directory_is_not_found() {
        let socket = Path::new(ROOT_DIR).join("etd-no-such-directory/host.sock");
        assert_eq!(failure(socket, true).await, io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn a_socket_with_a_wrong_owner_or_mode_stays_denied() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let socket = dir.join("host.sock");
        let _listener = StdListener::bind(&socket).unwrap();
        // Not owned by root, as the service form requires. (Root would own
        // it, so there is nothing to refuse then.)
        if !Uid::effective().is_root() {
            assert_eq!(
                failure(socket.clone(), true).await,
                io::ErrorKind::PermissionDenied
            );
        }
        // A user socket needs a private directory.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            failure(socket, false).await,
            io::ErrorKind::PermissionDenied
        );
    }
}
