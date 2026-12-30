//! Bounded log buffers (kernel stdout / stderr per instance, host notices)
//! with live following for `StreamLogs`.
use crate::api::LogStream;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};
use etd_contract::LogLine;
use futures_util::StreamExt;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use x25519_dalek::{PublicKey, StaticSecret};

/// Values and their known kernel representations. It deliberately has no Debug.
/// Keep patterns grouped by the generation, not by the number of secrets.
#[derive(Clone, Default)]
pub(crate) struct Secrets {
    current: Vec<Vec<u8>>,
    previous: Vec<Vec<u8>>,
}

impl Secrets {
    pub(crate) fn remember(&mut self, spec: &etd_contract::NetworkSpec) {
        let mut next = Vec::new();
        if let Some(secret) = &spec.network_secret {
            next.push(secret.as_bytes().to_vec());
        }
        let keys = etd_contract::configuration_secrets(spec);

        for key in keys {
            next.push(key.as_bytes().to_vec());
            next.push(key.trim().as_bytes().to_vec());
            for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
                if let Ok(bytes) = engine.decode(key.trim())
                    && let Ok(raw) = <[u8; 32]>::try_from(bytes)
                {
                    private_key_patterns(&mut next, raw);
                    // Applying this to a supplied public key as well is conservative:
                    // the private/credential sources are all 32-byte X25519 material.
                    key_patterns(
                        &mut next,
                        PublicKey::from(&StaticSecret::from(raw)).to_bytes(),
                    );
                    break;
                }
            }
        }
        for uri in spec
            .peers
            .iter()
            .chain(&spec.listeners)
            .chain(&spec.mapped_listeners)
        {
            if let Some((_, rest)) = uri.split_once("://") {
                if let Some((_, query)) = rest.split_once('?') {
                    for pair in query.split('&') {
                        if let Some((key, value)) = pair.split_once('=')
                            && sensitive_label(key)
                        {
                            next.push(value.as_bytes().to_vec());
                            next.push(value.replace('+', " ").into_bytes());
                        }
                    }
                }
                let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                if let Some((userinfo, _)) = authority.rsplit_once('@') {
                    next.push(userinfo.as_bytes().to_vec());
                    next.extend(userinfo.split(':').map(|part| part.as_bytes().to_vec()));
                }
            }
        }

