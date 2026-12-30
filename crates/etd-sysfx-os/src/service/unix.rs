use super::*;
use nix::unistd::{Group, Uid};
use std::{
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    process::Command,
};

const GROUP: &str = "easytierpp";
const GROUP_RECORD: &str = "installed-group";

#[cfg(target_os = "linux")]
const UNIT: &str = "/etc/systemd/system/edpp-host.service";
#[cfg(target_os = "linux")]
const LEGACY_UNIT: &str = "/etc/systemd/system/easytier-desk-host.service";
#[cfg(target_os = "linux")]
const UNIT_CONTENT: &str = "[Unit]\nDescription=Easytier++ Host\nAfter=network.target\n[Service]\nType=simple\nExecStart=/usr/local/lib/easytierpp/edpp-host run --mode service\nRestart=on-failure\nRuntimeDirectory=easytierpp\nRuntimeDirectoryMode=0755\nRuntimeDirectoryPreserve=yes\nKillMode=control-group\nDelegate=yes\n[Install]\nWantedBy=multi-user.target\n";
#[cfg(target_os = "macos")]
const UNIT: &str = "/Library/LaunchDaemons/edpp-host.plist";
#[cfg(target_os = "macos")]
const LEGACY_UNIT: &str = "/Library/LaunchDaemons/easytier-desk-host.plist";
#[cfg(target_os = "macos")]
const UNIT_CONTENT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>edpp-host</string><key>ProgramArguments</key><array><string>/Library/Application Support/easytierpp/edpp-host</string><string>run</string><string>--mode</string><string>service</string></array><key>RunAtLoad</key><true/><key>KeepAlive</key><true/></dict></plist>\n";

#[cfg(target_os = "linux")]
const PROGRAM: &str = "/usr/local/lib/easytierpp/edpp-host";

/// Check the main file even if an override currently hides its command.
#[cfg(target_os = "linux")]
fn accepted_unit(content: &str) -> bool {
    let mut service = false;
    let mut found = false;
    for line in content.lines().map(str::trim) {
        if line.starts_with(['#', ';']) {
            continue;
        }
        if line.ends_with('\\') {
            return false;
        }
        if line.starts_with('[') {
            service = line == "[Service]";
        } else if service
            && let Some((key, command)) = line.split_once('=')
            && key.trim() == "ExecStart"
        {
            if found || command.split_whitespace().next() != Some(PROGRAM) {
                return false;
            }
            found = true;
        }
    }
    found
}

/// Check what PID 1 loaded after merging all drop-ins. A command list,
/// alias, different fragment or unrecognised manager output is not ours.
#[cfg(target_os = "linux")]
fn effective_unit(properties: &str) -> io::Result<bool> {
    let property = |key: &str| {
        let mut values = properties.lines().filter_map(|line| line.strip_prefix(key));
        let first = values.next().ok_or_else(denied)?;
        if values.next().is_some() {
            return Err(denied());
        }
        Ok(first)
    };
    let start = property("ExecStart=")?;
    if property("Id=")? != "edpp-host.service"
        || property("LoadState=")? != "loaded"
        || property("FragmentPath=")? != UNIT
        || !start.starts_with(&format!("{{ path={PROGRAM} ; argv[]="))
        || start.matches("{ path=").count() != 1
    {
        return Err(denied());
    }
    match property("NeedDaemonReload=")? {
        "no" => Ok(false),
        "yes" => Ok(true),
        _ => Err(denied()),
    }
}

