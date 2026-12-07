//! Local skill discovery, installation and CLI PATH inspection.
//!
//! Runs entirely locally with the current user's rights; never talks to a host,
//! never elevates, and never overwrites a user-owned directory.

use crate::{
    cli::{InstallArgs, SkillAgent, SkillArgs, SkillCommand},
    error::CtlError,
    output,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

const SKILL_NAME: &str = "edpp-ctl";
const SKILL_ENTRY_FILE: &str = "SKILL.md";
const COPY_MARKER_FILE: &str = ".edpp-ctl-managed";
const COPY_MARKER_CONTENT: &str = "managed-by: edpp-ctl\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillState {
    NotInstalled,
    Linked,
    CopyCurrent,
    CopyOutdated,
    BrokenLink,
    ForeignLink,
    ConflictDir,
}

impl SkillState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Linked => "linked",
            Self::CopyCurrent => "copy_current",
            Self::CopyOutdated => "copy_outdated",
            Self::BrokenLink => "broken_link",
            Self::ForeignLink => "foreign_link",
            Self::ConflictDir => "conflict_dir",
        }
    }
}

impl SkillAgent {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agents];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agents => "agents",
        }
    }

    pub fn skills_dir(self, home: &Path) -> PathBuf {
        match self {
            Self::Claude => home.join(".claude").join("skills"),
            Self::Codex => home.join(".codex").join("skills"),
            Self::Agents => home.join(".agents").join("skills"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatus {
    pub agent: SkillAgent,
    pub skills_dir: PathBuf,
    pub link_path: PathBuf,
    pub state: SkillState,
    pub target: Option<PathBuf>,
}

impl AgentStatus {
    fn to_json(&self) -> Value {
        json!({
            "agent": self.agent.as_str(),
            "skills_dir": display_path(&self.skills_dir),
            "link_path": display_path(&self.link_path),
            "state": self.state.as_str(),
            "target": self.target.as_deref().map(display_path),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCheck {
    pub on_path: bool,
    pub executable: PathBuf,
    pub install_dir: PathBuf,
    pub resolved: Option<PathBuf>,
}

/// Strip Windows extended-length `\\?\` prefix for clean display paths.
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    text.into_owned()
}

fn current_home_dir() -> Result<PathBuf, CtlError> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            CtlError::internal("cannot determine the current user's home directory".into())
        })
}

fn current_exe() -> Result<PathBuf, CtlError> {
    std::env::current_exe()
        .map_err(|error| CtlError::internal(format!("cannot locate edpp-ctl executable: {error}")))
}

fn is_valid_skill_bundle(dir: &Path) -> bool {
    fs::metadata(dir.join(SKILL_ENTRY_FILE)).is_ok_and(|meta| meta.is_file())
}

/// Locate the packaged skill bundle relative to `exe` or the system package
/// data directory. Release builds never search arbitrary parent directories.
pub fn find_skill_source(exe: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe.parent() {
        candidates.push(dir.join("skills").join(SKILL_NAME));
    }
    #[cfg(unix)]
    {
        candidates.push(PathBuf::from("/usr/share/easytierpp/skills").join(SKILL_NAME));
    }
    // Debug builds launched from `<repo>/target/<profile>` or
    // `<repo>/target/<triple>/<profile>` may locate the checkout's `skills/`.
    #[cfg(debug_assertions)]
    if let Some(dir) = exe.parent() {
        for depth in [2usize, 3] {
            let mut cursor = dir;
            let mut ok = true;
            for _ in 0..depth {
                match cursor.parent() {
                    Some(parent) => cursor = parent,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && cursor.join("Cargo.toml").is_file() {
                candidates.push(cursor.join("skills").join(SKILL_NAME));
            }
        }
    }
    candidates.into_iter().find_map(|candidate| {
        if is_valid_skill_bundle(&candidate) {
            Some(fs::canonicalize(&candidate).unwrap_or(candidate))
        } else {
            None
        }
    })
}

fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => normalize_for_compare(a) == normalize_for_compare(b),
    }
}

fn normalize_for_compare(path: &Path) -> String {
    let s = display_path(path);
    #[cfg(windows)]
    {
        s.trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.trim_end_matches('/').to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LinkKind {
    Symlink(PathBuf),
    #[cfg(windows)]
    Junction(PathBuf),
}

impl LinkKind {
    fn into_target(self) -> PathBuf {
        #[cfg(windows)]
        {
            match self {
                Self::Symlink(target) | Self::Junction(target) => target,
            }
        }
        #[cfg(not(windows))]
        {
            let Self::Symlink(target) = self;
            target
        }
    }
}

fn inspect_link(path: &Path) -> io::Result<Option<LinkKind>> {
    #[cfg(windows)]
    if let Some(target) = etd_sysfx_os::junction::read_target(path)? {
        return Ok(Some(LinkKind::Junction(target)));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(path)?;
        return Ok(Some(LinkKind::Symlink(target)));
    }
    Ok(None)
}

fn resolve_link_target(link_path: &Path, raw_target: &Path) -> PathBuf {
    if raw_target.is_absolute() {
        raw_target.to_path_buf()
    } else {
        link_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(raw_target)
    }
}

/// Collect regular files in `root` relative to `root`, skipping `ignore_top`.
fn collect_bundle_files(
    root: &Path,
    ignore_top: Option<&str>,
) -> io::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel_dir) = stack.pop() {
        let abs_dir = if rel_dir.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&rel_dir)
        };
        for entry in fs::read_dir(&abs_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if rel_dir.as_os_str().is_empty()
                && ignore_top.is_some_and(|ignored| name == OsStr::new(ignored))
            {
                continue;
            }
            let rel = rel_dir.join(&name);
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_dir() {
                stack.push(rel);
            } else if meta.file_type().is_file() {
                files.insert(rel, fs::read(entry.path())?);
            } else {
                // Unexpected symlink or special entry inside a managed copy.
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected non-regular entry {}", rel.display()),
                ));
            }
        }
    }
    Ok(files)
}

