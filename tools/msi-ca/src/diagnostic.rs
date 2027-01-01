//! Project only known legacy host records. Raw lines never enter an MSI record.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

fn record(n: &str) -> Option<String> {
    (n.len() <= 20 && !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        .then(|| format!("{n:0>20}"))
}

fn firewall(label: &str) -> bool {
    let Some((id, suffix)) = label
        .strip_prefix("EasyTier etd-")
        .and_then(|s| s.split_once(" - "))
    else {
        return false;
    };
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && matches!(
            suffix,
            "TCP Protocol (Inbound)"
                | "TCP Protocol (Outbound)"
                | "UDP Protocol (Inbound)"
                | "UDP Protocol (Outbound)"
        )
}

fn project(line: &str) -> Value {
    if let Some(rest) = line.strip_prefix("blocking: candidate ") {
        if let Some((kind, desc)) = rest.split_once(' ')
            && let Some((name, tail)) = desc.rsplit_once("; recorded as ")
            && let Some(id) = record(tail.split(',').next().unwrap_or_default())
        {
            let mut event = json!({"kind":"candidate","record":id});
            if kind == "win.firewall_rule" {
                event["kind"] = "firewall".into();
                if let Some(label) = name.strip_prefix("firewall rule ")
                    && firewall(label)
                    && tail.find(',') == Some(20)
                {
                    event["label"] = label.into();
                }
            }
            return event;
        }
        return json!({"kind":"untracked"});
    }
    if line.starts_with("blocking: conflict ") {
        let mut event = json!({"kind":"conflict"});
        if let Some((_, id)) = line
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once("(record "))
            && let Some(id) = record(id)
        {
            event["record"] = id.into();
        }
        return event;
    }
    if let Some((n, desc)) = line
        .strip_prefix("blocking: open record ")
        .and_then(|s| s.split_once(' '))
        && let Some(id) = record(n)
    {
        let mut event = json!({"kind":"open","record":id});
        for direction in ["Inbound", "Outbound"] {
            if desc.contains(&format!("easytier-core.exe ({direction})")) {
                event["label"] = format!("easytier-core.exe {direction}").into();
                break;
            }
        }
        return event;
    }
    if let Some((n, desc)) = line
        .strip_prefix("product record ")
        .and_then(|s| s.split_once(" (driver Service { name: \""))
        && n.len() == 20
        && record(n).is_some()
        && let Some((name, _)) = desc.split_once('"')
        && matches!(name, "WinDivert" | "wintun")
    {
        return json!({"kind":"driver","label":name,"record":n});
    }
    let lower = line.to_ascii_lowercase();
    let kind = if line.starts_with("blocking: sweep failed:") {
        "sweep"
    } else if lower.starts_with("blocking: generation ") && lower.contains(" not closed") {
        "generation"
    } else if lower.contains("service is disabled and ownership data retained") {
        "disabled"
    } else if lower.starts_with("reclaim:") {
        "reclaim"
    } else {
        "omitted"
    };
    json!({"kind":kind})
}

#[derive(Default)]
pub(crate) struct Lines {
    tail: Vec<u8>,
    discard: bool,
}

pub(crate) struct Frames<F> {
    id: u128,
    seq: u32,
    lost: bool,
    emit: F,
}

impl<F: FnMut(&str) -> bool> Frames<F> {
    pub fn new(id: u128, emit: F) -> Self {
        Self {
            id,
            seq: 0,
            lost: false,
            emit,
        }
    }

    fn send(&mut self, source: &str, event: Value) {
        self.seq += 1;
        let data = STANDARD.encode(event.to_string());
        let total = data.len().div_ceil(160);
        for i in 0..total {
            let piece = &data[i * 160..data.len().min((i + 1) * 160)];
            self.lost |= !(self.emit)(&format!(
                "MSID1|{:032x}|{}|{source}|{}/{total}|{piece}",
                self.id,
                self.seq,
                i + 1
            ));
        }
    }

    // An empty read flushes the last unterminated line at EOF.
    pub fn feed(&mut self, stream: &str, lines: &mut Lines, chunk: &[u8]) {
        for &byte in chunk.iter().chain(chunk.is_empty().then_some(&b'\n')) {
            if byte == b'\n' {
                if !lines.discard {
                    let line = String::from_utf8_lossy(&lines.tail);
                    if !line.trim().is_empty() {
                        if self.seq < 1024 {
                            self.send(stream, project(line.trim()));
                        } else {
                            self.lost = true;
                        }
                    }
                }
                lines.tail.clear();
                lines.discard = false;
            } else if lines.tail.len() >= 4096 {
                lines.discard = true;
                self.lost = true;
            } else {
                lines.tail.push(byte);
            }
        }
    }