#[cfg(target_os = "linux")]
fn check_manager() -> io::Result<()> {
    let inspect = || {
        let output = Command::new("/usr/bin/systemctl")
            .args([
                "show",
                "--no-pager",
                "--full",
                "--property=Id,LoadState,FragmentPath,ExecStart,NeedDaemonReload",
                "edpp-host.service",
            ])
            .env_clear()
            .output()?;
        if !output.status.success() {
            return Err(other(format!("systemctl show failed: {}", output.status)));
        }
        effective_unit(std::str::from_utf8(&output.stdout).map_err(other)?)
    };
    if inspect()? {
        // A pending edit may change the executable. Verify both sides of
        // the reload before enabling, stopping or removing this service.
        invoke("/usr/bin/systemctl", &["daemon-reload"])?;
        if inspect()? {
            return Err(denied());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn launchd_identity(plist: &serde_json::Value) -> bool {
    const PROGRAM: &str = "/Library/Application Support/easytierpp/edpp-host";
    plist["Label"] == "edpp-host"
        && plist.get("Program").is_none_or(|p| p == PROGRAM)
        && plist["ProgramArguments"][0] == PROGRAM
}

#[cfg(target_os = "macos")]
fn accepted_unit(path: &Path) -> io::Result<bool> {
    // The system parser understands both binary and XML registrations.
    let output = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(path)
        .env_clear()
        .output()?;
    Ok(output.status.success()
        && launchd_identity(&serde_json::from_slice(&output.stdout).map_err(other)?))
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "untrusted service path or account",
    )
}
fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn protect_creation() {
    // Service state is private even when the installer inherited a permissive
    // user-session umask. The explicitly public install/run directories get
    // their exact mode in make(), after creation inside a trusted parent.
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
}

pub(super) fn elevated() -> io::Result<bool> {
    Ok(Uid::effective().is_root())
}
fn check(path: &Path, directory: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.uid() != 0
        || meta.mode() & 0o022 != 0
        || (if directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "untrusted service path {} (uid {}, gid {}, mode {:04o}, expected {})",
                path.display(),
                meta.uid(),
                meta.gid(),
                meta.mode() & 0o7777,
                if directory {
                    "directory"
                } else {
                    "regular file"
                }
            ),
        ));
    }
    Ok(())
}
/// Resolve each link before moving to the next component. Checking just
/// the final path would miss replaceable directories between two links.
fn service_directory(path: &Path, links: &mut u8) -> io::Result<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return Err(denied());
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
            Component::Prefix(_) => return Err(denied()),
        }
        let meta = fs::symlink_metadata(&dir)?;
        if meta.uid() != 0 {
            return Err(denied());
        }
        if meta.is_symlink() {
            *links = links.checked_sub(1).ok_or_else(denied)?;
            let target = fs::read_link(&dir)?;
            dir.pop();
            dir = service_directory(&dir.join(target), links)?;
            continue;
        }
        let admin = meta.gid() == 0 || (cfg!(target_os = "macos") && meta.gid() == 80);
        if !meta.is_dir() || meta.mode() & 0o002 != 0 || (meta.mode() & 0o020 != 0 && !admin) {
            return Err(denied());
        }
    }
    Ok(dir)
}

fn verify_parent(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or_else(denied)?;
    service_directory(parent, &mut 40).map(|_| ())
}

fn make(path: &Path, mode: u32) -> io::Result<()> {
    verify_parent(path)?;
    let mut builder = fs::DirBuilder::new();
    builder.mode(mode).create(path)?;
    // A newly created directory in a validated root-owned parent is ours.
    // Set its exact final group and mode rather than inheriting an installer
    // session umask or the parent directory's group (e.g. macOS admin).
    nix::unistd::chown(
        path,
        Some(Uid::from_raw(0)),
        Some(nix::unistd::Gid::from_raw(0)),
    )
    .map_err(other)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    check(path, true)
}
fn verify_tree(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        check(path, true)?;
        for entry in fs::read_dir(path)? {
            verify_tree(&entry?.path())?;
        }
    } else {
        check(path, false)?;
    }
    Ok(())
}

fn invoke(program: &str, args: &[&str]) -> io::Result<()> {
    let status = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(other(format!("{program} returned {status}")))
    }
}

#[cfg(target_os = "linux")]
pub fn group_id() -> io::Result<u32> {
    let group = Group::from_name(GROUP)
        .map_err(other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "service group missing"))?;
    Ok(group.gid.as_raw())
}

#[cfg(target_os = "macos")]
pub fn group_id() -> io::Result<u32> {
    // Query the local directory node itself, not libc's potentially stale
    // positive/negative cache. A successful listing without our exact name
    // proves absence; a failed lookup does not.
    let result = Command::new("/usr/bin/dscl")
        .args(["/Local/Default", "-list", "/Groups", "PrimaryGroupID"])
        .env_clear()
        .output()?;
    if !result.status.success() {
        return Err(other(format!(
            "local DirectoryService group listing failed: {}",
            result.status
        )));
    }
    let listing = String::from_utf8(result.stdout).map_err(other)?;
    let mut found = None;
    for line in listing.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some(GROUP) {
            continue;
        }
        let gid = fields
            .next()
            .ok_or_else(|| other("service group has no PrimaryGroupID"))?
            .parse::<u32>()
            .map_err(other)?;
        if found.replace(gid).is_some() {
            return Err(other("duplicate service group record"));
        }
    }
    found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "service group missing"))
}