fn managed_copy_matches(copy_dir: &Path, source: &Path) -> bool {
    let Ok(expected) = collect_bundle_files(source, None) else {
        return false;
    };
    let Ok(actual) = collect_bundle_files(copy_dir, Some(COPY_MARKER_FILE)) else {
        return false;
    };
    !expected.is_empty() && expected == actual
}

/// Inspect one agent's skill slot relative to `source` and `home`.
pub fn inspect_agent(
    agent: SkillAgent,
    source: &Path,
    home: &Path,
) -> Result<AgentStatus, CtlError> {
    let skills_dir = agent.skills_dir(home);
    let link_path = skills_dir.join(SKILL_NAME);
    let meta = match fs::symlink_metadata(&link_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(AgentStatus {
                agent,
                skills_dir,
                link_path,
                state: SkillState::NotInstalled,
                target: None,
            });
        }
        Err(error) => {
            return Err(CtlError::internal(format!(
                "cannot inspect {}: {error}",
                display_path(&link_path)
            )));
        }
    };

    if let Some(kind) = inspect_link(&link_path).map_err(|error| {
        CtlError::internal(format!(
            "cannot read link {}: {error}",
            display_path(&link_path)
        ))
    })? {
        let raw_target = kind.into_target();
        let resolved = resolve_link_target(&link_path, &raw_target);
        let state = if !is_valid_skill_bundle(&resolved) {
            SkillState::BrokenLink
        } else if paths_refer_to_same_dir(&resolved, source) {
            SkillState::Linked
        } else {
            SkillState::ForeignLink
        };
        return Ok(AgentStatus {
            agent,
            skills_dir,
            link_path,
            state,
            target: Some(raw_target),
        });
    }

    if meta.file_type().is_dir() {
        let marker = link_path.join(COPY_MARKER_FILE);
        let is_managed = fs::symlink_metadata(&marker).is_ok_and(|m| m.file_type().is_file());
        let state = if !is_managed {
            SkillState::ConflictDir
        } else if managed_copy_matches(&link_path, source) {
            SkillState::CopyCurrent
        } else {
            SkillState::CopyOutdated
        };
        return Ok(AgentStatus {
            agent,
            skills_dir,
            link_path,
            state,
            target: None,
        });
    }

    Ok(AgentStatus {
        agent,
        skills_dir,
        link_path,
        state: SkillState::ConflictDir,
        target: None,
    })
}

fn remove_existing_link(link_path: &Path) -> io::Result<()> {
    match inspect_link(link_path)? {
        #[cfg(windows)]
        Some(LinkKind::Junction(_)) => etd_sysfx_os::junction::remove(link_path),
        Some(LinkKind::Symlink(_)) => {
            #[cfg(windows)]
            {
                // On Windows a directory symlink is removed with remove_dir; a
                // file symlink with remove_file.
                fs::remove_dir(link_path).or_else(|_| fs::remove_file(link_path))
            }
            #[cfg(not(windows))]
            {
                fs::remove_file(link_path)
            }
        }
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a link",
        )),
    }
}