    pub fn end(mut self, code: i32, timeout: bool, incomplete: bool) {
        self.send(
            "end",
            json!({"kind":"end","code":code,"timeout":timeout,"lost":self.lost || incomplete}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_allowlisted_fields_cross_the_boundary() {
        for (raw, expected) in [
            (
                r"blocking: candidate win.registry registry key HKLM\Example; recorded as 9",
                json!({"kind":"candidate","record":"00000000000000000009"}),
            ),
            (
                "blocking: candidate win.firewall_rule firewall rule private; recorded as 8",
                json!({"kind":"firewall","record":"00000000000000000008"}),
            ),
            (
                "blocking: candidate win.interface private",
                json!({"kind":"untracked"}),
            ),
            (
                "blocking: conflict private (record 3)",
                json!({"kind":"conflict","record":"00000000000000000003"}),
            ),
            ("blocking: sweep failed: private", json!({"kind":"sweep"})),
            (
                "blocking: open record 6 private easytier-core.exe (Outbound)",
                json!({"kind":"open","record":"00000000000000000006","label":"easytier-core.exe Outbound"}),
            ),
            (
                "product record 00000000000000000012 (driver Service { name: \"wintun\" })",
                json!({"kind":"driver","record":"00000000000000000012","label":"wintun"}),
            ),
            ("unknown free text", json!({"kind":"omitted"})),
        ] {
            assert_eq!(project(raw), expected);
        }
    }
    #[test]
    fn split_lines_and_frames_round_trip() {
        let mut out = vec![];
        let mut f = Frames::new(1, |s| {
            out.push(s.to_owned());
            true
        });
        let mut lines = Lines::default();
        f.feed(
            "StandardOutput",
            &mut lines,
            b"blocking: candidate win.fire",
        );
        f.feed("StandardOutput",&mut lines,b"wall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Inbound); recorded as 00000000000000000777, private\r\n");
        f.feed("StandardError",&mut lines,b"blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Outbound); recorded as 00000000000000000778, private");
        f.feed("StandardError", &mut lines, b"");
        f.end(11, false, false);
        assert!(out[0].starts_with("MSID1|00000000000000000000000000000001|1|StandardOutput|"));
        let decode = |n| {
            let data = out
                .iter()
                .filter(|s| s.split('|').nth(2) == Some(&format!("{n}")))
                .map(|s| s.rsplit('|').next().unwrap())
                .collect::<String>();
            serde_json::from_slice::<Value>(&STANDARD.decode(data).unwrap()).unwrap()
        };
        assert_eq!(
            decode(1),
            json!({"kind":"firewall","record":"00000000000000000777","label":"EasyTier etd-403c2d4b - TCP Protocol (Inbound)"})
        );
        assert_eq!(decode(2)["record"], "00000000000000000778");
        assert_eq!(
            decode(3),
            json!({"kind":"end","code":11,"lost":false,"timeout":false})
        );
    }
    #[test]
    fn chunks_are_bounded_and_share_one_sequence_number() {
        let mut out = vec![];
        let mut frames = Frames::new(42, |s| {
            out.push(s.to_owned());
            true
        });
        let event = json!({"kind":"omitted", "label":"x".repeat(100)});
        frames.send("StandardError", event.clone());
        assert_eq!(out.len(), 2);
        let mut encoded = String::new();
        for (i, frame) in out.iter().enumerate() {
            let header = format!("MSID1|{:032x}|1|StandardError|{}/2|", 42, i + 1);
            let piece = frame.strip_prefix(&header).unwrap();
            assert!(piece.len() <= 160);
            encoded.push_str(piece);
        }
        assert_eq!(
            STANDARD.decode(encoded).unwrap(),
            event.to_string().as_bytes()
        );
    }

    #[test]
    fn overflow_is_bounded_and_reported() {
        let mut last = String::new();
        let mut f = Frames::new(2, |s| {
            last = s.to_owned();
            true
        });
        let mut lines = Lines::default();
        f.feed("StandardError", &mut lines, &[b'a'; 4097]);
        f.feed("StandardError", &mut lines, b"\n");
        assert_eq!(f.seq, 0);
        f.feed("StandardError", &mut lines, &b"line\n".repeat(1030));
        f.end(-1, true, false);
        assert!(last.contains("|1025|end|1/1|"));
        let value: Value =
            serde_json::from_slice(&STANDARD.decode(last.rsplit('|').next().unwrap()).unwrap())
                .unwrap();
        assert_eq!(
            value,
            json!({"kind":"end","code":-1,"lost":true,"timeout":true})
        );
    }
}