fn group_exists() -> io::Result<bool> {
    match group_id() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

// DirectoryService may acknowledge a macOS group change before libc's
// group lookup cache observes it. Poll the actual identity rather than
// assuming acknowledgement means success or weakening group verification.
#[cfg(target_os = "macos")]
fn await_group(present: bool) -> io::Result<Option<u32>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let local = match group_id() {
            Ok(gid) => Some(gid),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if !present && local.is_none() {
            return Ok(None);
        }
        if present
            && local.is_some()
            && Group::from_name(GROUP)
                .map_err(other)?
                .map(|group| group.gid.as_raw())
                == local
        {
            return Ok(local);
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "DirectoryService did not publish the service group change",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn create_group(layout: &HostLayout, gid: u32) -> io::Result<()> {
    if group_exists()? || Group::from_name(GROUP).map_err(other)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "service group already exists",
        ));
    }
    // CLI installs already have a journaled reservation. A PKG needs the
    // same durable evidence before DirectoryService can create the group.
    if layout.is_packaged() {
        super::journal::save_json(&layout.state.join(GROUP_RECORD), &gid)?;
    }
    #[cfg(target_os = "linux")]
    invoke(
        "/usr/sbin/groupadd",
        &["--system", "--gid", &gid.to_string(), GROUP],
    )?;
    #[cfg(target_os = "macos")]
    invoke(
        "/usr/sbin/dseditgroup",
        &[
            "-o",
            "create",
            "-n",
            "/Local/Default",
            "-i",
            &gid.to_string(),
            GROUP,
        ],
    )?;
    #[cfg(target_os = "macos")]
    let observed = await_group(true)?.ok_or_else(denied)?;
    #[cfg(target_os = "linux")]
    let observed = group_id()?;
    if observed != gid {
        return Err(denied());
    }
    if !layout.is_packaged() {
        record_group(layout, gid)?;
    }
    Ok(())
}

fn record_group(layout: &HostLayout, gid: u32) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut record = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(layout.state.join(GROUP_RECORD))?;
    write!(record, "{gid}")?;
    record.sync_all()?;
    Ok(())
}

fn recorded_gid(layout: &HostLayout) -> io::Result<u32> {
    let path = layout.state.join(GROUP_RECORD);
    check(&path, false)?;
    fs::read_to_string(path)?.parse::<u32>().map_err(other)
}

fn verify_group(layout: &HostLayout) -> io::Result<()> {
    if recorded_gid(layout)? != group_id()? {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn prepare_maintenance(layout: &HostLayout) -> io::Result<()> {
    if !elevated()? {
        return Err(denied());
    }
    protect_creation();
    if let Some(parent) = layout.maintenance.parent()
        && !parent.try_exists()?
    {
        make(parent, 0o755)?;
    }
    if !layout.maintenance.try_exists()? {
        match make(&layout.maintenance, 0o700) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    verify_parent(&layout.maintenance)?;
    check(&layout.maintenance, true)?;
    if fs::symlink_metadata(&layout.maintenance)?.mode() & 0o077 != 0 {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn preflight_new_install(layout: &HostLayout) -> io::Result<()> {
    if !elevated()? {
        return Err(denied());
    }
    let install = layout.executable.parent().ok_or_else(denied)?;
    let socket = layout.socket_dir.as_ref().ok_or_else(denied)?;
    // Check collisions before any creation. On macOS /var/lib may not exist.
    if layout.state.try_exists()?
        || install.try_exists()?
        || socket.try_exists()?
        || Path::new(UNIT).try_exists()?
        || (cfg!(target_os = "macos")
            && (group_exists()? || Group::from_name(GROUP).map_err(other)?.is_some()))
        || service_loaded()?
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "service installation paths or group already exist",
        ));
    }
    Ok(())
}

pub(super) fn preflight_install(layout: &HostLayout) -> io::Result<()> {
    preflight_new_install(layout)?;
    if Path::new(LEGACY_UNIT).try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a legacy EasyTier Desktop service (easytier-desk-host) is still installed; remove it first",
        ));
    }
    Ok(())
}

