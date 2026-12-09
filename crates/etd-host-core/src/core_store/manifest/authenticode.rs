//! The Authenticode digest of a PE file, and the layout rules a signed
//! kernel file must follow (topic#159, doc#82 "check_sign").
//!
//! The digest is a SHA-256 over every byte of the file except the 4-byte
//! `CheckSum` header field, the 8-byte certificate-table directory entry and
//! the certificate table itself. An unsigned file is hashed as if padded with
//! zeros to an 8-byte boundary, because signing pads it so before appending
//! the table; the upstream file and our signed copy of it therefore have the
//! same digest. This is stricter than Windows' own section-by-section digest:
//! no byte outside the three regions escapes it.
//!
//! A signed file must end with exactly one well-formed `WIN_CERTIFICATE`
//! (revision 2.0, PKCS#7): nothing follows it but at most 7 zero bytes, and
//! the PKCS#7 blob fills it. No data can hide in the unhashed signature
//! block (the padding trick behind CVE-2013-3900).
//!
//! Plain `std` plus `sha2`, so `xtask` includes this file by `#[path]` to
//! compute the same pin from the upstream release.

use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

/// The Authenticode view of a PE file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub digest: [u8; 32],
    /// Whether the file carries a certificate table.
    pub signed: bool,
    /// The PKCS#7 SignedData DER of a signed file; empty when unsigned.
    pub pkcs7: Vec<u8>,
}

#[derive(Debug)]
pub enum PeError {
    Io(io::Error),
    /// Not a PE file this check understands.
    Format(&'static str),
    /// A certificate table that breaks the layout rules.
    Signature(&'static str),
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "cannot read the file: {error}"),
            Self::Format(why) => write!(f, "not a valid PE file: {why}"),
            Self::Signature(why) => write!(f, "malformed signature block: {why}"),
        }
    }
}

impl std::error::Error for PeError {}

impl From<io::Error> for PeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

const WIN_CERT_REVISION_2_0: u16 = 0x0200;
const WIN_CERT_TYPE_PKCS_SIGNED_DATA: u16 = 0x0002;
/// The certificate table is entry 4 of the data directories.
const CERTIFICATE_TABLE: u64 = 4;

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, PeError> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(PeError::Format("truncated header"))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, PeError> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(PeError::Format("truncated header"))
}

fn read_at(file: &mut (impl Read + Seek), at: u64, len: usize) -> Result<Vec<u8>, PeError> {
    file.seek(SeekFrom::Start(at))?;
    let mut buffer = vec![0; len];
    file.read_exact(&mut buffer)
        .map_err(|_| PeError::Format("truncated file"))?;
    Ok(buffer)
}

/// Hash `[start, end)` of the file into `hash`.
fn hash_range(
    file: &mut (impl Read + Seek),
    hash: &mut Sha256,
    start: u64,
    end: u64,
) -> Result<(), PeError> {
    file.seek(SeekFrom::Start(start))?;
    let mut left = end - start;
    let mut buffer = [0; 64 * 1024];
    while left > 0 {
        let want = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        file.read_exact(&mut buffer[..want])
            .map_err(|_| PeError::Format("truncated file"))?;
        hash.update(&buffer[..want]);
        left -= want as u64;
    }
    Ok(())
}

/// The length of the DER element at the start of `bytes` (tag, length and
/// contents), for a definite-length SEQUENCE.
fn der_sequence_len(bytes: &[u8]) -> Result<usize, PeError> {
    let bad = PeError::Signature("the PKCS#7 blob is not a DER SEQUENCE");
    if bytes.first() != Some(&0x30) {
        return Err(bad);
    }
    let first = *bytes
        .get(1)
        .ok_or(PeError::Signature("truncated PKCS#7 blob"))?;
    let (header, contents) = if first < 0x80 {
        (2, usize::from(first))
    } else {
        let count = usize::from(first & 0x7f);
        // 0x80 is the indefinite form, which DER forbids.
        if count == 0 || count > 4 {
            return Err(bad);
        }
        let digits = bytes
            .get(2..2 + count)
            .ok_or(PeError::Signature("truncated PKCS#7 blob"))?;
        if digits[0] == 0 {
            return Err(bad);
        }
        let value = digits
            .iter()
            .fold(0usize, |value, &digit| (value << 8) | usize::from(digit));
        (2 + count, value)
    };
    header
        .checked_add(contents)
        .ok_or(PeError::Signature("PKCS#7 length overflows"))
}

