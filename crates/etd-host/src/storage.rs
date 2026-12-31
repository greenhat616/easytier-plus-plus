//! The repair index and manifest filesystem adapter. Index data is a hint,
//! never authorization for reclaim or kernel launch.
use anyhow::{Context, Result, bail};
use etd_contract::{HostMode, InstanceId};
use etd_sysfx::{InstallKey, LedgerError, RepairIndex, RepairIndexStore, StorageFault};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use etd_host_core::core_store::manifest::{
    CORE_FILE, MANIFEST_FILE, Manifest, ManifestEntry, TrustedBundle, check_bundle_directory,
    check_user_bundle_removal,
};

include!(concat!(env!("OUT_DIR"), "/trusted_cores.rs"));

pub fn trusted_cores(root: &Path) -> Result<HashMap<String, TrustedBundle>> {
    TRUSTED_CORES
        .iter()
        .map(|&(version, hash, files, signed)| {
            let bundle = trusted_bundle(hash, files, signed);
            Ok((version.to_string(), bundle_at(&root.join(hash), bundle)?))
        })
        .collect()
}

/// Windows x64 packages can omit WinDivert. The core hash names the same
/// directory in either case. Select the exact file set before verification,
/// keeping the embedded digest whenever the driver exists.
fn bundle_at(dir: &Path, mut bundle: TrustedBundle) -> Result<TrustedBundle> {
    const DRIVER: &str = "WinDivert64.sys";
    if cfg!(all(windows, target_arch = "x86_64")) && bundle.companions.contains_key(DRIVER) {
        match fs::symlink_metadata(dir.join(DRIVER)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                bundle.companions.remove(DRIVER);
            }
            Err(error) => return Err(error.into()),
            Ok(_) => (),
        }
    }
    Ok(bundle)
}

fn trusted_bundle(hash: &str, files: &[(&str, &str)], signed: &[(&str, &str)]) -> TrustedBundle {
    let pairs = |rows: &[(&str, &str)]| {
        rows.iter()
            .map(|&(name, digest)| (name.into(), digest.into()))
            .collect()
    };
    TrustedBundle {
        sha256: hash.into(),
        companions: pairs(files),
        check_sign: pairs(signed),
        signature: signature_check(),
    }
}

/// The signature check for `check_sign` kernel files: the signer pinned in
/// `cores.lock`, verified by the platform. None where nothing is pinned.
#[cfg(windows)]
fn signature_check() -> Option<etd_host_core::core_store::manifest::SignatureCheck> {
    use etd_host_core::core_store::{StoreError, manifest::SignatureCheck};
    use etd_sysfx_os::windows::authenticode::{SignerPin, verify};
    let (subject, ca_spki) = CORE_SIGNER?;
    let hex = |text: &str| -> [u8; 32] {
        std::array::from_fn(|i| {
            u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).expect("validated signer hash")
        })
    };
    let pin = SignerPin {
        subject_sha256: hex(subject),
        ca_spki_sha256: hex(ca_spki),
    };
    Some(SignatureCheck::new(move |file| {
        verify(file, &pin).map_err(|error| StoreError::Manifest(error.to_string()))
    }))
}
#[cfg(not(windows))]
fn signature_check() -> Option<etd_host_core::core_store::manifest::SignatureCheck> {
    None
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    install_key: [u8; 32],
    instances: Vec<String>,
}

pub struct FileIndex(PathBuf);
impl FileIndex {
    pub fn new(state: &Path) -> Self {
        Self(state.join("repair-index.json"))
    }
    pub fn initialize(&self, ledger_exists: bool) -> Result<InstallKey> {
        if let Some(index) = self.load()? {
            return Ok(index.install_key);
        }
        if ledger_exists {
            bail!(
                "repair index is missing from an existing installation; refusing to generate a replacement install key"
            );
        }
        let install_key = InstallKey(rand::random());
        self.store(&RepairIndex {
            install_key: install_key.clone(),
            instances: vec![],
        })?;
        Ok(install_key)
    }
}

fn ledger_io(error: impl std::fmt::Display) -> LedgerError {
    LedgerError::Unavailable(StorageFault::Io(error.to_string()))
}
impl RepairIndexStore for FileIndex {
    fn load(&self) -> Result<Option<RepairIndex>, LedgerError> {
        let file = match fs::File::open(&self.0) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ledger_io(error)),
        };
        let index: Index = serde_json::from_reader(file)
            .map_err(|_| LedgerError::Unreadable("invalid repair index".into()))?;
        Ok(Some(RepairIndex {
            install_key: InstallKey(index.install_key),
            instances: index.instances.into_iter().map(InstanceId).collect(),
        }))
    }
    fn store(&self, index: &RepairIndex) -> Result<(), LedgerError> {
        let wire = Index {
            install_key: index.install_key.0,
            instances: index
                .instances
                .iter()
                .map(|instance| instance.0.clone())
                .collect(),
        };
        atomic_json(&self.0, &wire).map_err(ledger_io)
    }
}

fn atomic_json(path: &Path, data: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("missing storage parent")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, data)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub fn initialize_manifest(root: &Path) -> Result<()> {
    let path = root.join(MANIFEST_FILE);
    if !path.try_exists()? {
        atomic_json(&path, &Manifest::default())?;
    }
    Ok(())
}

/// Verify the package's hash directories in place and update the inventory
/// in protected state when the embedded release table changes. The caller
/// holds the host lock and has verified the OS protection of both directories.
#[allow(
    dead_code,
    reason = "the packaged-service entry point is wired separately"
)]
pub async fn initialize_packaged_cores(cores: &Path, state: &Path) -> Result<()> {
    initialize_packaged_inventory(
        cores,
        state,
        TRUSTED_CORES,
        &etd_core_easytier::EasyTierDriver,
    )
    .await
}