fn available_gid() -> io::Result<u32> {
    for candidate in 60000..65000 {
        if Group::from_gid(nix::unistd::Gid::from_raw(candidate))
            .map_err(other)?
            .is_none()
        {
            return Ok(candidate);
        }
    }
    Err(other("no available service group ID"))
}

pub(super) fn prepare_install(
    layout: &HostLayout,
    journal: &mut LifecycleJournal,
) -> io::Result<()> {
    preflight_install(layout)?;
    protect_creation();
    let mut source = super::running::RunningImage::open()?;
    let install = layout.executable.parent().ok_or_else(denied)?;
    let socket = layout.socket_dir.as_ref().ok_or_else(denied)?;
    journal.create(Resource::InstallDir, || make(install, 0o755))?;
    journal.create(Resource::StateDir, || make(&layout.state, 0o700))?;
    journal.create(Resource::RunDir, || make(&layout.run, 0o700))?;
    journal.create(Resource::CoreDir, || make(&layout.cores, 0o755))?;
    journal.create(Resource::SocketDir, || make(socket, 0o755))?;
    use std::os::unix::fs::OpenOptionsExt;
    journal.create(Resource::HostImage, || {
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&layout.executable)?;
        let digest = source.copy_to(&mut target)?;
        target.sync_all()?;
        drop(target);
        fs::set_permissions(&layout.executable, fs::Permissions::from_mode(0o755))?;
        if super::running::sha256_file(&layout.executable)? != digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the installed host image differs from the bytes copied",
            ));
        }
        Ok(())
    })?;
    // Record membership for validation, but no creation intent or removal
    // credential for a group supplied by the Linux administrator.
    #[cfg(target_os = "linux")]
    if group_exists()? {
        record_group(layout, group_id()?)?;
        return validate_service(layout);
    }
    // Reserve a concrete unused gid before group creation. A crash in the
    // create/record window can be rolled back only if both name and gid match.
    let gid = available_gid()?;
    journal.set_group_gid(gid)?;
    journal.create(Resource::Group, || create_group(layout, gid))?;
    validate_service(layout)
}

pub(super) fn validate_service(layout: &HostLayout) -> io::Result<()> {
    if !elevated()? {
        return Err(denied());
    }
    protect_creation();
    let install = layout.executable.parent().ok_or_else(denied)?;
    verify_parent(&layout.state)?;
    verify_parent(install)?;
    verify_tree(&layout.state)?;
    // The socket directory is managed by systemd/launchd and may contain
    // a live socket rather than ordinary files. Validate it separately.
    check(install, true)?;
    check(&layout.executable, false)?;
    verify_tree(&layout.cores)?;
    verify_group(layout)?;
    if let Some(socket) = &layout.socket_dir
        && socket.try_exists()?
    {
        verify_parent(socket)?;
        check(socket, true)?;
    }
    Ok(())
}