/// Read a PE file's Authenticode digest and check the layout of its
/// certificate table, if any.
pub fn read(file: &mut (impl Read + Seek)) -> Result<Image, PeError> {
    let len = file.seek(SeekFrom::End(0))?;
    let dos = read_at(file, 0, 64)?;
    if &dos[..2] != b"MZ" {
        return Err(PeError::Format("no MZ header"));
    }
    let pe = u64::from(u32_at(&dos, 0x3c)?);
    let coff = read_at(file, pe, 24)?;
    if &coff[..4] != b"PE\0\0" {
        return Err(PeError::Format("no PE signature"));
    }
    let sections = u64::from(u16_at(&coff, 6)?);
    let optional_size = u64::from(u16_at(&coff, 20)?);
    let optional = pe + 24;
    let header = read_at(
        file,
        optional,
        usize::try_from(optional_size).map_err(|_| PeError::Format("optional header size"))?,
    )?;
    let (count_at, directories_at) = match u16_at(&header, 0)? {
        0x10b => (92, 96),
        0x20b => (108, 112),
        _ => return Err(PeError::Format("unknown optional header magic")),
    };
    if u64::from(u32_at(&header, count_at)?) <= CERTIFICATE_TABLE {
        return Err(PeError::Format("no certificate table directory entry"));
    }
    let entry_at = directories_at + 8 * CERTIFICATE_TABLE as usize;
    let cert_offset = u64::from(u32_at(&header, entry_at)?);
    let cert_size = u64::from(u32_at(&header, entry_at + 4)?);
    let size_of_headers = u64::from(u32_at(&header, 60)?);
    let checksum = optional + 64;
    let entry = optional + entry_at as u64;

    // Everything the image itself occupies: headers and every section's raw data.
    let table = read_at(
        file,
        optional + optional_size,
        usize::try_from(sections * 40).map_err(|_| PeError::Format("section count"))?,
    )?;
    let mut image_end = size_of_headers;
    for section in table.as_chunks::<40>().0 {
        let size = u64::from(u32_at(section, 16)?);
        let pointer = u64::from(u32_at(section, 20)?);
        if size > 0 {
            image_end = image_end.max(pointer + size);
        }
    }
    if image_end > len || entry + 8 > size_of_headers {
        return Err(PeError::Format("headers or sections lie outside the file"));
    }

    let (hashed_end, signed, pkcs7) = match (cert_offset, cert_size) {
        (0, 0) => (len, false, Vec::new()),
        (offset, size) => {
            if offset % 8 != 0 || offset < image_end || offset.checked_add(size) != Some(len) {
                return Err(PeError::Signature(
                    "the certificate table must be 8-byte aligned, after the image and last in the file",
                ));
            }
            let mut table = read_at(
                file,
                offset,
                usize::try_from(size).map_err(|_| PeError::Signature("table size"))?,
            )?;
            let blob = check_certificate_table(&table)?;
            table.truncate(8 + blob);
            table.drain(..8);
            (offset, true, table)
        }
    };

    let mut hash = Sha256::new();
    hash_range(file, &mut hash, 0, checksum)?;
    hash_range(file, &mut hash, checksum + 4, entry)?;
    hash_range(file, &mut hash, entry + 8, hashed_end)?;
    if !signed {
        hash.update(&[0u8; 8][..((8 - hashed_end % 8) % 8) as usize]);
    }
    Ok(Image {
        digest: hash.finalize().into(),
        signed,
        pkcs7,
    })
}