async fn initialize_packaged_inventory(
    cores: &Path,
    state: &Path,
    table: &'static [TrustedCoreRow],
    driver: &dyn etd_core_api::CoreDriver,
) -> Result<()> {
    let cores = cores.to_owned();
    let state = state.to_owned();
    let (cores, manifest_path, current) = tokio::task::spawn_blocking(move || {
        anyhow::ensure!(plain_directory(&cores)?, "invalid package kernel directory");
        anyhow::ensure!(plain_directory(&state)?, "invalid package state directory");
        let cores = fs::canonicalize(cores)?;
        let state = fs::canonicalize(state)?;
        anyhow::ensure!(
            !state.starts_with(&cores) && !cores.starts_with(&state),
            "package kernel and state directories must be separate"
        );
        let manifest_path = state.join(MANIFEST_FILE);
        let current = match fs::symlink_metadata(&manifest_path) {
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.is_file() && !is_symlink_or_reparse_point(&metadata),
                    "invalid packaged kernel inventory file"
                );
                let manifest = read_manifest(&state)?;
                manifest.default_version.as_deref() == table.first().map(|row| row.0)
                    && manifest
                        .cores
                        .iter()
                        .map(|entry| (entry.version.as_str(), entry.sha256.as_str()))
                        .eq(table.iter().map(|row| (row.0, row.1)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        Ok::<_, anyhow::Error>((cores, manifest_path, current))
    })
    .await??;

    let mut manifest = Manifest::default();
    for &(version, sha, files, signed) in table {
        let dir = cores.join(sha);
        let (binary, bundle) = tokio::task::spawn_blocking(move || {
            let bundle = bundle_at(&dir, trusted_bundle(sha, files, signed))?;
            verify_directory(&dir, &bundle)
                .with_context(|| format!("packaged kernel {version}"))?;
            Ok::<_, anyhow::Error>((dir.join(CORE_FILE), bundle))
        })
        .await??;
        if !current {
            manifest
                .cores
                .push(identify_bundle(binary, bundle, version, driver).await?);
        }
    }
    if current {
        return Ok(());
    }
    manifest.default_version = manifest.cores.first().map(|entry| entry.version.clone());
    tokio::task::spawn_blocking(move || atomic_json(&manifest_path, &manifest)).await?
}

/// Portable bundles predate the hash layout. Fall back only when the hash
/// directory is absent; invalid entries are rejected by bundle verification.
fn import_source(bundle_root: &Path, version: &str, sha: &str) -> Result<PathBuf> {
    let cores = bundle_root.join("cores");
    let hashed = cores.join(sha);
    match fs::symlink_metadata(&hashed) {
        Ok(_) => Ok(hashed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(cores.join(version)),
        Err(error) => Err(error.into()),
    }
}

/// Identify a previously verified binary and recheck its bundle before
/// publishing the inventory entry.
async fn identify_bundle(
    binary: PathBuf,
    bundle: TrustedBundle,
    version: &str,
    driver: &dyn etd_core_api::CoreDriver,
) -> Result<ManifestEntry> {
    let descriptor = driver.identify(&binary).await?;
    anyhow::ensure!(
        descriptor.version == version,
        "bundled kernel version differs from embedded release table"
    );
    tokio::task::spawn_blocking(move || {
        verify_directory(
            binary.parent().context("missing kernel directory")?,
            &bundle,
        )?;
        Ok(ManifestEntry {
            version: descriptor.version,
            proto_revision: descriptor.proto_revision,
            sha256: bundle.sha256,
        })
    })
    .await?
}

/// Install only the target-specific build-time release inventory. Hash the
/// bytes inside the protected destination before identifying or publishing
/// the kernel. A caller's local manifest is never a trust source.
pub async fn install_bundled_cores(
    bundle_root: &Path,
    target: &Path,
    mode: HostMode,
) -> Result<()> {
    install_bundles(
        bundle_root,
        target,
        TRUSTED_CORES,
        mode,
        &etd_core_easytier::EasyTierDriver,
        etd_sysfx_os::driver_bundle_reference,
    )
    .await
}

async fn install_bundles(
    bundle_root: &Path,
    target: &Path,
    table: &[TrustedCoreRow],
    mode: HostMode,
    driver: &dyn etd_core_api::CoreDriver,
    driver_ref: impl Fn(&Path) -> Result<Option<String>, etd_sysfx_os::OsError>,
) -> Result<()> {
    let manifest_path = target.join(MANIFEST_FILE);
    anyhow::ensure!(
        !manifest_path.try_exists()?,
        "kernel inventory already exists"
    );
    let mut manifest = Manifest::default();
    let mut published = Vec::new();
    let result = async {
        for &(version, expected, files, signed) in table {
            let source = import_source(bundle_root, version, expected)?;
            let bundle = bundle_at(&source, trusted_bundle(expected, files, signed))?;
            let (staged, created) = stage_bundle_core(&source, target, &bundle)
                .with_context(|| format!("bundled core {version}"))?;
            if created {
                published.push(target.join(expected));
            }
            manifest
                .cores
                .push(identify_bundle(staged, bundle, version, driver).await?);
        }
        manifest.default_version = manifest.cores.first().map(|entry| entry.version.clone());
        atomic_json(&manifest_path, &manifest)
    }
    .await;
    if let Err(error) = result {
        // The manifest rename may have succeeded before a subsequent sync
        // failed. Do not leave a published inventory pointing at rolled-back
        // directories. This installer only operates on an absent inventory.
        if manifest_path.try_exists()? {
            fs::remove_file(&manifest_path).with_context(|| {
                format!("bundle install failed: {error:#}; could not roll back manifest")
            })?;
        }
        for dir in published.iter().rev() {
            // --version should not register a driver. Still, never remove
            // a published bundle if the OS cannot rule out a shared reference.
            if mode == HostMode::User {
                check_user_bundle_removal(dir).with_context(|| {
                    format!("bundle install failed: {error:#}; bundle retained")
                })?;
            } else if let Some(reference) = driver_ref(dir).with_context(|| {
                format!("bundle install failed: {error:#}; cannot determine driver references")
            })? {
                bail!("bundle install failed: {error:#}; bundle retained: {reference}");
            }
            fs::remove_dir_all(dir).with_context(|| {
                format!(
                    "bundle install failed: {error:#}; could not roll back {}",
                    dir.display()
                )
            })?;
        }
        return Err(error);
    }
    Ok(())
}

/// What an upgrade changed in the kernel store.
pub struct CoreMerge {
    /// SHA directories this upgrade created; removed again on rollback.
    pub published: Vec<PathBuf>,
    /// Versions dropped from the manifest because this build no longer
    /// trusts them. Their directories stay: live records may name them.
    pub dropped: Vec<String>,
}

/// `etd-host upgrade`: merge this build's release table into an existing
/// service kernel store. Kept entries must still match the embedded table;
/// rows already present are verified in place, missing ones are staged from
/// `<bundle_root>/cores/<sha256>/` or the legacy version directory. No SHA
/// directory is ever deleted here.
/// The previous manifest is saved to `backup` before the new one is
/// committed, so [`restore_manifest`] can undo the commit.
pub async fn upgrade_bundled_cores(
    bundle_root: &Path,
    target: &Path,
    backup: &Path,
) -> Result<CoreMerge> {
    merge_bundles(
        bundle_root,
        target,
        backup,
        TRUSTED_CORES,
        &etd_core_easytier::EasyTierDriver,
        etd_sysfx_os::driver_bundle_reference,
    )
    .await
}

fn read_manifest(target: &Path) -> Result<Manifest> {
    let file = fs::File::open(target.join(MANIFEST_FILE))
        .context("kernel inventory missing; reinstall the service")?;
    serde_json::from_reader(file).context("invalid kernel inventory")
}

/// The manifest an upgrade with `table` commits, or `None` if a row must
/// first be staged. Untrusted entries are dropped; the default becomes the
/// table's first version.
fn merged_manifest(old: &Manifest, table: &[TrustedCoreRow]) -> (Manifest, Vec<String>) {
    let trusted = |version: &str, sha: &str| {
        table
            .iter()
            .any(|&(row, expected, _, _)| row == version && expected == sha)
    };
    let (cores, dropped): (Vec<_>, Vec<_>) = old
        .cores
        .iter()
        .cloned()
        .partition(|entry| trusted(&entry.version, &entry.sha256));
    let default_version = table
        .first()
        .map(|&(version, _, _, _)| version.to_owned())
        .or_else(|| {
            old.default_version
                .clone()
                .filter(|version| cores.iter().any(|entry| &entry.version == version))
        });
    (
        Manifest {
            default_version,
            cores,
        },
        dropped.into_iter().map(|entry| entry.version).collect(),
    )
}

/// The store already holds exactly this build's release table, verified.
pub fn cores_current(target: &Path) -> Result<bool> {
    current_with(target, TRUSTED_CORES)
}

fn current_with(target: &Path, table: &[TrustedCoreRow]) -> Result<bool> {
    let old = read_manifest(target)?;
    let (merged, dropped) = merged_manifest(&old, table);
    let present = |&(version, expected, _, _): &TrustedCoreRow| {
        merged
            .cores
            .iter()
            .any(|entry| entry.version == version && entry.sha256 == expected)
    };
    if !dropped.is_empty()
        || merged.default_version != old.default_version
        || !table.iter().all(present)
    {
        return Ok(false);
    }
    for &(_, expected, files, signed) in table {
        let dir = target.join(expected);
        let bundle = bundle_at(&dir, trusted_bundle(expected, files, signed))?;
        if verify_directory(&dir, &bundle).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn merge_bundles(
    bundle_root: &Path,
    target: &Path,
    backup: &Path,
    table: &[TrustedCoreRow],
    driver: &dyn etd_core_api::CoreDriver,
    driver_ref: impl Fn(&Path) -> Result<Option<String>, etd_sysfx_os::OsError>,
) -> Result<CoreMerge> {
    let old = read_manifest(target)?;
    let (mut manifest, dropped) = merged_manifest(&old, table);
    let mut published = Vec::new();
    let result = async {
        for &(version, expected, files, signed) in table {
            let bundle = trusted_bundle(expected, files, signed);
            if manifest
                .cores
                .iter()
                .any(|entry| entry.version == version && entry.sha256 == expected)
            {
                let dir = target.join(expected);
                verify_directory(&dir, &bundle_at(&dir, bundle)?)
                    .with_context(|| format!("installed core {version}"))?;
                continue;
            }
            let source = import_source(bundle_root, version, expected)?;
            let bundle = bundle_at(&source, bundle)?;
            let (staged, created) = stage_bundle_core(&source, target, &bundle)
                .with_context(|| format!("bundled core {version}"))?;
            if created {
                published.push(target.join(expected));
            }
            manifest.cores.retain(|entry| entry.version != version);
            manifest
                .cores
                .push(identify_bundle(staged, bundle, version, driver).await?);
        }
        if serde_json::to_value(&manifest)? != serde_json::to_value(&old)? {
            atomic_json(backup, &old)?;
            atomic_json(&target.join(MANIFEST_FILE), &manifest)?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        // The manifest is the last write; a failure before it leaves the
        // previous inventory in place, a failure during it is undone here.
        restore_manifest(target, backup)
            .with_context(|| format!("upgrade failed: {error:#}; could not restore manifest"))?;
        remove_published(&published, &driver_ref)
            .with_context(|| format!("upgrade failed: {error:#}"))?;
        return Err(error);
    }
    Ok(CoreMerge { published, dropped })
}

/// Put back the manifest saved by an upgrade, if any, and drop the backup.
pub fn restore_manifest(target: &Path, backup: &Path) -> Result<bool> {
    let file = match fs::File::open(backup) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let manifest: Manifest =
        serde_json::from_reader(file).context("invalid saved kernel inventory")?;
    atomic_json(&target.join(MANIFEST_FILE), &manifest)?;
    discard_manifest_backup(backup)?;
    Ok(true)
}

pub fn discard_manifest_backup(backup: &Path) -> Result<()> {
    match fs::remove_file(backup) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// What tells whether a host wrote, and so possibly migrated, the ledger:
/// `user_version` is the schema version; a non-empty write-ahead log (its
/// size and modification time) means the main file's header may not be
/// current yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerHeader {
    pub user_version: u32,
    pub wal: Option<(u64, std::time::SystemTime)>,
}

impl LedgerHeader {
    /// Whether a host may have migrated the ledger between `self` and
    /// `after`: the schema version changed, or the write-ahead log did.
    pub fn maybe_migrated(&self, after: &LedgerHeader) -> bool {
        after.user_version != self.user_version || (after.wal.is_some() && after.wal != self.wal)
    }
}

/// Read without opening the database, so no migration can run. `None` if
/// there is no readable SQLite ledger.
pub fn ledger_header(state: &Path) -> Option<LedgerHeader> {
    use std::io::Read;
    let path = state.join("ledger.sqlite3");
    let mut header = [0u8; 64];
    fs::File::open(&path).ok()?.read_exact(&mut header).ok()?;
    if &header[..16] != b"SQLite format 3\0" {
        return None;
    }
    let user_version = u32::from_be_bytes([header[60], header[61], header[62], header[63]]);
    let wal = fs::metadata(state.join("ledger.sqlite3-wal"))
        .ok()
        .filter(|m| m.len() > 0)
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
    Some(LedgerHeader { user_version, wal })
}

/// What an upgrade that dropped `dropped` kernels must tell the user about
/// the host's kernel selection. Reads the ledger read-only (never migrates
/// it); if that is not possible the notice names no instances.
pub async fn kernel_selection_notice(state: &Path, dropped: &[String]) -> Option<String> {
    use etd_sysfx::{
        BootId, Ledger,
        sqlite::{OpenOptions, SqliteLedger},
    };
    if dropped.is_empty() {
        return None;
    }
    let generic = format!(
        "if the selected kernel was {}, instances will not start until another kernel is selected",
        dropped.join(" or ")
    );
    if !ledger_exists(state).unwrap_or(false) {
        return None;
    }
    let Ok(ledger) = SqliteLedger::open_with_options(
        state.join("ledger.sqlite3"),
        BootId("upgrade-diagnosis".into()),
        OpenOptions {
            read_only: true,
            ..Default::default()
        },
    )
    .await
    else {
        return Some(generic);
    };
    let read = async {
        let settings = ledger.settings().await?;
        let (_, desired) = ledger.desired().await?;
        Ok::<_, LedgerError>((settings.selected_core, desired))
    }
    .await;
    let _ = ledger.close().await;
    let Ok((selected, desired)) = read else {
        return Some(generic);
    };
    let selected = selected.filter(|version| dropped.contains(version))?;
    let running: Vec<String> = desired
        .iter()
        .filter(|instance| instance.desired == etd_contract::v1::Desired::Running as i32)
        .map(|instance| {
            let name = instance
                .spec
                .as_ref()
                .map(|spec| spec.display_name.as_str())
                .unwrap_or_default();
            if name.is_empty() {
                instance.instance_id.clone()
            } else {
                format!("{name} ({})", instance.instance_id)
            }
        })
        .collect();
    Some(if running.is_empty() {
        format!(
            "the selected kernel {selected} is no longer trusted; select another kernel before starting an instance"
        )
    } else {
        format!(
            "the selected kernel {selected} is no longer trusted; these instances will not start until another kernel is selected: {}",
            running.join(", ")
        )
    })
}

/// Remove SHA directories an upgrade created, newest first. A directory the
/// OS cannot rule out as a driver image source is kept and reported.
pub fn remove_published(
    published: &[PathBuf],
    driver_ref: &impl Fn(&Path) -> Result<Option<String>, etd_sysfx_os::OsError>,
) -> Result<()> {
    for dir in published.iter().rev() {
        if !dir.try_exists()? {
            continue;
        }
        if let Some(reference) = driver_ref(dir)
            .with_context(|| format!("cannot determine driver references of {}", dir.display()))?
        {
            bail!("kernel bundle {} retained: {reference}", dir.display());
        }
        fs::remove_dir_all(dir).with_context(|| format!("could not remove {}", dir.display()))?;
    }
    Ok(())
}

/// [`remove_published`] with the native driver reference query.
pub fn remove_published_bundles(published: &[PathBuf]) -> Result<()> {
    remove_published(published, &etd_sysfx_os::driver_bundle_reference)
}

fn is_hash_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn plain_directory(path: &Path) -> Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(metadata.is_dir() && !is_symlink_or_reparse_point(&metadata))
}

#[cfg(windows)]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn verify_directory(dir: &Path, bundle: &TrustedBundle) -> Result<()> {
    check_bundle_directory(dir, bundle)?;
    for (name, _) in bundle.files() {
        bundle
            .check_file(name, &fs::File::open(dir.join(name))?, "")
            .with_context(|| format!("{name} differs from the embedded release table"))?;
    }
    Ok(())
}

/// Reuse only exact, verified bundles after interruption. Validate the source
/// even on retry; never repair or delete an unexpected published directory.
fn stage_bundle_core(
    source: &Path,
    target: &Path,
    bundle: &TrustedBundle,
) -> Result<(PathBuf, bool)> {
    anyhow::ensure!(is_hash_name(&bundle.sha256), "invalid embedded hash");
    check_bundle_directory(source, bundle)?;
    let final_dir = target.join(&bundle.sha256);
    let final_file = final_dir.join(CORE_FILE);
    let stage = tempfile::tempdir_in(target)?;
    for (name, _) in bundle.files() {
        copy_verified_core(&source.join(name), &stage.path().join(name), bundle, name)?;
    }
    verify_directory(stage.path(), bundle)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            stage.path().join(CORE_FILE),
            fs::Permissions::from_mode(0o755),
        )?;
        fs::File::open(stage.path())?.sync_all()?;
    }
    match fs::symlink_metadata(&final_dir) {
        Ok(_) => {
            verify_directory(&final_dir, bundle)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&final_file, fs::Permissions::from_mode(0o755))?;
            }
            return Ok((final_file, false));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    fs::rename(stage.path(), &final_dir)?;
    let _ = stage.keep();
    Ok((final_file, true))
}

/// User-only startup recovery, under the user host lock. Keep manifest
/// members (or the embedded bundle candidates before first commit), remove
/// only unreferenced ordinary SHA directories.
pub fn cleanup_user_core_orphans(root: &Path) -> Result<()> {
    let live: std::collections::HashSet<String> = match fs::File::open(root.join(MANIFEST_FILE)) {
        Ok(file) => serde_json::from_reader::<_, Manifest>(file)?
            .cores
            .into_iter()
            .map(|entry| entry.sha256)
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => TRUSTED_CORES
            .iter()
            .map(|(_, hash, _, _)| hash.to_string())
            .collect(),
        Err(error) => return Err(error.into()),
    };
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str()
            && is_hash_name(name)
            && !live.contains(name)
        {
            anyhow::ensure!(
                plain_directory(&entry.path())?,
                "untrusted orphan kernel directory"
            );
            if let Err(error) = check_user_bundle_removal(&entry.path()) {
                tracing::warn!(path = %entry.path().display(), %error, "retaining orphan kernel bundle");
                continue;
            }
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn copy_verified_core(
    source: &Path,
    staged: &Path,
    bundle: &TrustedBundle,
    name: &str,
) -> Result<()> {
    let mut input = fs::File::open(source)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staged)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    drop(output);
    bundle
        .check_file(name, &fs::File::open(staged)?, "")
        .context("bundled kernel file differs from embedded release table")?;
    Ok(())
}

#[cfg(test)]
fn hash_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn manifest_exists(root: &Path) -> Result<bool> {
    Ok(root.join(MANIFEST_FILE).try_exists()?)
}

pub fn ledger_exists(state: &Path) -> Result<bool> {
    Ok(state.join("ledger.sqlite3").try_exists()?)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum NativeHistory {
    NeverEnabled,
    EnabledOrUnknown,
}

/// Monotonic per-installation history. After native adapters have been enabled,
/// the durable tombstone can never be reset by opening/losing the ledger.
/// Absence in an existing installation is conservatively unknown.
pub fn native_history(state: &Path, available: bool, fresh: bool) -> Result<bool> {
    let path = state.join("native-adapter-history.json");
    let was = match fs::File::open(&path) {
        Ok(file) => Some(
            serde_json::from_reader::<_, NativeHistory>(file)
                .context("invalid native adapter history")?,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let next =
        if available || was == Some(NativeHistory::EnabledOrUnknown) || (was.is_none() && !fresh) {
            NativeHistory::EnabledOrUnknown
        } else {
            NativeHistory::NeverEnabled
        };
    if was.as_ref() != Some(&next) {
        atomic_json(&path, &next)?;
    }
    Ok(next == NativeHistory::NeverEnabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, TrustedBundle) {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("bundle");
        let target = root.path().join("cores");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join(CORE_FILE), b"verified fixture").unwrap();
        fs::write(source.join("runtime.dll"), b"verified companion").unwrap();
        let hash = hash_file(&source.join(CORE_FILE)).unwrap();
        let companion = hash_file(&source.join("runtime.dll")).unwrap();
        (
            root,
            source,
            target,
            trusted_bundle(&hash, &[("runtime.dll", &companion)], &[]),
        )
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn both_windows_bundles_require_exact_pinned_files() {
        let (_root, dir, _, mut bundle) = fixture();
        let driver = dir.join("WinDivert64.sys");
        fs::write(&driver, b"pinned driver").unwrap();
        bundle
            .companions
            .insert("WinDivert64.sys".into(), hash_file(&driver).unwrap());
        let verify = || verify_directory(&dir, &bundle_at(&dir, bundle.clone())?);
        verify().unwrap();
        fs::write(&driver, b"modified").unwrap();
        assert!(verify().is_err());
        fs::remove_file(driver).unwrap();
        verify().unwrap();
        fs::write(dir.join("extra.sys"), b"unexpected").unwrap();
        assert!(verify().is_err());
        fs::remove_file(dir.join("extra.sys")).unwrap();
        fs::remove_file(dir.join("runtime.dll")).unwrap();
        assert!(verify().is_err());
    }

    #[test]
    fn retry_after_hash_directory_publish_before_manifest_commit() {
        let (_root, source, target, bundle) = fixture();
        let (staged, created) = stage_bundle_core(&source, &target, &bundle).unwrap();
        assert!(created);
        assert_eq!(
            fs::read(staged.parent().unwrap().join("runtime.dll")).unwrap(),
            b"verified companion"
        );
        assert_eq!(
            stage_bundle_core(&source, &target, &bundle).unwrap(),
            (staged.clone(), false)
        );
        fs::write(&staged, b"corrupt").unwrap();
        assert!(stage_bundle_core(&source, &target, &bundle).is_err());
        assert_eq!(fs::read(staged).unwrap(), b"corrupt");
        initialize_manifest(&target).unwrap();
        cleanup_user_core_orphans(&target).unwrap();
        assert!(!target.join(bundle.sha256).exists());
    }

    #[cfg(windows)]
    #[test]
    fn orphan_cleanup_preserves_nested_drivers_and_removes_ordinary_tree() {
        let (_root, _source, target, bundle) = fixture();
        let dir = target.join(&bundle.sha256);
        let nested = dir.join("nested").join("driver.SYS");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, b"fixture").unwrap();
        initialize_manifest(&target).unwrap();
        cleanup_user_core_orphans(&target).unwrap();
        assert!(nested.exists());
        fs::remove_file(&nested).unwrap();
        fs::write(nested.with_extension("dll"), b"fixture").unwrap();
        cleanup_user_core_orphans(&target).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn missing_extra_or_tampered_source_never_publishes() {
        for variant in 0..3 {
            let (_root, source, target, bundle) = fixture();
            match variant {
                0 => fs::remove_file(source.join("runtime.dll")).unwrap(),
                1 => fs::write(source.join("extra.dll"), b"extra").unwrap(),
                _ => fs::write(source.join("runtime.dll"), b"tampered").unwrap(),
            }
            assert!(stage_bundle_core(&source, &target, &bundle).is_err());
            assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        }
    }

    #[test]
    fn published_bundle_missing_extra_or_tampered_companion_is_rejected() {
        for variant in 0..3 {
            let (_root, source, target, bundle) = fixture();
            let (binary, _) = stage_bundle_core(&source, &target, &bundle).unwrap();
            let dir = binary.parent().unwrap();
            match variant {
                0 => fs::remove_file(dir.join("runtime.dll")).unwrap(),
                1 => fs::write(dir.join("extra.dll"), b"extra").unwrap(),
                _ => fs::write(dir.join("runtime.dll"), b"tampered").unwrap(),
            }
            assert!(stage_bundle_core(&source, &target, &bundle).is_err());
            assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        }
    }
    #[tokio::test]
    async fn install_commits_complete_bundle_only_and_rolls_back_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let bundle_root = root.path().join("image");
        let source = bundle_root.join("cores").join("9.9.9");
        let target = root.path().join("target");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join(CORE_FILE), b"verified fixture").unwrap();
        fs::write(source.join("runtime.dll"), b"verified companion").unwrap();
        const TABLE: &[TrustedCoreRow] = &[(
            "9.9.9",
            "f9adb7d924ed98c558040c910600d7363d749e7d20e8d355626edd53b4fb929f",
            &[(
                "runtime.dll",
                "5a76891725f3b6a5325dc17f0cef622fffb0b38794e1b0c7d9f2537ff73ad1fb",
            )],
            &[],
        )];
        let driver = etd_testkit::fakes::core::FakeCoreDriver::new();
        // The second, unavailable bundle forces rollback of the first bundle
        // before the manifest can be committed.
        let mut invalid = TABLE.to_vec();
        invalid.push((
            "another",
            "5a2fb8a8a81676b585a828720640469131e1bef8750f45304506f2615d9389ad",
            &[],
            &[],
        ));
        assert!(
            install_bundles(
                &bundle_root,
                &target,
                &invalid,
                HostMode::Service,
                &driver,
                |_| Ok(None)
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert!(
            install_bundles(
                &bundle_root,
                &target,
                &invalid,
                HostMode::User,
                &driver,
                |_| panic!("user rollback must not query drivers")
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert!(
            install_bundles(
                &bundle_root,
                &target,
                TABLE,
                HostMode::Service,
                &driver,
                |_| Ok(None)
            )
            .await
            .is_ok()
        );
        assert_eq!(
            fs::read(target.join(TABLE[0].1).join("runtime.dll")).unwrap(),
            b"verified companion"
        );
        assert!(manifest_exists(&target).unwrap());
    }

    const CORE_SHA: &str = "f9adb7d924ed98c558040c910600d7363d749e7d20e8d355626edd53b4fb929f";
    const COMPANION_SHA: &str = "5a76891725f3b6a5325dc17f0cef622fffb0b38794e1b0c7d9f2537ff73ad1fb";
    const OLD_SHA: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    #[tokio::test]
    async fn packaged_inventory_uses_verified_files_in_place() {
        use etd_host_core::core_store::{CoreSelector, CoreStore, manifest::ManifestCoreStore};
        use std::sync::Arc;

        const TABLE: &[TrustedCoreRow] =
            &[("9.9.9", CORE_SHA, &[("runtime.dll", COMPANION_SHA)], &[])];
        let (scratch, source, cores, bundle) = fixture();
        let state = scratch.path().join("state");
        fs::create_dir(&state).unwrap();
        let dir = cores.join(CORE_SHA);
        fs::rename(source, &dir).unwrap();
        let companion = dir.join("runtime.dll");
        let driver = Arc::new(etd_testkit::fakes::core::FakeCoreDriver::new());

        fs::write(&companion, b"tampered").unwrap();
        assert!(
            initialize_packaged_inventory(&cores, &state, TABLE, driver.as_ref())
                .await
                .is_err()
        );
        assert_eq!(fs::read_dir(&state).unwrap().count(), 0);

        fs::write(&companion, b"verified companion").unwrap();
        initialize_packaged_inventory(&cores, &state, TABLE, driver.as_ref())
            .await
            .unwrap();
        let manifest = state.join(MANIFEST_FILE);
        fs::File::options()
            .write(true)
            .open(&manifest)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let modified = fs::metadata(&manifest).unwrap().modified().unwrap();
        initialize_packaged_inventory(&cores, &state, TABLE, driver.as_ref())
            .await
            .unwrap();
        assert_eq!(
            fs::metadata(&manifest).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&cores).unwrap().count(), 1);
        assert!(state.join(MANIFEST_FILE).is_file());
        assert!(!cores.join(MANIFEST_FILE).exists());

        let store = ManifestCoreStore::new_packaged(
            cores.clone(),
            state.clone(),
            driver.clone(),
            HashMap::from([("9.9.9".into(), bundle)]),
        )
        .unwrap();
        let resolved = store.resolve(&CoreSelector::default()).await.unwrap();
        assert_eq!(
            resolved.binary,
            fs::canonicalize(dir.join(CORE_FILE)).unwrap()
        );
        let before = manifest_text(&state);
        let error = store.remove("9.9.9").await.unwrap_err();
        assert!(error.to_string().contains("system package manager"));
        assert_eq!(manifest_text(&state), before);
        assert_eq!(fs::read(&resolved.binary).unwrap(), b"verified fixture");

        fs::write(companion, b"tampered after initialization").unwrap();
        assert!(store.resolve(&CoreSelector::default()).await.is_err());

        // A changed package must verify before it can replace the inventory.
        const UPDATED: &[TrustedCoreRow] = &[("9.9.9", COMPANION_SHA, &[], &[])];
        let new_dir = cores.join(COMPANION_SHA);
        fs::create_dir(&new_dir).unwrap();
        let new_binary = new_dir.join(CORE_FILE);
        fs::write(&new_binary, b"bad update").unwrap();
        assert!(
            initialize_packaged_inventory(&cores, &state, UPDATED, driver.as_ref())
                .await
                .is_err()
        );
        assert_eq!(manifest_text(&state), before);
        fs::write(&new_binary, b"verified companion").unwrap();
        initialize_packaged_inventory(&cores, &state, UPDATED, driver.as_ref())
            .await
            .unwrap();
        assert_eq!(
            read_manifest(&state).unwrap().cores[0].sha256,
            COMPANION_SHA
        );
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn session_import_prefers_hash_layout_and_rejects_a_broken_hash_entry() {
        const TABLE: &[TrustedCoreRow] =
            &[("9.9.9", CORE_SHA, &[("runtime.dll", COMPANION_SHA)], &[])];
        let (scratch, source, target, _) = fixture();
        let image = scratch.path().join("image");
        let cores = image.join("cores");
        fs::create_dir_all(&cores).unwrap();
        let legacy = cores.join("9.9.9");
        fs::rename(source, &legacy).unwrap();
        let hash_dir = cores.join(CORE_SHA);
        fs::write(&hash_dir, b"unexpected file").unwrap();
        let driver = etd_testkit::fakes::core::FakeCoreDriver::new();
        let install = || {
            install_bundles(
                &image,
                &target,
                TABLE,
                HostMode::ElevatedSession,
                &driver,
                |_| Ok(None),
            )
        };
        assert!(install().await.is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        fs::remove_file(&hash_dir).unwrap();
        fs::rename(legacy, &hash_dir).unwrap();
        install().await.unwrap();
        assert!(target.join(CORE_SHA).join(CORE_FILE).is_file());
        assert!(hash_dir.join(CORE_FILE).is_file());
    }

    #[tokio::test]
    async fn release_upgrade_requires_reselection_only_for_an_explicit_old_kernel() {
        use etd_sysfx::{BootId, Change, Ledger, sqlite::SqliteLedger};
        use etd_testkit::conformance::ledger::changes;

        let old = Manifest {
            default_version: Some("2.7.1".into()),
            cores: vec![ManifestEntry {
                version: "2.7.1".into(),
                proto_revision: "0d9c52b1".into(),
                sha256: OLD_SHA.into(),
            }],
        };
        let (manifest, dropped) = merged_manifest(&old, TRUSTED_CORES);
        assert_eq!(manifest.default_version.as_deref(), Some("2.7.2"));
        assert!(manifest.cores.is_empty());
        assert_eq!(dropped, ["2.7.1"]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.sqlite3");
        let ledger = SqliteLedger::open(&path, BootId("test".into()))
            .await
            .unwrap();
        ledger.close().await.unwrap();
        assert_eq!(kernel_selection_notice(dir.path(), &dropped).await, None);
        let ledger = SqliteLedger::open(&path, BootId("test".into()))
            .await
            .unwrap();
        ledger
            .commit(
                0,
                changes(
                    "select",
                    1,
                    vec![Change::SelectCore(old.default_version)],
                    vec![],
                ),
            )
            .await
            .unwrap();
        ledger.close().await.unwrap();
        let notice = kernel_selection_notice(dir.path(), &dropped).await.unwrap();
        assert!(notice.contains("2.7.1") && notice.contains("select another kernel"));
    }

    /// An installed store with one old entry and a payload carrying 9.9.9.
    fn upgrade_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        use etd_host_core::core_store::manifest::{MANIFEST_FILE, Manifest, ManifestEntry};
        let root = tempfile::tempdir().unwrap();
        let bundle_root = root.path().join("payload");
        let source = bundle_root.join("cores").join("9.9.9");
        let target = root.path().join("cores");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(target.join(OLD_SHA)).unwrap();
        fs::write(target.join(OLD_SHA).join(CORE_FILE), b"old kernel").unwrap();
        fs::write(source.join(CORE_FILE), b"verified fixture").unwrap();
        fs::write(source.join("runtime.dll"), b"verified companion").unwrap();
        atomic_json(
            &target.join(MANIFEST_FILE),
            &Manifest {
                default_version: Some("1.0.0".into()),
                cores: vec![ManifestEntry {
                    version: "1.0.0".into(),
                    proto_revision: "0000000".into(),
                    sha256: OLD_SHA.into(),
                }],
            },
        )
        .unwrap();
        let backup = root
            .path()
            .join("maintenance")
            .join("upgrade-manifest.json");
        fs::create_dir(backup.parent().unwrap()).unwrap();
        (root, bundle_root, target, backup)
    }

    fn manifest_text(target: &Path) -> String {
        fs::read_to_string(target.join(etd_host_core::core_store::manifest::MANIFEST_FILE)).unwrap()
    }

    #[tokio::test]
    async fn upgrade_merges_new_kernels_and_keeps_old_directories() {
        const TABLE: &[TrustedCoreRow] =
            &[("9.9.9", CORE_SHA, &[("runtime.dll", COMPANION_SHA)], &[])];
        let (_root, bundle_root, target, backup) = upgrade_fixture();
        let before = manifest_text(&target);
        assert!(!current_with(&target, TABLE).unwrap());
        let driver = etd_testkit::fakes::core::FakeCoreDriver::new();
        let merge = merge_bundles(&bundle_root, &target, &backup, TABLE, &driver, |_| Ok(None))
            .await
            .unwrap();
        assert_eq!(merge.published, [target.join(CORE_SHA)]);
        assert_eq!(merge.dropped, ["1.0.0"]);
        let manifest = read_manifest(&target).unwrap();
        assert_eq!(manifest.default_version.as_deref(), Some("9.9.9"));
        assert_eq!(manifest.cores.len(), 1);
        assert_eq!(manifest.cores[0].sha256, CORE_SHA);
        // The untrusted old bundle is no longer listed but never deleted.
        assert!(target.join(OLD_SHA).join(CORE_FILE).is_file());
        assert!(current_with(&target, TABLE).unwrap());
        // A second merge changes nothing and saves no new backup.
        fs::remove_file(&backup).unwrap();
        let again = merge_bundles(&bundle_root, &target, &backup, TABLE, &driver, |_| Ok(None))
            .await
            .unwrap();
        assert!(again.published.is_empty() && again.dropped.is_empty());
        assert!(!backup.exists());
        // Restoring brings back the pre-upgrade manifest exactly once.
        atomic_json(
            &backup,
            &serde_json::from_str::<serde_json::Value>(&before).unwrap(),
        )
        .unwrap();
        assert!(restore_manifest(&target, &backup).unwrap());
        assert_eq!(read_manifest(&target).unwrap().cores[0].sha256, OLD_SHA);
        assert!(!backup.exists());
        assert!(!restore_manifest(&target, &backup).unwrap());
        remove_published(&merge.published, &|_| Ok(None)).unwrap();
        assert!(!target.join(CORE_SHA).exists());
    }

    #[tokio::test]
    async fn failed_upgrade_merge_leaves_the_store_as_it_was() {
        // The second row has no bundle in the payload.
        const TABLE: &[TrustedCoreRow] = &[
            ("9.9.9", CORE_SHA, &[("runtime.dll", COMPANION_SHA)], &[]),
            (
                "another",
                "5a2fb8a8a81676b585a828720640469131e1bef8750f45304506f2615d9389ad",
                &[],
                &[],
            ),
        ];
        let (_root, bundle_root, target, backup) = upgrade_fixture();
        let before = manifest_text(&target);
        let driver = etd_testkit::fakes::core::FakeCoreDriver::new();
        assert!(
            merge_bundles(&bundle_root, &target, &backup, TABLE, &driver, |_| Ok(None))
                .await
                .is_err()
        );
        assert_eq!(manifest_text(&target), before);
        assert!(!target.join(CORE_SHA).exists());
        assert!(!backup.exists());
        // A bundle the OS may still reference as a driver source is kept.
        let referenced = target.join(OLD_SHA);
        let error = remove_published(std::slice::from_ref(&referenced), &|_| {
            Ok(Some("driver fixture".into()))
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("driver fixture"));
        assert!(referenced.exists());
    }

    #[test]
    fn bundle_copy_requires_the_embedded_hash() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("bundle");
        let staged = root.path().join("staged");
        std::fs::write(&source, b"trusted core fixture").unwrap();
        let bundle = TrustedBundle::from(super::hash_file(&source).unwrap());
        super::copy_verified_core(&source, &staged, &bundle, CORE_FILE).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"trusted core fixture");
        std::fs::write(&source, b"modified core fixture").unwrap();
        assert!(
            super::copy_verified_core(&source, &root.path().join("bad"), &bundle, CORE_FILE)
                .is_err()
        );
    }

    #[test]
    fn native_adapter_history_is_monotonic() {
        let state = tempfile::tempdir().unwrap();
        assert!(super::native_history(state.path(), false, true).unwrap());
        assert!(!super::native_history(state.path(), true, false).unwrap());
        assert!(!super::native_history(state.path(), false, true).unwrap());
        let state = tempfile::tempdir().unwrap();
        assert!(!super::native_history(state.path(), false, false).unwrap());
        assert!(!super::native_history(state.path(), false, true).unwrap());
    }

    #[test]
    fn the_ledger_header_shows_a_migration_without_opening_the_database() {
        let state = tempfile::tempdir().unwrap();
        assert_eq!(super::ledger_header(state.path()), None);
        let mut page = b"SQLite format 3\0".to_vec();
        page.resize(100, 0);
        page[60..64].copy_from_slice(&7u32.to_be_bytes());
        std::fs::write(state.path().join("ledger.sqlite3"), &page).unwrap();
        let header = super::ledger_header(state.path()).unwrap();
        assert_eq!(header.user_version, 7);
        assert_eq!(header.wal, None);
        std::fs::write(state.path().join("ledger.sqlite3-wal"), b"").unwrap();
        assert_eq!(super::ledger_header(state.path()).unwrap().wal, None);
        // A log left by the previous host that nobody touched is no sign.
        std::fs::write(state.path().join("ledger.sqlite3-wal"), b"frames").unwrap();
        let left = super::ledger_header(state.path()).unwrap();
        assert!(left.wal.is_some());
        assert!(!left.maybe_migrated(&super::ledger_header(state.path()).unwrap()));
        assert!(!header.maybe_migrated(&header));
        // A log that grew, or a new schema version, is.
        std::fs::write(state.path().join("ledger.sqlite3-wal"), b"more frames").unwrap();
        assert!(left.maybe_migrated(&super::ledger_header(state.path()).unwrap()));
        assert!(header.maybe_migrated(&super::LedgerHeader {
            user_version: 8,
            wal: None
        }));
        std::fs::write(state.path().join("ledger.sqlite3"), b"not a database").unwrap();
        assert_eq!(super::ledger_header(state.path()), None);
    }
}