pub(super) fn validate_packaged_image(layout: &HostLayout) -> io::Result<()> {
    let install = layout.executable.parent().ok_or_else(denied)?;
    verify_parent(install)?;
    check(install, true)?;
    check(&layout.executable, false)?;
    let marker = install.join(super::PACKAGE_SERVICE_MARKER);
    check(&marker, false)?;
    if fs::metadata(&marker)?.len() != 0 {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn validate_packaged_cores(layout: &HostLayout) -> io::Result<()> {
    verify_tree(&layout.cores)
}

pub(super) fn validate_packaged_state(layout: &HostLayout) -> io::Result<()> {
    verify_parent(&layout.state)?;
    if fs::symlink_metadata(&layout.state)?.mode() & 0o077 != 0 {
        return Err(denied());
    }
    verify_tree(&layout.state)
}

pub(super) fn prepare_packaged_state(layout: &HostLayout, initializing: bool) -> io::Result<()> {
    if initializing && !layout.state.try_exists()? {
        make(&layout.state, 0o700)?;
    }
    validate_packaged_state(layout)?;
    if initializing && !layout.run.try_exists()? {
        make(&layout.run, 0o700)?;
    }
    check(&layout.run, true)?;
    if let Some(socket) = &layout.socket_dir {
        if !socket.try_exists()? {
            make(socket, 0o755)?;
        }
        verify_parent(socket)?;
        check(socket, true)?;
    }
    #[cfg(target_os = "macos")]
    {
        // The package owns launchd registration. The group and PF receipt
        // belong to this runtime and survive package repairs.
        if initializing && !group_exists()? {
            let record = layout.state.join(GROUP_RECORD);
            // An interrupted pre-atomic publication can leave an empty
            // file. Only start over while initializing with no live group.
            let gid = if record.try_exists()? && record.metadata()?.len() != 0 {
                let reserved = recorded_gid(layout)?;
                if Group::from_gid(nix::unistd::Gid::from_raw(reserved))
                    .map_err(other)?
                    .is_some()
                {
                    return Err(denied());
                }
                reserved
            } else {
                available_gid()?
            };
            create_group(layout, gid)?;
        }
        verify_group(layout)?;
        crate::macos::install_anchor(&layout.state)?;
    }
    if initializing {
        File::open(&layout.state)?.sync_all()?;
        File::open(layout.state.parent().ok_or_else(denied)?)?.sync_all()?;
    }
    Ok(())
}

fn check_registration(partial_install: bool) -> io::Result<bool> {
    let path = Path::new(UNIT);
    verify_parent(path)?;
    check(path, false)?;
    #[cfg(target_os = "linux")]
    let accepted = accepted_unit(&fs::read_to_string(path)?);
    #[cfg(target_os = "macos")]
    let accepted = accepted_unit(path)?;
    if !accepted && !(partial_install && UNIT_CONTENT.as_bytes().starts_with(&fs::read(path)?)) {
        return Err(denied());
    }
    #[cfg(target_os = "linux")]
    if accepted {
        check_manager()?;
    }
    Ok(accepted)
}

pub(super) fn register(layout: &HostLayout) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    validate_service(layout)?;
    let path = Path::new(UNIT);
    verify_parent(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)?;
    file.write_all(UNIT_CONTENT.as_bytes())?;
    file.sync_all()?;
    #[cfg(target_os = "linux")]
    {
        invoke("/usr/bin/systemctl", &["daemon-reload"])?;
        check_registration(false)?;
        invoke("/usr/bin/systemctl", &["enable", "edpp-host.service"])
    }
    #[cfg(target_os = "macos")]
    crate::macos::install_anchor(&layout.state)
}

fn service_loaded() -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        let output = Command::new("/usr/bin/systemctl")
            .args([
                "show",
                "--property=LoadState",
                "--value",
                "edpp-host.service",
            ])
            .env_clear()
            .output()?;
        if !output.status.success() {
            return Err(other(format!("systemctl query failed: {}", output.status)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim() != "not-found")
    }
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/bin/launchctl")
            .args(["print", "system/edpp-host"])
            .env_clear()
            .output()?;
        if output.status.success() {
            return Ok(true);
        }
        if output.status.code() == Some(113)
            || String::from_utf8_lossy(&output.stderr).contains("Could not find service")
        {
            return Ok(false);
        }
        Err(other(format!("launchctl query failed: {}", output.status)))
    }
}

pub(super) fn start(layout: &HostLayout) -> io::Result<()> {
    validate_service(layout)?;
    check_registration(false)?;
    #[cfg(target_os = "linux")]
    {
        // A host that kept failing (a new image rolled back by upgrade)
        // can leave the unit start-limited; clear that before starting.
        // Best effort: systemctl refuses it for a unit not loaded now.
        let _ = invoke("/usr/bin/systemctl", &["reset-failed", "edpp-host.service"]);
        invoke(
            "/usr/bin/systemctl",
            &["enable", "--now", "edpp-host.service"],
        )
    }
    #[cfg(target_os = "macos")]
    {
        if service_loaded()? {
            Ok(())
        } else {
            invoke("/bin/launchctl", &["bootstrap", "system", UNIT])
        }
    }
}

