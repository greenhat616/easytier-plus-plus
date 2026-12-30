//! Per-attempt deduplication of short ASCII frames from the MSI record and log.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Count only distinct recorded firewall candidates. Missing details and
/// other kinds are independent facts, even when a count is available.
#[derive(Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Summary {
    pub firewall: usize,
    pub other: bool,
    pub incomplete: bool,
}
impl Summary {
    pub fn message(&self, zh: bool, heading: &str, advice: &str) -> Option<String> {
        let mut lines = vec![];
        if self.incomplete {
            lines.push(
                if zh {
                    "详情有省略，请展开日志核对。"
                } else {
                    "Details incomplete. Expand the log."
                }
                .to_owned(),
            );
        }
        if self.firewall > 0 {
            lines.push(format!("{heading} {}", self.firewall));
        }
        if self.other {
            lines.push(
                if zh {
                    "存在其他清理阻塞项，请核对归属。"
                } else {
                    "Other cleanup blockers need review."
                }
                .to_owned(),
            );
        }
        if self.firewall > 0 {
            lines.push(advice.to_owned())
        } else if self.other || self.incomplete {
            let remedy = if zh {
                "旧版服务可能已停用。请保留不确定的对象并复制脱敏详情求助，处理后重试。"
            } else {
                "Service may be stopped. Preserve uncertain items and share sanitized details for help. Retry once resolved."
            };
            lines.push(remedy.to_owned());
        }
        (!lines.is_empty()).then(|| lines.join("\r\n"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: String,
    record: Option<String>,
    label: Option<String>,
    code: Option<i32>,
    timeout: Option<bool>,
    lost: Option<bool>,
}
#[derive(Default)]
pub(crate) struct Frames {
    parts: BTreeMap<(String, u32), (String, Vec<String>)>,
    ends: BTreeMap<String, u32>,
    candidates: BTreeSet<String>,
    missing: bool,
    other: bool,
    open: BTreeSet<String>,
}
impl Frames {
    pub fn summary(&self) -> Summary {
        Summary {
            firewall: self.candidates.len(),
            other: self.other || self.open.iter().any(|id| !self.candidates.contains(id)),
            incomplete: self.incomplete(),
        }
    }
    pub fn line(&mut self, line: &str) -> Option<String> {
        let (_, body) = line.split_once("MSID1|")?;
        let mut fields = body.trim_end().split('|');
        let id = fields.next()?;
        let seq = fields.next()?.parse::<u32>().ok()?;
        let stream = fields.next()?;
        let (index, total) = fields.next()?.split_once('/')?;
        let (index, total) = (index.parse::<usize>().ok()?, total.parse::<usize>().ok()?);
        let part = fields.next()?;
        if fields.next().is_some()
            || id.len() != 32
            || !id.bytes().all(|c| c.is_ascii_hexdigit())
            || !(1..=1025).contains(&seq)
            || !(1..=8).contains(&total)
            || !(1..=total).contains(&index)
            || !matches!(stream, "StandardOutput" | "StandardError" | "end")
            || part.is_empty()
            || part.len() > 160
            || self.parts.len() >= 4096
        {
            self.missing = true;
            return None;
        }
        let (source, pieces) = self
            .parts
            .entry((id.into(), seq))
            .or_insert_with(|| (stream.into(), vec![String::new(); total]));
        if source != stream || pieces.len() != total {
            self.missing = true;
            return None;
        }
        let slot = &mut pieces[index - 1];
        if !slot.is_empty() {
            self.missing |= slot != part;
            return None;
        }
        *slot = part.into();
        if pieces.iter().any(String::is_empty) {
            return None;
        }
        let item: Entry = match STANDARD
            .decode(pieces.concat())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            Some(x) => x,
            None => {
                self.missing = true;
                return None;
            }
        };
        let label = item.label.unwrap_or_default();
        if label.len() > 100
            || !label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b" .()-_".contains(&c))
        {
            self.missing = true;
            return None;
        }
        let record = item.record.unwrap_or_default();
        match item.kind.as_str() {
            "end" if stream == "end" => {
                self.ends.insert(id.into(), seq);
                self.missing |= item.lost.unwrap_or(true) || item.timeout.unwrap_or(true);
                Some(format!("exit {}", item.code?))
            }
            "firewall" | "candidate" | "open" | "driver"
                if record.len() == 20 && record.bytes().all(|b| b.is_ascii_digit()) =>
            {
                let kind = match item.kind.as_str() {
                    "firewall" => {
                        if !self.candidates.insert(record.clone()) {
                            return None;
                        }
                        "firewall candidate"
                    }
                    "candidate" => {
                        self.other = true;
                        "candidate"
                    }
                    "open" => {
                        self.open.insert(record.clone());
                        "open"
                    }
                    _ => "driver",
                };
                Some(format!("{stream} · {kind} {record} {label}"))
            }
            "conflict" if record.len() == 20 && record.bytes().all(|b| b.is_ascii_digit()) => {
                self.other = true;
                Some(format!("conflict {record}"))
            }
            "untracked" | "conflict" | "sweep" | "generation" | "disabled" => {
                self.other = true;
                self.missing |= matches!(item.kind.as_str(), "sweep" | "untracked");
                Some(item.kind)
            }
            "reclaim" => Some(item.kind),
            "omitted" => {
                self.missing = true;
                None
            }
            _ => {
                self.missing = true;
                None
            }
        }
    }
    pub fn incomplete(&self) -> bool {
        self.missing
            || self.parts.iter().any(|((id, n), (_, parts))| {
                parts.iter().any(String::is_empty)
                    || self.ends.get(id).is_none_or(|end| n > end)
                    || (*n > 1 && !self.parts.contains_key(&(id.clone(), n - 1)))
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay() {
        let mut f = Frames::default();
        for (n, r) in [(1, 777), (2, 777), (3, 778), (4, 5), (5, 6)] {
            let kind = if r > 6 { "firewall" } else { "open" };
            let data = STANDARD.encode(format!(r#"{{"kind":"{kind}","record":"{r:020}"}}"#));
            let frame = format!("Prepare: MSID1|{:032}|{n}|StandardError|", 1);
            assert!(f.line(&format!("{frame}2/2|{}", &data[8..])).is_none());
            let first = format!("{frame}1/2|{}", &data[..8]);
            assert_eq!(f.line(&first).is_some(), n != 2);
            assert!(f.line(&first).is_none());
        }
        assert_eq!(f.candidates.len(), 2);
        assert!(f.incomplete());
    }

    fn frame(n: u32, stream: &str, data: &str) -> String {
        format!("MSID1|{:032}|{n}|{stream}|1/1|{}", 2, STANDARD.encode(data))
    }
    #[test]
    fn terminal_frame_reports_gaps_and_timeout() {
        let mut f = Frames::default();
        let end = frame(
            2,
            "end",
            r#"{"kind":"end","code":9,"lost":false,"timeout":false}"#,
        );
        assert_eq!(f.line(&end).as_deref(), Some("exit 9"));
        assert!(f.incomplete());
        assert_eq!(
            f.line(&frame(1, "StandardOutput", r#"{"kind":"generation"}"#))
                .as_deref(),
            Some("generation")
        );
        assert!(!f.incomplete());
        let mut timed = Frames::default();
        timed.line(&frame(
            1,
            "end",
            r#"{"kind":"end","code":-1,"lost":false,"timeout":true}"#,
        ));
        assert!(timed.incomplete());
    }
    #[test]
    fn malformed_conflicting_and_private_fields_are_withheld() {
        let mut f = Frames::default();
        assert!(f.line("MSID1|fake|3|end|1/1|abcd").is_none());
        assert!(
            f.line(&frame(
                1,
                "StandardError",
                r#"{"kind":"open","record":"00000000000000000005","label":"C:\\Users\\sample"}"#
            ))
            .is_none()
        );
        assert!(
            f.line(&frame(1, "StandardError", r#"{"kind":"generation"}"#))
                .is_none()
        );
        assert!(
            f.line(&frame(
                2,
                "StandardError",
                r#"{"kind":"candidate","record":"abc"}"#
            ))
            .is_none()
        );
        assert!(
            f.line(&frame(3, "StandardError", r#"{"kind":"driver","extra":1}"#))
                .is_none()
        );
        assert!(f.incomplete());
        assert!(f.candidates.is_empty());
    }

    #[test]
    fn partial_firewall_list_never_claims_a_total() {
        let mut f = Frames::default();
        for (i, kind) in ["open", "firewall", "firewall", "omitted"]
            .iter()
            .enumerate()
        {
            f.line(&frame(
                i as u32 + 1,
                "StandardError",
                &format!(r#"{{"kind":"{kind}","record":"00000000000000000777"}}"#),
            ));
        }
        f.line(&frame(
            5,
            "end",
            r#"{"kind":"end","code":9,"timeout":false,"lost":false}"#,
        ));
        assert_eq!(
            f.summary(),
            Summary {
                firewall: 1,
                other: false,
                incomplete: true
            }
        );
        let text = f
            .summary()
            .message(true, "已识别的防火墙候选", "核对来源")
            .unwrap();
        assert!(text.starts_with("详情有省略"));
        assert!(text.contains("已识别的防火墙候选 1"));
    }
    #[test]
    fn other_types_do_not_get_firewall_advice() {
        for kind in ["candidate", "untracked", "conflict", "sweep", "generation"] {
            let mut f = Frames::default();
            f.line(&frame(
                1,
                "StandardError",
                &format!(r#"{{"kind":"{kind}","record":"00000000000000000009"}}"#),
            ));
            f.line(&frame(
                2,
                "end",
                r#"{"kind":"end","code":1,"timeout":false,"lost":false}"#,
            ));
            let summary = f.summary();
            assert!(summary.other);
            assert_eq!(summary.firewall, 0);
            assert_eq!(summary.incomplete, matches!(kind, "untracked" | "sweep"));
            let text = summary
                .message(false, "Firewall", "Firewall advice")
                .unwrap();
            assert!(!text.contains("Firewall"));
            assert!(text.contains("Other cleanup blockers"));
        }
    }
    #[test]
    fn mixed_blockers_and_missing_end_are_visible_together() {
        let mut f = Frames::default();
        f.line(&frame(
            1,
            "StandardOutput",
            r#"{"kind":"firewall","record":"00000000000000000777"}"#,
        ));
        f.line(&frame(2, "StandardError", r#"{"kind":"conflict"}"#));
        let text = f
            .summary()
            .message(false, "Identified firewall candidates", "Verify source")
            .unwrap();
        for phrase in [
            "Details incomplete",
            "Identified firewall candidates 1",
            "Other cleanup blockers",
            "Verify source",
        ] {
            assert!(text.contains(phrase));
        }
    }
}
