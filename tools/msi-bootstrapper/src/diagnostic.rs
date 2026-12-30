//! Per-attempt deduplication of short ASCII frames from the MSI record and log.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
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
    pub missing: bool,
}
impl Frames {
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
            "candidate" | "open" | "driver"
                if record.len() == 20 && record.bytes().all(|b| b.is_ascii_digit()) =>
            {
                if item.kind == "candidate" && !self.candidates.insert(record.clone()) {
                    return None;
                }
                Some(format!("{stream} · {} {record} {label}", item.kind))
            }
            "generation" | "disabled" | "reclaim" => Some(item.kind),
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
            let kind = if r > 6 { "candidate" } else { "open" };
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
}