        let decoded: Vec<_> = next.iter().filter_map(|v| decode_percent(v)).collect();
        next.extend(decoded);
        // The journal serializes event strings as JSON and some kernel
        // diagnostics format the same strings with Rust Debug.
        let mut escaped = Vec::new();
        for bytes in &next {
            if let Ok(s) = std::str::from_utf8(bytes)
                && s.chars().any(|c| c.escape_debug().count() > 1)
            {
                for literal in [
                    format!("{s:?}"),
                    serde_json::to_string(s).expect("string serialization"),
                ] {
                    escaped.push(literal.as_bytes()[1..literal.len() - 1].to_vec());
                }
            }
        }
        next.extend(escaped);
        next.retain(|p| !p.is_empty());
        next.sort();
        next.dedup();
        if next != self.current {
            self.previous = std::mem::replace(&mut self.current, next);
        }
    }

    pub(crate) fn include_portal_key(&mut self, key: &[u8; 32]) {
        private_key_patterns(&mut self.current, *key);
        key_patterns(
            &mut self.current,
            PublicKey::from(&StaticSecret::from(*key)).to_bytes(),
        );
    }
    // Portable rows can contain plain URI paths and DNS labels. Cover text
    // credentials hidden in either, including common alternate encodings.
    pub(crate) fn include_portable_encodings(&mut self) {
        // Userinfo read from a saved URI may itself be percent-encoded.
        // Its decoded username or password can appear as ordinary text elsewhere.
        let decoded: Vec<_> = self
            .current
            .iter()
            .filter_map(|value| decode_percent(value))
            .flat_map(|value| {
                value
                    .split(|b| *b == b':')
                    .filter(|part| !part.is_empty())
                    .map(<[u8]>::to_vec)
                    .chain(std::iter::once(value.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        self.current.extend(decoded);
        self.current.sort_unstable();
        self.current.dedup();
        let mut extra = Vec::new();
        for value in &self.current {
            for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
                extra.push(engine.encode(value).into_bytes());
            }
            extra.push(
                value
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
                    .into_bytes(),
            );
            extra.push(
                value
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<String>()
                    .into_bytes(),
            );
        }
        self.current.extend(extra);
        self.current.sort_unstable();
        self.current.dedup();
    }
    pub(crate) fn patterns(&self) -> Vec<&[u8]> {
        let mut all: Vec<_> = self
            .current
            .iter()
            .chain(&self.previous)
            .map(Vec::as_slice)
            .collect();
        // Match the longest representation before a shorter substring.
        all.sort_by_key(|pattern| std::cmp::Reverse(pattern.len()));
        all
    }

    pub(crate) fn redact(&self, text: &str) -> String {
        let matched = redact_bytes(text.as_bytes(), &self.patterns());
        redact_fields(&String::from_utf8_lossy(&matched))
    }

    pub(crate) fn redact_query(&self, query: &mut etd_contract::v1::QueryResponse) {
        use etd_contract::v1::query_response::Result;
        // Only the three legacy projections can pass through the VIEWER query path.
        let redact = |value: &mut String| *value = self.redact(value);
        match &mut query.result {
            Some(Result::Nodes(nodes)) => {
                for node in &mut nodes.nodes {
                    redact(&mut node.hostname);
                    redact(&mut node.ipv4_cidr);
                    redact(&mut node.ipv6_cidr);
                    redact(&mut node.version);
                    redact(&mut node.nat_type);
                    node.tunnels.iter_mut().for_each(redact);
                }
            }
            Some(Result::Routes(routes)) => {
                for route in &mut routes.routes {
                    redact(&mut route.hostname);
                    redact(&mut route.ipv4_cidr);
                    route.proxy_cidrs.iter_mut().for_each(redact);
                }
            }
            Some(Result::Traffic(_)) | None => {}
            Some(_) => query.result = None,
        }
    }
}

fn sensitive_label(label: &str) -> bool {
    let decoded = decode_percent(label.as_bytes());
    let label = decoded
        .as_deref()
        .and_then(|s| std::str::from_utf8(s).ok())
        .unwrap_or(label)
        .to_ascii_lowercase();
    ["secret", "password", "key", "credential", "auth", "token"]
        .iter()
        .any(|name| label.contains(name))
}

// Mask labelled values generated by the kernel itself, including credentials
// that were never supplied to the host.
fn redact_fields(text: &str) -> String {
    let mut out = String::new();
    let mut start = 0;
    for (offset, separator) in text.match_indices(['=', ':']) {
        if offset < start {
            continue;
        }
        if text[offset..].starts_with("://") {
            let authority = text[offset + 3..]
                .split(['/', '?', '#', ' ', '\t', '\n', '\r'])
                .next()
                .unwrap_or_default();
            if let Some((userinfo, _)) = authority.rsplit_once('@') {
                out.push_str(&text[start..offset + 3]);
                out.push_str(REDACTED);
                start = offset + 3 + userinfo.len();
                continue;
            }
        }
        // Redirect credentials may be absent from the saved spec. A comma
        // separates log fields, but is legal inside a URI query value.
        let query_key = if separator == "=" {
            text[..offset]
                .rfind(|c: char| {
                    c.is_whitespace() || matches!(c, '?' | '&' | '#' | '=' | '"' | '\'')
                })
                .and_then(|i| text[i..offset].strip_prefix(['?', '&']))
        } else {
            None
        };
        let label = query_key.unwrap_or_else(|| {
            text[..offset]
                .trim_end_matches([' ', '\t', '"', '\''])
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '%')
                .next()
                .unwrap_or_default()
        });
        if !sensitive_label(label) {
            continue;
        }
        let value = &text[offset + 1..];
        let value = if query_key.is_some() {
            value
        } else {
            value.trim_start()
        };
        let len = if let Some(quote @ ('"' | '\'')) = value.chars().next() {
            value[1..]
                .match_indices(quote)
                .find(|(i, _)| !value[..i + 1].ends_with('\\'))
                .map_or(value.len(), |(i, _)| i + 2)
        } else if query_key.is_some() {
            value
                .find(|c: char| c.is_whitespace() || matches!(c, '&' | '#' | '"' | '\''))
                .unwrap_or(value.len())
        } else if label.eq_ignore_ascii_case("authorization") {
            value.find(['\n', '\r', ',']).unwrap_or(value.len())
        } else {
            value
                .find([' ', '\t', '\n', '\r', ',', '&', '}', ']'])
                .unwrap_or(value.len())
        };
        let at = text.len() - value.len();
        out.push_str(&text[start..at]);
        out.push_str(REDACTED);
        start = at + len;
    }
    out.push_str(&text[start..]);
    out
}

fn decode_percent(value: &[u8]) -> Option<Vec<u8>> {
    if !value.contains(&b'%') {
        return None;
    }
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.iter().copied();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    Some(out)
}
fn private_key_patterns(patterns: &mut Vec<Vec<u8>>, mut raw: [u8; 32]) {
    key_patterns(patterns, raw);
    // X25519 decodes a scalar by clearing three low bits and setting bit 254.
    raw[0] &= 248;
    raw[31] &= 127;
    raw[31] |= 64;
    key_patterns(patterns, raw);
}
fn key_patterns(patterns: &mut Vec<Vec<u8>>, raw: [u8; 32]) {
    patterns.push(raw.to_vec());
    patterns.push(String::from_utf8_lossy(&raw).into_owned().into_bytes());
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        patterns.push(engine.encode(raw).into_bytes());
    }
    patterns.push(
        raw.iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .into_bytes(),
    );
    patterns.push(
        raw.iter()
            .map(|b| format!("{b:02X}"))
            .collect::<String>()
            .into_bytes(),
    );
    patterns.push(
        raw.iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
            .into_bytes(),
    );
    patterns.push(format!("{raw:?}").into_bytes());
    patterns.push(format!("{raw:x?}").into_bytes());
    patterns.push(format!("{raw:X?}").into_bytes());
}

