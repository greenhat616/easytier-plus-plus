//! Immutable package identity and operation selection shared by both processes.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Brand {
    pub schema: u32,
    pub name: String,
    pub upgrade: String,
    pub icon: String,
    pub rank_key: String,
    pub rank_value: String,
    pub component: String,
    pub launch: String,
    pub light: u32,
    pub dark: u32,
    pub license: String,
    pub tagline: Text,
    pub stages: BTreeMap<String, Text>,
    pub blocked: Text,
    pub advice: Text,
    pub install_checked: bool,
    pub upgrade_checked: bool,
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct Text {
    pub en: String,
    pub zh: String,
}
impl Text {
    pub fn get(&self, zh: bool) -> &str {
        if zh { &self.zh } else { &self.en }
    }
}
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    pub product: String,
    pub package: String,
    pub version: String,
    pub rank: String,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub brand: Brand,
    pub id: Identity,
    pub display: String,
    pub component_id: String,
    pub hash: String,
    pub length: u64,
    pub signer: String,
}
pub(crate) fn guid(s: &str) -> bool {
    s.len() == 38
        && s.bytes().enumerate().all(|(i, b)| match i {
            0 => b == b'{',
            37 => b == b'}',
            9 | 14 | 19 | 24 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
fn rank(s: &str) -> bool {
    s.len() == 15 && s.starts_with('v') && s[1..].bytes().all(|b| b.is_ascii_digit())
}
impl Manifest {
    pub fn valid(&self) -> bool {
        let b = &self.brand;
        b.schema == 1
            && guid(&b.upgrade)
            && guid(&self.id.product)
            && guid(&self.id.package)
            && rank(&self.id.rank)
            && (b.launch.is_empty()
                || (guid(&self.component_id)
                    && b.launch.ends_with(".exe")
                    && b.launch
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))))
            && (b.license.is_empty() || b.license.starts_with("https://"))
            && !b.name.is_empty()
            && b.name.len() <= 128
            && self.display.len() <= 64
            && !b.name.chars().any(char::is_control)
            && !self.display.is_empty()
            && self
                .display
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
            && self.hash.len() == 64
            && self.hash.bytes().all(|c| c.is_ascii_hexdigit())
            && self.length > 0
            && self.length <= 1024 * 1024 * 1024
            && b.stages
                .values()
                .chain([&b.tagline, &b.blocked, &b.advice])
                .all(|t| !t.zh.is_empty() && !t.en.is_empty())
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Action {
    Install,
    Upgrade,
    Repair,
    Remove,
}
pub(crate) fn select(
    id: &Identity,
    current: Option<&Identity>,
    remove: bool,
) -> Result<Action, u32> {
    let Some(old) = current else {
        return if remove {
            Err(1605)
        } else {
            Ok(Action::Install)
        };
    };
    if !rank(&old.rank) || !guid(&old.product) || !guid(&old.package) {
        return Err(1610);
    }
    if id == old {
        return Ok(if remove {
            Action::Remove
        } else {
            Action::Repair
        });
    }
    if old.rank > id.rank || old.product == id.product || old.package == id.package || remove {
        return Err(1638);
    }
    Ok(Action::Upgrade)
}
pub(crate) fn retryable(code: u32) -> bool {
    matches!(code, 1603 | 1618 | 112 | 5 | 32)
}
pub(crate) fn success(code: u32) -> bool {
    matches!(code, 0 | 3010 | 1641)
}
#[derive(Default)]
pub(crate) struct Progress {
    total: i64,
    position: i64,
    step: i64,
    reverse: bool,
    estimate: bool,
}
impl Progress {
    pub fn update(&mut self, [kind, n, flag, phase]: [i32; 4]) -> Option<u32> {
        let n = i64::from(n.max(0));
        match kind {
            0 => {
                self.total = n;
                self.reverse = flag != 0;
                self.position = if self.reverse { n } else { 0 };
                self.step = 0;
                self.estimate = phase != 0
            }
            1 => self.step = if flag == 1 { n } else { 0 },
            2 | 4 => {
                let delta = if kind == 4 { self.step } else { n };
                self.position =
                    (self.position + if self.reverse { -delta } else { delta }).clamp(0, self.total)
            }
            3 => self.total = self.total.saturating_add(n),
            _ => return None,
        }
        (self.total > 0 && !self.estimate)
            .then(|| (self.position.saturating_mul(100) / self.total).min(99) as u32)
    }
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) enum Event {
    Stage(String),
    Percent(u32),
    Detail(String),
    Summary(crate::diagnostic::Summary),
    Error(u32),
    Cancel(bool),
    Finished(u32),
}
pub(crate) trait MsiEngine {
    fn run(&mut self, action: Action, events: &mut dyn FnMut(Event)) -> u32;
}
pub(crate) fn attempt(
    engine: &mut dyn MsiEngine,
    action: Action,
    mut events: impl FnMut(Event),
) -> u32 {
    let code = engine.run(action, &mut events);
    events(Event::Finished(code));
    code
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration() {
        let id = Identity {
            product: "{11111111-1111-1111-1111-111111111111}".into(),
            package: "{22222222-2222-2222-2222-222222222222}".into(),
            rank: "v00000200000004".into(),
            version: "0.2.0.4".into(),
        };
        assert_eq!(select(&id, None, false), Ok(Action::Install));
        assert_eq!(select(&id, Some(&id), true), Ok(Action::Remove));
        assert_eq!(select(&id, Some(&id), false), Ok(Action::Repair));
        let mut old = id.clone();
        old.product = old.product.replace('1', "3");
        assert_eq!(select(&id, Some(&old), false), Err(1638));
        old.package = old.package.replace('2', "4");
        assert_eq!(select(&id, Some(&old), false), Ok(Action::Upgrade));
        old.rank.push('0');
        assert_eq!(select(&id, Some(&old), false), Err(1610));
    }
    #[test]
    fn direction() {
        let mut p = Progress::default();
        assert_eq!(p.update([0, 100, 1, 0]), Some(99));
        assert_eq!(p.update([2, 30, 0, 0]), Some(70));
        assert_eq!(p.update([0, 100, 0, 1]), None);
    }
    #[test]
    fn retry() {
        struct Fake(u32);
        impl MsiEngine for Fake {
            fn run(&mut self, a: Action, e: &mut dyn FnMut(Event)) -> u32 {
                assert_eq!(a, Action::Upgrade);
                self.0 += 1;
                e(Event::Stage("Prepare".into()));
                if self.0 == 1 { 1603 } else { 0 }
            }
        }
        let mut f = Fake(0);
        let mut ends = vec![];
        for _ in 0..2 {
            let code = attempt(&mut f, Action::Upgrade, |e| {
                if let Event::Finished(n) = e {
                    ends.push(n)
                }
            });
            if !retryable(code) {
                break;
            }
        }
        assert_eq!(ends, [1603, 0]);
        for n in [0, 1602, 1641, 3010] {
            assert!(!retryable(n))
        }
    }

    #[test]
    fn independent_brands_and_invalid_resources() {
        for name in ["Sample Editor", "Map Viewer"] {
            let text = Text {
                en: "Check the records".into(),
                zh: "核对记录".into(),
            };
            let mut m = Manifest {
                id: Identity {
                    product: "{11111111-1111-1111-1111-111111111111}".into(),
                    package: "{22222222-2222-2222-2222-222222222222}".into(),
                    version: "1.2.3".into(),
                    rank: "v00100200003200".into(),
                },
                display: "1.2.3".into(),
                component_id: String::new(),
                length: 100,
                hash: "0".repeat(64),
                signer: String::new(),
                brand: Brand {
                    schema: 1,
                    name: name.into(),
                    upgrade: "{33333333-3333-3333-3333-333333333333}".into(),
                    icon: "test.ico".into(),
                    component: String::new(),
                    launch: String::new(),
                    license: String::new(),
                    rank_key: "SOFTWARE\\Sample".into(),
                    rank_value: "Rank".into(),
                    light: 1,
                    dark: 2,
                    stages: BTreeMap::new(),
                    tagline: Text {
                        en: name.into(),
                        zh: name.into(),
                    },
                    blocked: Text {
                        en: "Blocked".into(),
                        zh: "已阻塞".into(),
                    },
                    advice: text,
                    install_checked: true,
                    upgrade_checked: false,
                },
            };
            assert!(m.valid());
            assert_eq!(m.brand.advice.get(true), "核对记录");
            let encoded = serde_json::to_vec(&m).unwrap();
            assert_eq!(
                serde_json::from_slice::<Manifest>(&encoded)
                    .unwrap()
                    .brand
                    .name,
                name
            );
            m.brand.schema = 2;
            assert!(!m.valid());
            m.brand.schema = 1;
            m.length = u64::MAX;
            assert!(!m.valid());
            m.length = 1;
            m.brand.launch = "../run.exe".into();
            assert!(!m.valid());
            m.brand.launch.clear();
            m.brand.advice.zh.clear();
            assert!(!m.valid());
        }
    }
    #[test]
    fn actiondata_steps_and_total_changes() {
        let mut p = Progress::default();
        assert_eq!(p.update([0, 0, 0, 0]), None);
        assert_eq!(p.update([3, 50, 0, 0]), Some(0));
        assert_eq!(p.update([1, 5, 1, 0]), Some(0));
        assert_eq!(p.update([4, 0, 0, 0]), Some(10));
        assert_eq!(p.update([3, 50, 0, 0]), Some(5));
        assert_eq!(p.update([2, i32::MAX, 0, 0]), Some(99));
    }
    #[test]
    fn downgrade_and_different_package_removal_are_refused() {
        let mut old = Identity {
            product: "{11111111-1111-1111-1111-111111111111}".into(),
            package: "{22222222-2222-2222-2222-222222222222}".into(),
            version: "1.2.3".into(),
            rank: "v00100200003200".into(),
        };
        let mut id = old.clone();
        id.product = id.product.replace('1', "4");
        id.package = id.package.replace('2', "5");
        assert_eq!(select(&id, Some(&old), true), Err(1638));
        old.rank = "v00100200004200".into();
        assert_eq!(select(&id, Some(&old), false), Err(1638));
        assert_eq!(select(&id, None, true), Err(1605));
    }
    #[test]
    fn terminal_states() {
        for n in [0, 3010, 1641] {
            assert!(success(n));
            assert!(!retryable(n))
        }
        for n in [1603, 1618, 112] {
            assert!(retryable(n));
            assert!(!success(n))
        }
        for n in [109, 1602, 1638, 1460] {
            assert!(!retryable(n));
            assert!(!success(n))
        }
    }
}
