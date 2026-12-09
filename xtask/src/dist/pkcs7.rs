//! The certificates an Authenticode PKCS#7 SignedData carries: just enough
//! DER to check that a signed kernel file brings its issuing CA along, so an
//! offline PC can build the chain to the pinned CA (msg#6170).

use crate::fetch_cores::sha256;
use anyhow::{Result, bail, ensure};

/// The signedData content type, 1.2.840.113549.1.7.2.
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];

/// One DER element: its tag, its contents, the whole encoding, and what
/// follows it.
struct Tlv<'a> {
    tag: u8,
    body: &'a [u8],
    raw: &'a [u8],
    rest: &'a [u8],
}

fn tlv(input: &[u8]) -> Result<Tlv<'_>> {
    let [tag, first, ..] = *input else {
        bail!("truncated DER");
    };
    let (len, header) = match first {
        0..=0x7f => (usize::from(first), 2),
        0x81..=0x84 => {
            let n = usize::from(first & 0x7f);
            ensure!(input.len() >= 2 + n, "truncated DER length");
            let len = input[2..2 + n]
                .iter()
                .fold(0usize, |len, &b| (len << 8) | usize::from(b));
            (len, 2 + n)
        }
        _ => bail!("unsupported DER length"),
    };
    let end = header
        .checked_add(len)
        .filter(|&end| end <= input.len())
        .ok_or_else(|| anyhow::anyhow!("DER element overruns its container"))?;
    Ok(Tlv {
        tag,
        body: &input[header..end],
        raw: &input[..end],
        rest: &input[end..],
    })
}

fn expect<'a>(input: &'a [u8], tag: u8, what: &str) -> Result<Tlv<'a>> {
    let element = tlv(input)?;
    ensure!(
        element.tag == tag,
        "{what}: tag {:#04x}, expected {tag:#04x}",
        element.tag
    );
    Ok(element)
}

/// SHA-256 (lowercase hex) of every certificate's DER SubjectPublicKeyInfo.
pub(super) fn certificate_spkis(pkcs7: &[u8]) -> Result<Vec<String>> {
    let content_info = expect(pkcs7, 0x30, "ContentInfo")?;
    let kind = expect(content_info.body, 0x06, "content type")?;
    ensure!(kind.body == SIGNED_DATA, "the PKCS#7 is not SignedData");
    let explicit = expect(kind.rest, 0xa0, "content")?;
    let signed_data = expect(explicit.body, 0x30, "SignedData")?;
    let version = expect(signed_data.body, 0x02, "version")?;
    let digests = expect(version.rest, 0x31, "digestAlgorithms")?;
    let encapsulated = expect(digests.rest, 0x30, "encapContentInfo")?;
    let certificates = expect(encapsulated.rest, 0xa0, "certificates")?;
    let mut spkis = Vec::new();
    let mut rest = certificates.body;
    while !rest.is_empty() {
        let certificate = expect(rest, 0x30, "Certificate")?;
        rest = certificate.rest;
        let tbs = expect(certificate.body, 0x30, "TBSCertificate")?;
        let mut field = tbs.body;
        if tlv(field)?.tag == 0xa0 {
            field = tlv(field)?.rest;
        }
        // serialNumber, signature, issuer, validity, subject.
        for (tag, what) in [
            (0x02, "serialNumber"),
            (0x30, "signature"),
            (0x30, "issuer"),
            (0x30, "validity"),
            (0x30, "subject"),
        ] {
            field = expect(field, tag, what)?.rest;
        }
        spkis.push(sha256(expect(field, 0x30, "subjectPublicKeyInfo")?.raw));
    }
    Ok(spkis)
}

/// Test fixtures: a SignedData carrying certificates with the given
/// SubjectPublicKeyInfo encodings.
#[cfg(test)]
pub(crate) mod fixture {
    fn element(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match body.len() {
            len @ 0..0x80 => out.push(len as u8),
            len @ 0x80..0x100 => out.extend([0x81, len as u8]),
            len => out.extend([0x82, (len >> 8) as u8, len as u8]),
        }
        out.extend_from_slice(body);
        out
    }

    pub fn spki(seed: u8) -> Vec<u8> {
        element(0x30, &element(0x03, &[0, seed, seed, seed]))
    }

    pub fn signed_data(spkis: &[Vec<u8>]) -> Vec<u8> {
        let empty = element(0x30, &[]);
        let mut certificates = Vec::new();
        for spki in spkis {
            let mut tbs = element(0xa0, &element(0x02, &[2]));
            tbs.extend(element(0x02, &[1]));
            for _ in 0..4 {
                tbs.extend(&empty);
            }
            tbs.extend(spki);
            certificates.extend(element(0x30, &element(0x30, &tbs)));
        }
        let mut body = element(0x02, &[1]);
        body.extend(element(0x31, &[]));
        body.extend(element(0x30, &[]));
        body.extend(element(0xa0, &certificates));
        let mut info = element(0x06, super::SIGNED_DATA);
        info.extend(element(0xa0, &element(0x30, &body)));
        element(0x30, &info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_every_certificate_key_in_order() {
        let keys = [fixture::spki(1), fixture::spki(2)];
        let spkis = certificate_spkis(&fixture::signed_data(&keys)).unwrap();
        assert_eq!(spkis, [sha256(&keys[0]), sha256(&keys[1])]);
        assert!(
            certificate_spkis(&fixture::signed_data(&[]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn malformed_signed_data_is_refused() {
        let good = fixture::signed_data(&[fixture::spki(1)]);
        assert!(certificate_spkis(&good[..good.len() - 1]).is_err());
        assert!(certificate_spkis(&[0x30, 0x00]).is_err());
        let mut other_type = good.clone();
        other_type[4 + SIGNED_DATA.len() - 1] ^= 1;
        assert!(certificate_spkis(&other_type).is_err());
    }
}