fn create_platform_link(link_path: &Path, source: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        etd_sysfx_os::junction::create(link_path, source)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, link_path)
    }
}

fn write_managed_copy(dest: &Path, source: &Path) -> io::Result<()> {
    let files = collect_bundle_files(source, None)?;
    if files.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "skill source contains no files",
        ));
    }
    fs::create_dir(dest)?;
    let result = (|| -> io::Result<()> {
        for (rel, bytes) in files {
            let target = dest.join(&rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, bytes)?;
        }
        fs::write(dest.join(COPY_MARKER_FILE), COPY_MARKER_CONTENT)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(dest);
        return Err(error);
    }
    Ok(())
}

/// Install, refresh, or repair one agent's skill entry.
pub fn install_agent(
    agent: SkillAgent,
    source: &Path,
    home: &Path,
    force: bool,
) -> Result<AgentStatus, CtlError> {
    install_agent_with(agent, source, home, force, create_platform_link)
}

fn install_agent_with(
    agent: SkillAgent,
    source: &Path,
    home: &Path,
    force: bool,
    linker: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<AgentStatus, CtlError> {
    let current = inspect_agent(agent, source, home)?;
    match current.state {
        SkillState::Linked => return Ok(current),
        SkillState::CopyCurrent if !force => return Ok(current),
        SkillState::ConflictDir => {
            return Err(CtlError::Input(format!(
                "{} already exists and is not managed by edpp-ctl; refusing to overwrite it",
                display_path(&current.link_path)
            )));
        }
        SkillState::ForeignLink if !force => {
            let target = current
                .target
                .as_deref()
                .map(display_path)
                .unwrap_or_default();
            return Err(CtlError::Input(format!(
                "{} points to another location ({target}); pass --force to replace this link",
                display_path(&current.link_path)
            )));
        }
        SkillState::BrokenLink | SkillState::ForeignLink => {
            remove_existing_link(&current.link_path).map_err(|error| {
                CtlError::internal(format!(
                    "cannot remove existing link {}: {error}",
                    display_path(&current.link_path)
                ))
            })?;
        }
        SkillState::CopyOutdated | SkillState::CopyCurrent => {
            let marker = current.link_path.join(COPY_MARKER_FILE);
            if !fs::symlink_metadata(&marker).is_ok_and(|m| m.file_type().is_file()) {
                return Err(CtlError::Input(format!(
                    "{} is not a managed copy; refusing to remove it",
                    display_path(&current.link_path)
                )));
            }
            fs::remove_dir_all(&current.link_path).map_err(|error| {
                CtlError::internal(format!(
                    "cannot remove previous skill copy {}: {error}",
                    display_path(&current.link_path)
                ))
            })?;
        }
        SkillState::NotInstalled => {}
    }

    fs::create_dir_all(&current.skills_dir).map_err(|error| {
        CtlError::internal(format!(
            "cannot create {}: {error}",
            display_path(&current.skills_dir)
        ))
    })?;

    if linker(&current.link_path, source).is_err() {
        write_managed_copy(&current.link_path, source).map_err(|error| {
            CtlError::internal(format!(
                "cannot install skill to {}: {error}",
                display_path(&current.link_path)
            ))
        })?;
    }

    inspect_agent(agent, source, home)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Check whether `edpp-ctl` is reachable on `dirs` (typically `PATH` entries).
pub fn check_path_in_dirs(exe: &Path, dirs: impl IntoIterator<Item = PathBuf>) -> PathCheck {
    let executable = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let install_dir = executable
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let file_name = if cfg!(windows) {
        "edpp-ctl.exe"
    } else {
        "edpp-ctl"
    };
    let resolved = dirs.into_iter().find_map(|dir| {
        if dir.as_os_str().is_empty() {
            return None;
        }
        let candidate = dir.join(file_name);
        is_executable_file(&candidate).then_some(candidate)
    });
    PathCheck {
        on_path: resolved.is_some(),
        executable,
        install_dir,
        resolved,
    }
}

fn current_path_dirs() -> Vec<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|val| std::env::split_paths(&val).collect())
        .unwrap_or_default();
    #[cfg(windows)]
    let dirs = {
        let mut dirs = dirs;
        // Also inspect live Windows registry PATH values so a user who just
        // installed or edited System Environment Variables sees the change
        // without restarting the desktop app.
        for dir in etd_sysfx_os::desktop::configured_path_dirs() {
            if !dirs
                .iter()
                .any(|existing| normalize_for_compare(existing) == normalize_for_compare(&dir))
            {
                dirs.push(dir);
            }
        }
        dirs
    };
    dirs
}