pub(super) fn stop_and_disable(_: &HostLayout) -> io::Result<()> {
    if !elevated()? {
        return Err(denied());
    }
    if !Path::new(UNIT).try_exists()? {
        return if service_loaded()? {
            Err(denied())
        } else {
            Ok(())
        };
    }
    check_registration(false)?;
    #[cfg(target_os = "linux")]
    {
        invoke(
            "/usr/bin/systemctl",
            &["disable", "--now", "edpp-host.service"],
        )
    }
    #[cfg(target_os = "macos")]
    {
        if service_loaded()? {
            invoke("/bin/launchctl", &["bootout", "system", UNIT])
        } else {
            Ok(())
        }
    }
}

pub(super) fn unregister(layout: &HostLayout, partial_install: bool) -> io::Result<()> {
    if !elevated()? {
        return Err(denied());
    }
    if Path::new(UNIT).try_exists()? {
        if check_registration(partial_install)? {
            stop_and_disable(layout)?;
        }
        #[cfg(target_os = "macos")]
        {
            if service_loaded()? {
                return Err(other("launchd service is still loaded"));
            }
            crate::macos::uninstall_anchor(&layout.state, partial_install)?;
        }
        fs::remove_file(UNIT)?;
    }
    #[cfg(target_os = "linux")]
    invoke("/usr/bin/systemctl", &["daemon-reload"])?;
    Ok(())
}

