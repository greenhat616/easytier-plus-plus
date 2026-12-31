//! Validate the complete, private handoff from costing to the deferred actions.
use crate::{Result, require};
use std::path::{Path, PathBuf};

pub(crate) struct Target {
    pub path: PathBuf,
    pub prior: bool,
    pub removing: bool,
    pub bundle: String,
}

fn component(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !s.is_empty()
        && !s.ends_with(['.', ' '])
        && !s
            .chars()
            .any(|c| c.is_control() || r#"\/:;%*?"<>|"#.contains(c))
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
}

pub(crate) fn directory(raw: &str) -> Result<PathBuf> {
    let path = raw.strip_suffix('\\').unwrap_or(raw);
    require(
        raw.encode_utf16().count() <= 1024
            && path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.get(1..3) == Some(":\\")
            && path[3..].split('\\').all(component),
        "Invalid machine directory",
    )?;
    Ok(path.into())
}

pub(crate) fn manifest(data: &str) -> Result<(&str, Vec<&str>)> {
    let mut parts = data.split(',');
    let version = parts.next().ok_or("Missing core directory")?;
    let files: Vec<_> = parts.collect();
    require(
        !files.is_empty()
            && data.split(',').all(|part| {
                component(part)
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }),
        "Invalid kernel manifest",
    )?;
    Ok((version, files))
}

impl Target {
    pub fn encode(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            u8::from(self.prior),
            u8::from(self.removing),
            self.bundle,
            self.path.display()
        )
    }

    pub fn parse(data: &str) -> Result<Self> {
        let mut fields = data.split('|');
        let flag = |v| match v {
            Some("1") => Ok(true),
            Some("0") => Ok(false),
            _ => Err("Invalid action flag"),
        };
        let prior = flag(fields.next())?;
        let removing = flag(fields.next())?;
        let bundle = fields.next().ok_or("Missing manifest")?;
        manifest(bundle)?;
        let path = directory(fields.next().ok_or("Missing target")?)?;
        require(fields.next().is_none(), "Unexpected target data")?;
        Ok(Self {
            path,
            prior,
            removing,
            bundle: bundle.into(),
        })
    }

    pub fn paths(&self) -> Result<Vec<PathBuf>> {
        let (version, files) = manifest(&self.bundle)?;
        let mut names = [
            "edpp-host.exe",
            "edpp-ui.exe",
            "edpp-ctl.exe",
            "package-managed-service",
            "cores",
            "skills",
            r"skills\edpp-ctl",
            r"skills\edpp-ctl\SKILL.md",
            r"skills\edpp-ctl\references",
            r"skills\edpp-ctl\references\apply-file.md",
        ]
        .map(|name| self.path.join(name))
        .to_vec();
        let core = self.path.join("cores").join(version);
        names.push(core.clone());
        names.extend(files.iter().map(|file| core.join(file)));
        Ok(names)
    }
}

pub(crate) fn account(sid: &str) -> bool {
    let Some(suffix) = sid.strip_prefix("S-1-5-21-") else {
        return false;
    };
    let mut ids = suffix.split('-');
    let mut rid = 0;
    for _ in 0..4 {
        let Some(id) = ids.next() else { return false };
        let Ok(n) = id.parse::<u32>() else {
            return false;
        };
        if id != n.to_string() {
            return false;
        }
        rid = n;
    }
    ids.next().is_none() && rid >= 1000
}

pub(crate) fn service_image(cmd: &str, path: &Path) -> bool {
    let Some(file) = cmd.strip_suffix(" run --mode service") else {
        return false;
    };
    let file = file
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(file);
    path.to_str().is_some_and(|s| s.eq_ignore_ascii_case(file))
}

pub(crate) fn trusted(sid: &str) -> bool {
    matches!(
        sid,
        "S-1-5-18"
            | "S-1-5-32-544"
            | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Private,
    Parent,
    Root,
    Payload,
    PreviousChild,
}
impl Access {
    pub fn permits(self, mask: u32) -> bool {
        let allowed = match self {
            Self::Private => 0,
            Self::Parent => 0x1200a9 | 4,
            Self::Root => 0x1200a9 | 4 | 0x112,
            _ => 0x1200a9,
        };
        mask & !allowed == 0
    }

    pub fn owner(self, sid: &str, directory: bool, restricted: bool) -> bool {
        trusted(sid) || (restricted && (!directory || self == Self::PreviousChild))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_handoff_has_no_executable_syntax() {
        let data = r"1|0|01234,Packet.dll,wintun.dll|D:\应用 [x] & 'demo'";
        let target = Target::parse(data).unwrap();
        assert_eq!(target.encode(), data);
        assert!(
            target
                .paths()
                .unwrap()
                .contains(&target.path.join(r"cores\01234\wintun.dll"))
        );
        for bad in [
            r"0|1|a,b|C:\x|1",
            r"0|2|a,b|C:\x",
            r"0|1|..,x|C:\x",
            r"0|1|a,..\b|C:\x",
            r"0|1||C:\x",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn rejects_aliases_and_redirections() {
        for bad in [
            r"C:\",
            r"C:relative",
            r"\\share\x",
            r"\\?\C:\x",
            r"C:\a\..\b",
            r"C:\a.\b",
            r"C:\a\\b",
            r"C:\a ",
            r"C:\x:ads",
            r"C:\%windir%",
            r"C:\a;b",
            r"C:\x\LPT1.txt",
            r"C:\com¹",
            r"C:\NUL",
            r"C:\a/b",
            "C:\\a\0b",
        ] {
            assert!(directory(bad).is_err(), "{bad}");
        }
        assert_eq!(
            directory(r"D:\Apps\Easytier++\").unwrap(),
            Path::new(r"D:\Apps\Easytier++")
        );
    }
    #[test]
    fn access_is_scoped() {
        assert!(Access::Root.permits(0x116));
        assert!(!Access::Parent.permits(0x116));
        assert!(Access::Parent.permits(4));
        assert!(!Access::Payload.permits(4));
        assert!(!Access::Private.permits(1));
        for access in [
            Access::Root,
            Access::Parent,
            Access::Payload,
            Access::Private,
        ] {
            assert!(!access.permits(0x40));
            assert!(!access.permits(0x40000));
            assert!(!access.owner("untrusted", true, true));
        }
        assert!(Access::PreviousChild.owner("untrusted", true, true));
        assert!(!Access::PreviousChild.owner("untrusted", true, false));
    }
    #[test]
    fn accounts_and_command_lines_are_exact() {
        assert!(account("S-1-5-21-1111111111-2222222222-3333333333-4242"));
        for bad in [
            "S-1-5-18",
            "S-1-5-21-1-2-3-999",
            "S-1-5-21-1-2-3-1000-4",
            "S-1-5-21-4294967296-2-3-1000",
        ] {
            assert!(!account(bad));
        }
        let path = Path::new(r"C:\Program Files\Easytier++\edpp-host.exe");
        assert!(service_image(
            &format!("\"{}\" run --mode service", path.display()),
            path
        ));
        assert!(!service_image(
            &format!("{} run --mode service x", path.display()),
            path
        ));
    }
}