/// Exactly one `WIN_CERTIFICATE` holding one PKCS#7 blob, followed by at
/// most 7 zero bytes of alignment. Returns the blob's length.
fn check_certificate_table(table: &[u8]) -> Result<usize, PeError> {
    let length = usize::try_from(u32_at(table, 0).map_err(|_| PeError::Signature("truncated"))?)
        .map_err(|_| PeError::Signature("length"))?;
    let revision = u16_at(table, 4).map_err(|_| PeError::Signature("truncated"))?;
    let kind = u16_at(table, 6).map_err(|_| PeError::Signature("truncated"))?;
    if revision != WIN_CERT_REVISION_2_0 || kind != WIN_CERT_TYPE_PKCS_SIGNED_DATA {
        return Err(PeError::Signature("not a revision 2.0 PKCS#7 certificate"));
    }
    if length <= 8 || length > table.len() {
        return Err(PeError::Signature(
            "WIN_CERTIFICATE length outside the table",
        ));
    }
    let blob = 8 + der_sequence_len(&table[8..])?;
    if blob > length {
        return Err(PeError::Signature(
            "the PKCS#7 blob overruns its WIN_CERTIFICATE",
        ));
    }
    let rest = &table[blob..];
    if rest.len() >= 8 || rest.iter().any(|&b| b != 0) {
        return Err(PeError::Signature(
            "bytes other than alignment padding after the PKCS#7 blob",
        ));
    }
    Ok(blob - 8)
}