pub(crate) struct LogBook {
    capacity: usize,
    lines: Mutex<VecDeque<LogLine>>,
    live: broadcast::Sender<LogLine>,
}

impl LogBook {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            lines: Mutex::new(VecDeque::new()),
            live: broadcast::channel(capacity.clamp(16, 4096)).0,
        }
    }

    pub(crate) fn push(&self, line: LogLine) {
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        if lines.len() == self.capacity {
            lines.pop_front();
        }
        lines.push_back(line.clone());
        // Sent under the lock so `stream` can split tail and live exactly.
        let _ = self.live.send(line);
    }

    /// The last `tail` lines, then (with `follow`) every new line, with no
    /// gap or duplicate between the two (subscribed under the buffer lock).
    pub(crate) fn stream(&self, tail: usize, follow: bool) -> LogStream {
        let lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        let rx = follow.then(|| self.live.subscribe());
        let skip = lines.len().saturating_sub(tail);
        let past: Vec<LogLine> = lines.iter().skip(skip).cloned().collect();
        drop(lines);
        let head = futures_util::stream::iter(past);
        match rx {
            None => head.boxed(),
            Some(rx) => {
                let live = BroadcastStream::new(rx).filter_map(|r| async move { r.ok() });
                head.chain(live).boxed()
            }
        }
    }
}

/// Longest partial line kept while waiting for its end.
const MAX_PARTIAL: usize = 64 * 1024;

/// Splits kernel output into lines across chunk boundaries, so a secret
/// that arrives in two chunks is still seen (and redacted) as a whole.
///
/// A line longer than [`MAX_PARTIAL`] without a newline is emitted in
/// pieces. Before a piece is cut the whole pending text is redacted, and
/// the last `longest secret - 1` bytes stay behind: any secret not yet
/// replaced is incomplete, so it starts inside that tail and is matched
/// once the rest arrives. No secret survives a cut.
///
/// Matching is per line, so a secret must not contain a line break: Plan
/// refuses such a network secret (INVALID_SPEC, msg#650). Patterns include
/// JSON and Rust Debug representations of the configured values.
#[derive(Default)]
pub(crate) struct LineBuffer {
    partial: Vec<u8>,
}