pub fn run_skill(args: SkillArgs, json_mode: bool) -> Result<(), CtlError> {
    let exe = current_exe()?;
    let source = find_skill_source(&exe).ok_or_else(|| {
        CtlError::internal(format!(
            "bundled skill `{SKILL_NAME}/{SKILL_ENTRY_FILE}` was not found next to {}",
            display_path(&exe)
        ))
    })?;
    match args.command {
        SkillCommand::Path => {
            if json_mode {
                output::print_json_value(&json!({ "path": display_path(&source) }))
            } else {
                output::print_line(&display_path(&source))
            }
        }
        SkillCommand::Status => {
            let home = current_home_dir()?;
            let agents: Vec<AgentStatus> = SkillAgent::ALL
                .into_iter()
                .map(|agent| inspect_agent(agent, &source, &home))
                .collect::<Result<_, _>>()?;
            if json_mode {
                let items: Vec<Value> = agents.iter().map(AgentStatus::to_json).collect();
                output::print_json_value(&json!({
                    "source": display_path(&source),
                    "agents": items,
                }))
            } else {
                let mut out = format!("source: {}\n", display_path(&source));
                for item in &agents {
                    out.push_str(&format!(
                        "{:<7} {:<14} {}",
                        item.agent.as_str(),
                        item.state.as_str(),
                        display_path(&item.link_path),
                    ));
                    if let Some(target) = &item.target {
                        out.push_str(&format!(" -> {}", display_path(target)));
                    }
                    out.push('\n');
                }
                output::print_text(&out)
            }
        }
        SkillCommand::Install { agent, force } => {
            let home = current_home_dir()?;
            let status = install_agent(agent, &source, &home, force)?;
            if json_mode {
                output::print_json_value(&json!({
                    "source": display_path(&source),
                    "agent": status.agent.as_str(),
                    "skills_dir": display_path(&status.skills_dir),
                    "link_path": display_path(&status.link_path),
                    "state": status.state.as_str(),
                    "target": status.target.as_deref().map(display_path),
                }))
            } else {
                let detail = match &status.target {
                    Some(target) => format!(
                        "{} -> {}",
                        display_path(&status.link_path),
                        display_path(target)
                    ),
                    None => display_path(&status.link_path),
                };
                output::print_line(&format!(
                    "{}: {} ({detail})",
                    status.agent.as_str(),
                    status.state.as_str()
                ))
            }
        }
    }
}