/// A minimal PE32+ image for tests: headers, one section, optional
/// certificate table. Shared with xtask's tests through `#[path]`.
#[cfg(test)]
pub(crate) mod test_pe {
    /// `body` becomes the single section's raw data at 0x200.
    pub fn unsigned(body: &[u8]) -> Vec<u8> {
        let mut file = vec![0u8; 0x200];
        file[..2].copy_from_slice(b"MZ");
        file[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        file[0x80..0x84].copy_from_slice(b"PE\0\0");
        // COFF: x64, one section, optional header 0xf0 bytes.
        file[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        file[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        file[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
        let optional = 0x98;
        file[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        // SizeOfHeaders 0x200, NumberOfRvaAndSizes 16.
        file[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
        file[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
        let section = optional + 0xf0;
        file[section..section + 5].copy_from_slice(b".text");
        file[section + 16..section + 20].copy_from_slice(&(body.len() as u32).to_le_bytes());
        file[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());
        file.extend_from_slice(body);
        file
    }

    /// Where the certificate-table directory entry and CheckSum live.
    pub const CERT_ENTRY: usize = 0x98 + 112 + 32;
    pub const CHECKSUM: usize = 0x98 + 64;

    /// A DER SEQUENCE of `len` content bytes (a stand-in PKCS#7 blob).
    pub fn sequence(len: usize) -> Vec<u8> {
        let mut der = vec![0x30];
        if len < 0x80 {
            der.push(len as u8);
        } else if len < 0x100 {
            der.extend_from_slice(&[0x81, len as u8]);
        } else {
            der.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]);
        }
        der.extend(std::iter::repeat_n(0x5a, len));
        der
    }

    /// Sign `file` the way signtool lays it out: pad to 8 bytes, append one
    /// WIN_CERTIFICATE holding `blob`, pad the table to 8 bytes, point the
    /// directory entry at it, and change CheckSum.
    pub fn signed(mut file: Vec<u8>, blob: &[u8]) -> Vec<u8> {
        file.resize(file.len().next_multiple_of(8), 0);
        let offset = file.len();
        let length = 8 + blob.len();
        file.extend_from_slice(&(length as u32).to_le_bytes());
        file.extend_from_slice(&0x0200u16.to_le_bytes());
        file.extend_from_slice(&0x0002u16.to_le_bytes());
        file.extend_from_slice(blob);
        file.resize(file.len().next_multiple_of(8), 0);
        let size = file.len() - offset;
        file[CERT_ENTRY..CERT_ENTRY + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        file[CERT_ENTRY + 4..CERT_ENTRY + 8].copy_from_slice(&(size as u32).to_le_bytes());
        file[CHECKSUM..CHECKSUM + 4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        file
    }
}

#[cfg(test)]
mod tests {
    use super::test_pe::*;
    use super::*;
    use std::io::Cursor;

    fn image(bytes: &[u8]) -> Result<Image, PeError> {
        read(&mut Cursor::new(bytes))
    }

    #[test]
    fn signing_keeps_the_digest_of_the_upstream_file() {
        // An odd length: signing pads it before the table.
        let upstream = unsigned(b"kernel code and data, 37 bytes long!!");
        assert_ne!(upstream.len() % 8, 0);
        let before = image(&upstream).unwrap();
        assert!(!before.signed);
        let after = image(&signed(upstream.clone(), &sequence(300))).unwrap();
        assert!(after.signed);
        assert_eq!(before.digest, after.digest);
    }

    #[test]
    fn other_content_signed_the_same_way_has_another_digest() {
        let ours = image(&signed(unsigned(b"easytier-core"), &sequence(64))).unwrap();
        let other = image(&signed(unsigned(b"edpp-ctl.exe!"), &sequence(64))).unwrap();
        assert_ne!(ours.digest, other.digest);
        // A single changed byte anywhere outside the three regions counts.
        let mut changed = unsigned(b"easytier-core");
        changed[0x150] ^= 1;
        assert_ne!(image(&changed).unwrap().digest, ours.digest);
    }

    #[test]
    fn padding_hidden_in_the_signature_block_is_refused() {
        let upstream = unsigned(b"kernel");
        // Extra bytes inside the WIN_CERTIFICATE after the PKCS#7 blob.
        let mut blob = sequence(64);
        blob.extend_from_slice(b"payload hidden in the unhashed signature padding");
        let error = image(&signed(upstream.clone(), &blob)).unwrap_err();
        assert!(matches!(error, PeError::Signature(_)), "{error}");

        // Data appended after the table, with the directory entry covering it.
        let mut appended = signed(upstream.clone(), &sequence(64));
        appended.extend_from_slice(&[0xcc; 16]);
        let size = (appended.len()
            - u32::from_le_bytes(appended[CERT_ENTRY..CERT_ENTRY + 4].try_into().unwrap()) as usize)
            as u32;
        appended[CERT_ENTRY + 4..CERT_ENTRY + 8].copy_from_slice(&size.to_le_bytes());
        assert!(matches!(image(&appended), Err(PeError::Signature(_))));

        // Data appended after the table that the entry does not cover.
        let mut trailing = signed(upstream.clone(), &sequence(64));
        trailing.extend_from_slice(&[0; 8]);
        assert!(matches!(image(&trailing), Err(PeError::Signature(_))));

        // Non-zero alignment bytes.
        let mut dirty = signed(upstream, &sequence(61));
        *dirty.last_mut().unwrap() = 1;
        assert!(matches!(image(&dirty), Err(PeError::Signature(_))));
    }

    #[test]
    fn a_second_certificate_or_another_type_is_refused() {
        let upstream = unsigned(b"kernel");
        let mut two = signed(upstream.clone(), &sequence(64));
        let offset =
            u32::from_le_bytes(two[CERT_ENTRY..CERT_ENTRY + 4].try_into().unwrap()) as usize;
        let first = two[offset..].to_vec();
        two.extend_from_slice(&first);
        let size = (two.len() - offset) as u32;
        two[CERT_ENTRY + 4..CERT_ENTRY + 8].copy_from_slice(&size.to_le_bytes());
        assert!(matches!(image(&two), Err(PeError::Signature(_))));

        let mut x509 = signed(upstream, &sequence(64));
        let offset =
            u32::from_le_bytes(x509[CERT_ENTRY..CERT_ENTRY + 4].try_into().unwrap()) as usize;
        x509[offset + 6] = 1;
        assert!(matches!(image(&x509), Err(PeError::Signature(_))));
    }

    #[test]
    fn a_table_inside_the_image_or_misaligned_is_refused() {
        let mut inside = unsigned(&[0u8; 64]);
        inside[CERT_ENTRY..CERT_ENTRY + 4].copy_from_slice(&0x200u32.to_le_bytes());
        inside[CERT_ENTRY + 4..CERT_ENTRY + 8].copy_from_slice(&64u32.to_le_bytes());
        assert!(matches!(image(&inside), Err(PeError::Signature(_))));

        let mut misaligned = signed(unsigned(b"kernel"), &sequence(64));
        let offset = u32::from_le_bytes(misaligned[CERT_ENTRY..CERT_ENTRY + 4].try_into().unwrap());
        misaligned.insert(offset as usize, 0);
        misaligned[CERT_ENTRY..CERT_ENTRY + 4].copy_from_slice(&(offset + 1).to_le_bytes());
        assert!(matches!(image(&misaligned), Err(PeError::Signature(_))));
    }

    #[test]
    fn non_pe_files_are_refused() {
        assert!(matches!(image(b"#!/bin/sh\n"), Err(PeError::Format(_))));
        let mut no_pe = unsigned(b"x");
        no_pe[0x80] = b'X';
        assert!(matches!(image(&no_pe), Err(PeError::Format(_))));
    }
}