impl LineBuffer {
    /// Complete lines of `bytes` together with what came before, redacted.
    pub(crate) fn push(&mut self, bytes: &[u8], secrets: &[impl AsRef<[u8]>]) -> Vec<String> {
        self.partial.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.partial.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).collect();
            lines.extend(text(&line[..end], secrets));
        }
        if self.partial.len() > MAX_PARTIAL {
            self.partial = redact_bytes(&self.partial, secrets);
            let keep = secrets
                .iter()
                .map(|s| s.as_ref().len())
                .max()
                .unwrap_or(0)
                .saturating_sub(1);
            let mut cut = self.partial.len().saturating_sub(keep);
            // Never split a UTF-8 character.
            while cut > 0 && cut < self.partial.len() && self.partial[cut] & 0xC0 == 0x80 {
                cut -= 1;
            }
            let piece: Vec<u8> = self.partial.drain(..cut).collect();
            lines.extend(text(&piece, secrets));
        }
        lines
    }

    /// What is left once the stream ended, redacted.
    pub(crate) fn finish(&mut self, secrets: &[impl AsRef<[u8]>]) -> Option<String> {
        text(&std::mem::take(&mut self.partial), secrets)
    }
}

fn text(bytes: &[u8], secrets: &[impl AsRef<[u8]>]) -> Option<String> {
    let s = String::from_utf8_lossy(&redact_bytes(bytes, secrets)).into_owned();
    let s = s.trim_end_matches('\r');
    (!s.is_empty()).then(|| s.to_string())
}

const REDACTED: &str = "<redacted>";

/// Every exact occurrence of a secret replaced.
fn redact_bytes(bytes: &[u8], secrets: &[impl AsRef<[u8]>]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for s in secrets.iter().map(AsRef::as_ref).filter(|s| !s.is_empty()) {
        if !out.windows(s.len()).any(|w| w == s) {
            continue;
        }
        let mut next = Vec::with_capacity(out.len());
        let mut i = 0;
        while i < out.len() {
            if out[i..].starts_with(s) {
                next.extend_from_slice(REDACTED.as_bytes());
                i += s.len();
            } else {
                next.push(out[i]);
                i += 1;
            }
        }
        out = next;
    }
    out
}