pub fn run_install(args: InstallArgs, json_mode: bool) -> Result<(), CtlError> {
    if !args.check {
        return Err(CtlError::Input(
            "pass --check to inspect whether edpp-ctl is on PATH".into(),
        ));
    }
    let exe = current_exe()?;
    let check = check_path_in_dirs(&exe, current_path_dirs());
    if json_mode {
        output::print_json_value(&json!({
            "on_path": check.on_path,
            "executable": display_path(&check.executable),
            "install_dir": display_path(&check.install_dir),
            "resolved": check.resolved.as_deref().map(display_path),
        }))
    } else if let Some(resolved) = &check.resolved {
        output::print_line(&format!("on PATH: {}", display_path(resolved)))
    } else {
        output::print_line(&format!("not on PATH: {}", display_path(&check.executable)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bundle(dir: &Path, skill_text: &str) -> PathBuf {
        let bundle = dir.join("skills").join(SKILL_NAME);
        fs::create_dir_all(bundle.join("references")).unwrap();
        fs::write(bundle.join(SKILL_ENTRY_FILE), skill_text).unwrap();
        fs::write(bundle.join("references").join("apply-file.md"), "# apply\n").unwrap();
        fs::canonicalize(&bundle).unwrap()
    }

    #[test]
    fn install_creates_link_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();
        let source = make_bundle(root.path(), "v1");

        let before = inspect_agent(SkillAgent::Claude, &source, &home).unwrap();
        assert_eq!(before.state, SkillState::NotInstalled);

        let installed = install_agent(SkillAgent::Claude, &source, &home, false).unwrap();
        assert_eq!(installed.state, SkillState::Linked);
        assert!(installed.target.is_some());

        let again = install_agent(SkillAgent::Claude, &source, &home, false).unwrap();
        assert_eq!(again.state, SkillState::Linked);
    }

    #[test]
    fn broken_link_is_detected_and_repaired() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();
        let old_dir = root.path().join("old");
        let old_source = make_bundle(&old_dir, "old");
        let new_dir = root.path().join("new");
        let new_source = make_bundle(&new_dir, "new");

        install_agent(SkillAgent::Codex, &old_source, &home, false).unwrap();
        fs::remove_dir_all(&old_dir).unwrap();

        let broken = inspect_agent(SkillAgent::Codex, &new_source, &home).unwrap();
        assert_eq!(broken.state, SkillState::BrokenLink);

        let repaired = install_agent(SkillAgent::Codex, &new_source, &home, false).unwrap();
        assert_eq!(repaired.state, SkillState::Linked);
    }

    #[test]
    fn foreign_link_requires_force_to_replace() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();
        let other = make_bundle(&root.path().join("other"), "other");
        let current = make_bundle(&root.path().join("current"), "current");

        install_agent(SkillAgent::Agents, &other, &home, false).unwrap();
        let status = inspect_agent(SkillAgent::Agents, &current, &home).unwrap();
        assert_eq!(status.state, SkillState::ForeignLink);

        let refused = install_agent(SkillAgent::Agents, &current, &home, false).unwrap_err();
        assert_eq!(refused.exit_code(), 2);

        let replaced = install_agent(SkillAgent::Agents, &current, &home, true).unwrap();
        assert_eq!(replaced.state, SkillState::Linked);
    }

    #[test]
    fn conflict_directory_is_never_overwritten_even_with_force() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let source = make_bundle(root.path(), "current");
        let existing = SkillAgent::Claude.skills_dir(&home).join(SKILL_NAME);
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("user-note.txt"), "keep").unwrap();

        let status = inspect_agent(SkillAgent::Claude, &source, &home).unwrap();
        assert_eq!(status.state, SkillState::ConflictDir);

        assert_eq!(
            install_agent(SkillAgent::Claude, &source, &home, true)
                .unwrap_err()
                .exit_code(),
            2
        );
        assert_eq!(
            fs::read_to_string(existing.join("user-note.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn copy_fallback_detects_current_and_outdated_and_refreshes_to_link() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();
        let source = make_bundle(root.path(), "v1");

        let copied = install_agent_with(SkillAgent::Codex, &source, &home, false, |_, _| {
            Err(io::Error::new(io::ErrorKind::Unsupported, "simulated"))
        })
        .unwrap();
        assert_eq!(copied.state, SkillState::CopyCurrent);

        // Update the source bundle: copy becomes outdated.
        fs::write(source.join(SKILL_ENTRY_FILE), "v2").unwrap();
        let outdated = inspect_agent(SkillAgent::Codex, &source, &home).unwrap();
        assert_eq!(outdated.state, SkillState::CopyOutdated);

        // Refreshing upgrades to a link when linking succeeds.
        let refreshed = install_agent(SkillAgent::Codex, &source, &home, false).unwrap();
        assert_eq!(refreshed.state, SkillState::Linked);
    }

    #[test]
    fn path_check_reports_on_and_off_path() {
        let root = tempfile::tempdir().unwrap();
        let bin_dir = root.path().join("bin");
        let other_dir = root.path().join("other");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        let name = if cfg!(windows) {
            "edpp-ctl.exe"
        } else {
            "edpp-ctl"
        };
        let exe = bin_dir.join(name);
        fs::write(&exe, b"bin").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let off = check_path_in_dirs(&exe, [other_dir.clone()]);
        assert!(!off.on_path);
        assert!(off.resolved.is_none());

        let on = check_path_in_dirs(&exe, [other_dir, bin_dir]);
        assert!(on.on_path);
        assert!(on.resolved.is_some());
    }

    #[test]
    fn finds_skill_bundle_next_to_exe() {
        let root = tempfile::tempdir().unwrap();
        let expected = make_bundle(root.path(), "v1");
        let exe = root.path().join("edpp-ctl.exe");
        assert_eq!(find_skill_source(&exe), Some(expected));
    }
}