pub(super) fn remove_ipc_dir(layout: &HostLayout) -> io::Result<()> {
    if let Some(socket) = &layout.socket_dir
        && socket.try_exists()?
    {
        verify_parent(socket)?;
        check(socket, true)?;
        // The IPC adapter has already removed only proven stale sockets and
        // stages. Do not recursively delete any unrecognized leftover.
        fs::remove_dir(socket)?;
    }
    Ok(())
}
pub(super) fn remove_group(_: &HostLayout, gid: Option<u32>) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if gid.is_none() {
        return Ok(());
    }
    let observed = match group_id() {
        Ok(value) => value,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if Some(observed) != gid {
        return Err(denied());
    }
    #[cfg(target_os = "linux")]
    invoke("/usr/sbin/groupdel", &[GROUP])?;
    #[cfg(target_os = "macos")]
    {
        invoke(
            "/usr/sbin/dseditgroup",
            &["-o", "delete", "-q", "-n", "/Local/Default", GROUP],
        )?;
        let _ = await_group(false)?;
    }
    Ok(())
}
fn remove_owned_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    verify_parent(path)?;
    verify_tree(path)?;
    fs::remove_dir_all(path)
}
pub(super) fn remove_state(layout: &HostLayout) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if layout.is_packaged() && layout.state.try_exists()? {
        crate::macos::uninstall_anchor(&layout.state, true)?;
        let record = layout.state.join(GROUP_RECORD);
        if record.try_exists()? && (record.metadata()?.len() != 0 || group_exists()?) {
            remove_group(layout, Some(recorded_gid(layout)?))?;
        }
    }
    remove_owned_tree(&layout.state)?;
    if layout.is_packaged() {
        File::open(layout.state.parent().ok_or_else(denied)?)?.sync_all()?;
    }
    Ok(())
}
pub(super) fn remove_install(layout: &HostLayout) -> io::Result<()> {
    remove_owned_tree(layout.executable.parent().ok_or_else(denied)?)
}
// Upgrade (PK1).
fn image_check(path: &Path) -> io::Result<()> {
    check(path, false)
}
fn image_seal(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}
fn image_paths(layout: &HostLayout) -> io::Result<super::image::ImagePaths> {
    let install = layout.executable.parent().ok_or_else(denied)?;
    verify_parent(install)?;
    check(install, true)?;
    Ok(super::image::ImagePaths::of(&layout.executable))
}
pub(super) fn replace_host_image(layout: &HostLayout) -> io::Result<()> {
    validate_service(layout)?;
    let mut source = super::running::RunningImage::open()?;
    super::image::replace(
        &image_paths(layout)?,
        |out| source.copy_to(out),
        image_seal,
        image_check,
    )?;
    validate_service(layout)
}
pub(super) fn restore_host_image(layout: &HostLayout) -> io::Result<bool> {
    super::image::restore(&image_paths(layout)?, image_check)
}
pub(super) fn discard_host_backup(layout: &HostLayout) -> io::Result<()> {
    super::image::discard(&image_paths(layout)?, image_check)?;
    let saved = registration_backup(layout)?;
    for leftover in [saved.with_extension("tmp"), saved] {
        if fs::symlink_metadata(&leftover).is_ok() {
            check(&leftover, false)?;
            fs::remove_file(&leftover)?;
        }
    }
    Ok(())
}
/// The unit or plist an uncommitted upgrade replaced.
fn registration_backup(layout: &HostLayout) -> io::Result<PathBuf> {
    verify_parent(&layout.maintenance)?;
    check(&layout.maintenance, true)?;
    Ok(layout.maintenance.join("upgrade-registration"))
}
/// Atomically replace the unit with `content`, then reload systemd.
fn write_unit(content: &[u8]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = Path::new(UNIT);
    verify_parent(path)?;
    let staging = path.with_extension("etd-new");
    if fs::symlink_metadata(&staging).is_ok() {
        check(&staging, false)?;
        fs::remove_file(&staging)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&staging)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&staging, path)?;
    File::open(path.parent().ok_or_else(denied)?)?.sync_all()?;
    #[cfg(target_os = "linux")]
    invoke("/usr/bin/systemctl", &["daemon-reload"])?;
    Ok(())
}
fn hex_sha256(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
/// Upgrading the executable preserves the administrator's service settings.
/// Older interrupted upgrades may still have a journaled backup to restore.
pub(super) fn refresh_registration(
    layout: &HostLayout,
    _: &mut LifecycleJournal,
) -> io::Result<()> {
    validate_service(layout)?;
    check_registration(false).map(|_| ())
}
/// Put back the registration this upgrade saved; `Ok(false)` if it saved
/// none. A backup whose digest is not the journal's is never restored.
pub(super) fn restore_registration(
    layout: &HostLayout,
    journal: &LifecycleJournal,
) -> io::Result<bool> {
    let Some(expected) = journal.registration_backup() else {
        return Ok(false);
    };
    let saved = registration_backup(layout)?;
    if fs::symlink_metadata(&saved).is_err() {
        // Restored before an interruption: the unit already matches.
        check(Path::new(UNIT), false)?;
        if hex_sha256(&fs::read(UNIT)?) == expected {
            return Ok(true);
        }
        return Err(other("the saved service registration is missing"));
    }
    check(&saved, false)?;
    let content = fs::read(&saved)?;
    if hex_sha256(&content) != expected {
        return Err(other(
            "the saved service registration does not match this upgrade",
        ));
    }
    write_unit(&content)?;
    fs::remove_file(&saved)?;
    Ok(true)
}

pub(super) fn defer_install_removal(_: &HostLayout, _: &str) -> io::Result<Option<u32>> {
    Ok(None)
}
pub(super) fn deferred_worker_alive(_: u32) -> io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod registration_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_service_command_establishes_identity() {
        assert!(accepted_unit(&format!(
            "{UNIT_CONTENT}\n[Service]\nRestartSec=5"
        )));
        assert!(!accepted_unit(&UNIT_CONTENT.replace("[Service]", "[Unit]")));
        assert!(!accepted_unit(&format!(
            "{UNIT_CONTENT}\n[Service]\nExecStart=\nExecStart=/other"
        )));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn effective_identity_must_survive_drop_ins() {
        let start = format!(
            "ExecStart={{ path={PROGRAM} ; argv[]={PROGRAM} run --mode service ; ignore_errors=no ; }}"
        );
        let current = format!(
            "Id=edpp-host.service\nLoadState=loaded\nFragmentPath={UNIT}\n{start}\nNeedDaemonReload=no"
        );
        assert!(!effective_unit(&current).unwrap());
        assert!(effective_unit(&current.replace("Reload=no", "Reload=yes")).unwrap());
        for foreign in [
            current.replace(PROGRAM, "/other"),
            current.replace(UNIT, "/run/systemd/system/edpp-host.service"),
            current.replace("Id=edpp-host", "Id=another"),
            format!("{current}\n{start}"),
            current.replace(&start, &format!("{start} ; {start}")),
        ] {
            assert!(effective_unit(&foreign).is_err());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn launchd_requires_the_effective_program_and_label() {
        let mut plist = serde_json::json!({"Label":"edpp-host", "ProgramArguments":["/Library/Application Support/easytierpp/edpp-host","run"], "KeepAlive":false});
        assert!(launchd_identity(&plist));
        plist["Program"] = serde_json::json!("/other");
        assert!(!launchd_identity(&plist));
    }
}