/// Every exact occurrence of a secret replaced.
#[cfg(test)]
fn redact(text: &str, secrets: &[String]) -> String {
    String::from_utf8_lossy(&redact_bytes(text.as_bytes(), secrets)).into_owned()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_values_and_discovery_credentials_never_reach_diagnostics() {
        let marker = format!("{}\\\"\u{1}end", std::process::id());
        let mut secrets = Secrets::default();
        secrets.remember(&etd_contract::NetworkSpec {
            network_secret: Some(marker.clone()),
            peers: vec![format!("https://relay.test/path?credential=bound-{marker}")],
            ..Default::default()
        });
        for encoded in [
            format!("{marker:?}"),
            serde_json::to_string(&marker).unwrap(),
        ] {
            assert_eq!(secrets.redact(&encoded), "\"<redacted>\"");
        }
        assert_eq!(
            secrets.redact(&format!("failure bound-{marker}")),
            "failure <redacted>"
        );
        for name in [
            "auth",
            "access_token",
            "secret",
            "apiKey",
            "credential",
            "Password",
            "%61uth",
        ] {
            let line = format!(
                "GET https://host/path?{name}={}&region=us OK",
                std::process::id()
            );
            assert_eq!(
                redact_fields(&line),
                format!("GET https://host/path?{name}=<redacted>&region=us OK")
            );
        }
    }

    #[test]
    fn redirect_query_masks_punctuation_until_the_uri_boundary() {
        let marker = uuid::Uuid::new_v4();
        for end in ["&region=us", "#fragment", " failed", "\"", "'", ""] {
            let prefix = "error https://relay.test/path?via=http&auth=";
            let error = format!("{prefix}redirect,;:{marker}=={end}");
            assert_eq!(
                Secrets::default().redact(&error),
                format!("{prefix}<redacted>{end}")
            );
        }
        assert_eq!(
            redact_fields("https://host/?auth= failed"),
            "https://host/?auth=<redacted> failed"
        );
        assert_eq!(
            redact_fields(&format!("token={marker},retry=true")),
            "token=<redacted>,retry=true"
        );
    }

    #[test]
    fn labelled_values_do_not_hide_the_rest_of_the_line() {
        let marker = uuid::Uuid::new_v4().to_string();
        assert_eq!(
            redact_fields(&format!("peer tcp://{marker}@example.test:9 up")),
            "peer tcp://<redacted>@example.test:9 up"
        );
        let text = format!("PrivateKey = {marker} token=\"{marker} more\" state=up");
        assert_eq!(
            redact_fields(&text),
            "PrivateKey = <redacted> token=<redacted> state=up"
        );
    }

    #[test]
    fn synthetic_key_representations_and_derived_public_are_redacted() {
        use etd_contract::v1::{OwnKeys, SecureMode, secure_mode::KeySource};
        // In-memory synthetic input, not a configured network key or fixture.
        let raw = std::array::from_fn(|i| (i + 37) as u8);
        let spec = etd_contract::NetworkSpec {
            secure_mode: Some(SecureMode {
                key_source: Some(KeySource::OwnKeys(OwnKeys {
                    private_key: Some(STANDARD.encode(raw)),
                    ..Default::default()
                })),
            }),
            ..Default::default()
        };
        let mut secrets = Secrets::default();
        secrets.remember(&spec);
        assert_eq!(
            secrets.redact(&format!("failed: {}", STANDARD.encode(raw))),
            "failed: <redacted>"
        );
        assert_eq!(secrets.redact("adapter"), "adapter");
        let mut representations = Vec::new();
        key_patterns(&mut representations, raw);
        key_patterns(
            &mut representations,
            PublicKey::from(&StaticSecret::from(raw)).to_bytes(),
        );
        for repr in representations {
            let mut line = Vec::from(b"prefix ");
            line.extend(repr);
            line.extend(b" suffix");
            assert!(redact_bytes(&line, &secrets.patterns()) == b"prefix <redacted> suffix");
        }
    }

    #[test]
    fn lines_span_chunks_and_secrets_are_redacted() {
        let secrets = vec!["s3cret".to_string()];
        let mut b = LineBuffer::default();
        assert!(b.push(b"peer key=s3c", &secrets).is_empty());
        let lines = b.push(b"ret ok\r\nnext s3cr", &secrets);
        assert_eq!(lines, vec!["peer key=<redacted> ok".to_string()]);
        assert_eq!(b.finish(&secrets), Some("next s3cr".into()));
        assert_eq!(redact("a s3cret b", &secrets), "a <redacted> b");
        assert_eq!(redact("nothing", &[String::new()]), "nothing");
    }

    /// An endless line, cut at the buffer limit at every possible offset
    /// of the secret: the secret never appears in any emitted piece.
    #[test]
    fn a_secret_straddling_the_buffer_limit_is_redacted() {
        let secrets = vec!["a-much-longer-secret".to_string(), "s3cret".to_string()];
        for offset in 0..secrets[0].len() + 2 {
            for secret in &secrets {
                let mut b = LineBuffer::default();
                let filler = vec![b'x'; MAX_PARTIAL - offset];
                let mut out = b.push(&filler, &secrets);
                for chunk in secret.as_bytes().chunks(3) {
                    out.extend(b.push(chunk, &secrets));
                }
                out.extend(b.push(&vec![b'y'; MAX_PARTIAL + 7], &secrets));
                out.extend(b.push(b" tail\nsecond line ", &secrets));
                out.extend(b.push(secret.as_bytes(), &secrets));
                out.extend(b.finish(&secrets));
                let all: String = out.concat();
                assert!(
                    secrets.iter().all(|s| !all.contains(s.as_str())),
                    "offset {offset}: leaked"
                );
                assert_eq!(all.matches(REDACTED).count(), 2, "offset {offset}");
                assert!(out.iter().any(|l| l == "second line <redacted>"));
            }
        }
    }

    #[test]
    fn utf8_is_never_split_at_a_cut() {
        let mut b = LineBuffer::default();
        let secrets = vec!["kéy-secret".to_string()];
        let mut out = b.push(&"é".repeat(MAX_PARTIAL / 2 + 3).into_bytes(), &secrets);
        out.extend(b.finish(&secrets));
        assert!(out.iter().all(|l| !l.contains('\u{FFFD}')));
    }
}
