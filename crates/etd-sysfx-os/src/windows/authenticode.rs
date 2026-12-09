//! The signature half of a `check_sign` kernel file (topic#159, doc#82):
//! WinVerifyTrust verifies the Authenticode signature (the PKCS#7 signature,
//! the file's digest against the signed one, the timestamp), then the signer
//! is checked against the pin compiled into the host. The caller compares
//! the returned signed digest with its own pin of the upstream content.
//!
//! The trust anchor is the pinned issuing CA, not the machine's root store:
//! Windows fetches most roots on demand, and an offline PC must not reject
//! our own kernel. A chain that ends untrusted or partial is accepted only
//! when every other check passed and its issuing CA's public key is the
//! pinned one. Revocation is not checked online (the content is pinned, and
//! the kernel is often what brings the network up).
//!
//! The chain is judged at the timestamp's time, by [`judge`] itself: a
//! certificate that has expired since is accepted when the timestamp lies
//! inside its validity, even when an offline PC cannot anchor the
//! timestamp authority and Windows falls back to the current time. The
//! timestamp authority is neither pinned nor anchored, so the time is not
//! authenticated: expiry is simply not a reason to refuse, and neither
//! expiry nor revocation is enforced. Safety comes from the content pin;
//! the signer pin is the second line.

use crate::OsError;
use ::windows::{
    Win32::{
        Foundation::{
            CERT_E_CHAINING, CERT_E_EXPIRED, CERT_E_UNTRUSTEDROOT, FILETIME, HANDLE, HWND,
        },
        Security::{
            Cryptography::{
                CERT_CHAIN_CONTEXT, CERT_CONTEXT, CERT_TRUST_IS_NOT_TIME_VALID,
                CERT_TRUST_IS_OFFLINE_REVOCATION, CERT_TRUST_IS_PARTIAL_CHAIN,
                CERT_TRUST_IS_UNTRUSTED_ROOT, CERT_TRUST_REVOCATION_STATUS_UNKNOWN,
                CRYPT_ENCODE_OBJECT_FLAGS, CryptEncodeObjectEx, PKCS_7_ASN_ENCODING,
                X509_ASN_ENCODING, X509_PUBLIC_KEY_INFO,
            },
            WinTrust::{
                CRYPT_PROVIDER_DATA, CRYPT_PROVIDER_SGNR, TRUSTERROR_STEP_FINAL_POLICYPROV,
                WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
                WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE,
                WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
                WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
                WTHelperProvDataFromStateData, WinVerifyTrust,
            },
        },
        Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW},
    },
    core::{GUID, PCWSTR},
};
use sha2::{Digest, Sha256};
use std::{fs::File, os::windows::io::AsRawHandle};

/// The signer a `check_sign` file must carry, from the build-time table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerPin {
    /// SHA-256 of the signing certificate's DER-encoded subject name.
    pub subject_sha256: [u8; 32],
    /// SHA-256 of the issuing CA's DER-encoded SubjectPublicKeyInfo.
    pub ca_spki_sha256: [u8; 32],
}

/// The only digest algorithm a check_sign signature may use (SHA-256).
const SHA256_OID: &[u8] = b"2.16.840.1.101.3.4.2.1";

/// Chain errors the pinned issuing CA stands in for: the root is unknown
/// here, or no root was found, or revocation could not be looked up.
const ANCHOR_ERRORS: u32 = CERT_TRUST_IS_UNTRUSTED_ROOT
    | CERT_TRUST_IS_PARTIAL_CHAIN
    | CERT_TRUST_REVOCATION_STATUS_UNKNOWN
    | CERT_TRUST_IS_OFFLINE_REVOCATION;

fn rejected(why: impl Into<String>) -> OsError {
    OsError::PermissionDenied(format!("kernel signature not trusted: {}", why.into()))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Close the WinVerifyTrust state however `verify` ends.
struct State<'a> {
    action: GUID,
    data: &'a mut WINTRUST_DATA,
}
impl Drop for State<'_> {
    fn drop(&mut self) {
        self.data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: `data` is the WINTRUST_DATA a WTD_STATEACTION_VERIFY call
        // used; closing releases the state it holds. Its file info pointer
        // still points at `verify`'s live locals.
        unsafe {
            WinVerifyTrust(
                HWND(-1isize as _),
                &mut self.action,
                std::ptr::from_mut(self.data).cast(),
            );
        }
    }
}

fn final_path(file: &File) -> Result<Vec<u16>, OsError> {
    let handle = HANDLE(file.as_raw_handle());
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: `handle` is the open file; the buffer is writable for its length.
        let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED) }
            as usize;
        if len == 0 {
            return Err(rejected("cannot name the open file"));
        }
        if len < buffer.len() {
            buffer.truncate(len);
            buffer.push(0);
            return Ok(buffer);
        }
        buffer.resize(len + 1, 0);
    }
}

/// SHA-256 of a certificate's DER-encoded SubjectPublicKeyInfo.
///
/// SAFETY: `cert` must point to a valid CERT_CONTEXT.
unsafe fn spki_sha256(cert: *const CERT_CONTEXT) -> Result<[u8; 32], OsError> {
    // SAFETY: the caller passes a valid context; its info lives as long.
    let info = unsafe { &(*(*cert).pCertInfo).SubjectPublicKeyInfo };
    let mut len = 0u32;
    // SAFETY: a size query: no output buffer.
    unsafe {
        CryptEncodeObjectEx(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
            std::ptr::from_ref(info).cast(),
            CRYPT_ENCODE_OBJECT_FLAGS(0),
            None,
            None,
            &mut len,
        )
    }
    .map_err(|e| rejected(format!("cannot encode the CA key: {e}")))?;
    let mut der = vec![0u8; len as usize];
    // SAFETY: `der` is writable for `len` bytes.
    unsafe {
        CryptEncodeObjectEx(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
            std::ptr::from_ref(info).cast(),
            CRYPT_ENCODE_OBJECT_FLAGS(0),
            None,
            Some(der.as_mut_ptr().cast()),
            &mut len,
        )
    }
    .map_err(|e| rejected(format!("cannot encode the CA key: {e}")))?;
    der.truncate(len as usize);
    Ok(sha256(&der))
}

/// One certificate of a chain, as the decision needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Element {
    /// CERT_TRUST_STATUS error bits of this element.
    errors: u32,
    /// Validity window, FILETIME ticks.
    not_before: u64,
    not_after: u64,
}

/// A chain as WinTrust built it: chain-wide errors and its elements, leaf
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Chain {
    errors: u32,
    elements: Vec<Element>,
}

/// The timestamp countersignature.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Timestamp {
    /// The countersigner's WinTrust error.
    error: u32,
    /// The time it vouches for (its `sftVerifyAsOf`), FILETIME ticks.
    at: u64,
    chain: Chain,
}

/// What WinVerifyTrust reported about one file, gathered before any
/// decision so that the decision is a plain function.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Facts {
    /// WinVerifyTrust's result.
    status: i32,
    /// A trust step other than the final policy failed.
    other_step_failed: bool,
    /// The primary signer's WinTrust error.
    signer_error: u32,
    chain: Chain,
    /// SHA-256 of the leaf's DER subject and of its issuer's SPKI.
    leaf_subject: [u8; 32],
    issuer_spki: [u8; 32],
    timestamp: Option<Timestamp>,
}

/// Results that only say the chain's anchor or its time are not what
/// Windows wanted; [`judge`] decides those itself.
fn chain_status(status: i32) -> bool {
    status == CERT_E_UNTRUSTEDROOT.0 || status == CERT_E_CHAINING.0 || status == CERT_E_EXPIRED.0
}

/// A chain judged at time `at`: every error is an anchor error, or a
/// certificate's NOT_TIME_VALID while `at` lies inside its window. The leaf
/// must be valid at `at` whatever Windows reported. `with_issuer`: the
/// chain must hold the leaf's issuer too, because the issuer is what is
/// pinned (the intermediate travels in the signature). The timestamp's
/// chain has no pin and no anchor, so it need not reach its issuer.
fn chain_valid_at(chain: &Chain, at: u64, with_issuer: bool) -> Result<(), String> {
    let [leaf, ..] = chain.elements.as_slice() else {
        return Err("empty certificate chain".into());
    };
    if with_issuer && chain.elements.len() < 2 {
        return Err("the signer has no issuing CA in its chain".into());
    }
    if !(leaf.not_before..=leaf.not_after).contains(&at) {
        return Err("the timestamp is outside the signing certificate's validity".into());
    }
    let mut time_errors = 0;
    for element in &chain.elements {
        let mut allowed = ANCHOR_ERRORS;
        if (element.not_before..=element.not_after).contains(&at) {
            allowed |= CERT_TRUST_IS_NOT_TIME_VALID;
            time_errors |= element.errors & CERT_TRUST_IS_NOT_TIME_VALID;
        }
        if element.errors & !allowed != 0 {
            return Err(format!("certificate status {:#x}", element.errors));
        }
    }
    // Chain-wide bits are the elements' combined, plus chain-only ones.
    if chain.errors & !(ANCHOR_ERRORS | time_errors) != 0 {
        return Err(format!("certificate chain status {:#x}", chain.errors));
    }
    Ok(())
}

/// The decision. The anchor is the pinned issuing CA; the time the chain is
/// judged at is always the timestamp's, so a certificate that expired
/// after signing keeps working offline (the content is pinned, so this
/// only removes the expiry date as a time bomb).
fn judge(facts: &Facts, pin: &SignerPin) -> Result<(), String> {
    if facts.status != 0 && !chain_status(facts.status) {
        return Err(format!("WinVerifyTrust returned {:#x}", facts.status));
    }
    if facts.status != 0 && facts.other_step_failed {
        return Err("a signature check other than the chain failed".into());
    }
    let accepted_error = |error: u32| error == 0 || chain_status(error as i32);
    if !accepted_error(facts.signer_error) {
        return Err(format!("signer error {:#x}", facts.signer_error));
    }
    if facts.leaf_subject != pin.subject_sha256 {
        return Err("signed by another certificate subject".into());
    }
    if facts.issuer_spki != pin.ca_spki_sha256 {
        return Err("the signing certificate was issued by another CA".into());
    }
    // A timestamp keeps the signature valid after the certificate expires;
    // without one the kernel would stop starting on that day.
    let timestamp = facts
        .timestamp
        .as_ref()
        .ok_or("the signature has no timestamp")?;
    if timestamp.error != 0
        && timestamp.error as i32 != CERT_E_UNTRUSTEDROOT.0
        && timestamp.error as i32 != CERT_E_CHAINING.0
    {
        return Err(format!("timestamp error {:#x}", timestamp.error));
    }
    chain_valid_at(&timestamp.chain, timestamp.at, false)
        .map_err(|why| format!("timestamp: {why}"))?;
    chain_valid_at(&facts.chain, timestamp.at, true)
}

fn filetime(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// The first simple chain of `chain`, leaf first.
///
/// SAFETY: `chain` must be null or point to a valid CERT_CHAIN_CONTEXT that
/// outlives the returned elements' use.
unsafe fn read_chain(
    chain: *const CERT_CHAIN_CONTEXT,
) -> Result<(Chain, Vec<*const CERT_CONTEXT>), OsError> {
    // SAFETY: null or valid per the caller.
    let chain = unsafe { chain.as_ref() }.ok_or_else(|| rejected("no certificate chain"))?;
    if chain.cChain == 0 || chain.rgpChain.is_null() {
        return Err(rejected("empty certificate chain"));
    }
    // SAFETY: cChain > 0, so the first simple chain exists.
    let simple = unsafe { &**chain.rgpChain };
    let mut elements = Vec::new();
    let mut certs = Vec::new();
    for index in 0..simple.cElement as usize {
        // SAFETY: index < cElement; elements and their certificate
        // contexts are valid while the chain is.
        let (element, info) = unsafe {
            let element = &**simple.rgpElement.add(index);
            (element, &*(*element.pCertContext).pCertInfo)
        };
        elements.push(Element {
            errors: element.TrustStatus.dwErrorStatus,
            not_before: filetime(info.NotBefore),
            not_after: filetime(info.NotAfter),
        });
        certs.push(element.pCertContext);
    }
    let errors = chain.TrustStatus.dwErrorStatus;
    Ok((Chain { errors, elements }, certs))
}

/// Verify `file`'s Authenticode signature against `pin`; return the SHA-256
/// Authenticode digest the signature covers. `file` is the open handle the
/// caller hashed, so both checks read the same file.
pub fn verify(file: &File, pin: &SignerPin) -> Result<[u8; 32], OsError> {
    let path = final_path(file)?;
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and the file info it points to outlive the call and
    // the State guard that closes it.
    let status = unsafe {
        WinVerifyTrust(
            HWND(-1isize as _),
            &mut action,
            std::ptr::from_mut(&mut data).cast(),
        )
    };
    let state = State {
        action,
        data: &mut data,
    };
    if status != 0 && !chain_status(status) {
        return Err(rejected(format!("WinVerifyTrust returned {status:#x}")));
    }
    // SAFETY: a verify call with WTD_STATEACTION_VERIFY leaves provider data
    // in hWVTStateData until the State guard closes it.
    let provider: &CRYPT_PROVIDER_DATA = unsafe {
        WTHelperProvDataFromStateData(state.data.hWVTStateData)
            .as_ref()
            .ok_or_else(|| rejected("no provider data"))?
    };
    // SAFETY: the provider owns cdwTrustStepErrors entries.
    let steps = unsafe {
        std::slice::from_raw_parts(
            provider.padwTrustStepErrors,
            provider.cdwTrustStepErrors as usize,
        )
    };
    let other_step_failed = steps
        .iter()
        .enumerate()
        .any(|(step, &error)| error != 0 && step as u32 != TRUSTERROR_STEP_FINAL_POLICYPROV);
    // SAFETY: the provider data is valid; signer 0 is the primary signer.
    let signer: &CRYPT_PROVIDER_SGNR = unsafe {
        WTHelperGetProvSignerFromChain(std::ptr::from_ref(provider).cast_mut(), 0, false, 0)
            .as_ref()
            .ok_or_else(|| rejected("no signer"))?
    };
    // SAFETY: the chain belongs to the provider state.
    let (chain, certs) = unsafe { read_chain(signer.pChainContext) }?;
    let (leaf_subject, issuer_spki) = match certs.as_slice() {
        [leaf, issuer, ..] => {
            // SAFETY: element contexts are valid while the state is open.
            let subject = unsafe {
                let blob = &(*(**leaf).pCertInfo).Subject;
                std::slice::from_raw_parts(blob.pbData, blob.cbData as usize)
            };
            // SAFETY: as above.
            (sha256(subject), unsafe { spki_sha256(*issuer) }?)
        }
        _ => return Err(rejected("the signer has no issuing CA in its chain")),
    };
    let timestamp = if signer.csCounterSigners == 0 || signer.pasCounterSigners.is_null() {
        None
    } else {
        // SAFETY: csCounterSigners > 0 entries; the first is the timestamp.
        let counter = unsafe { &*signer.pasCounterSigners };
        Some(Timestamp {
            error: counter.dwError,
            at: filetime(counter.sftVerifyAsOf),
            // SAFETY: the countersigner's chain belongs to the provider state.
            chain: unsafe { read_chain(counter.pChainContext) }?.0,
        })
    };
    let facts = Facts {
        status,
        other_step_failed,
        signer_error: signer.dwError,
        chain,
        leaf_subject,
        issuer_spki,
        timestamp,
    };
    judge(&facts, pin).map_err(rejected)?;

    // SAFETY: a PE file's provider data carries its SIP data and the
    // SpcIndirectDataContent the signature covers.
    let digest = unsafe {
        let sip = provider
            .Anonymous
            .pPDSip
            .as_ref()
            .ok_or_else(|| rejected("no SIP data"))?;
        let indirect = sip
            .psIndirectData
            .as_ref()
            .ok_or_else(|| rejected("no signed digest"))?;
        let oid = indirect.DigestAlgorithm.pszObjId.as_bytes();
        if oid != SHA256_OID {
            return Err(rejected("the signature's digest is not SHA-256"));
        }
        std::slice::from_raw_parts(indirect.Digest.pbData, indirect.Digest.cbData as usize)
    };
    let digest: [u8; 32] = digest
        .try_into()
        .map_err(|_| rejected("the signed digest is not 32 bytes"))?;
    drop(state);
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn any_pin() -> SignerPin {
        SignerPin {
            subject_sha256: [0; 32],
            ca_spki_sha256: [0; 32],
        }
    }

    #[test]
    fn an_unsigned_file_is_rejected() {
        // This test binary itself: built locally, never signed.
        let exe = std::env::current_exe().unwrap();
        let error = verify(&File::open(exe).unwrap(), &any_pin()).unwrap_err();
        assert!(error.to_string().contains("not trusted"), "{error}");
    }

    #[test]
    fn a_file_signed_by_someone_else_is_rejected() {
        // Shipped with Windows, signed by Microsoft (catalog or embedded).
        let system = std::env::var_os("SystemRoot").unwrap();
        let dll = std::path::Path::new(&system)
            .join("System32")
            .join("ntdll.dll");
        let error = verify(&File::open(dll).unwrap(), &any_pin()).unwrap_err();
        assert!(error.to_string().contains("not trusted"), "{error}");
    }

    const DAY: u64 = 864_000_000_000;
    const PIN: SignerPin = SignerPin {
        subject_sha256: [1; 32],
        ca_spki_sha256: [2; 32],
    };

    fn valid(from: u64, to: u64) -> Element {
        Element {
            errors: 0,
            not_before: from * DAY,
            not_after: to * DAY,
        }
    }

    /// Leaf valid days 100..465, intermediate 0..3650, a timestamp on day
    /// 200 from a TSA whose root this PC does not know: what an offline PC
    /// sees for our signed kernel before the leaf expires.
    fn facts() -> Facts {
        let untrusted_root = Element {
            errors: CERT_TRUST_IS_UNTRUSTED_ROOT,
            ..valid(0, 9000)
        };
        Facts {
            status: CERT_E_UNTRUSTEDROOT.0,
            other_step_failed: false,
            signer_error: 0,
            chain: Chain {
                errors: CERT_TRUST_IS_PARTIAL_CHAIN,
                elements: vec![valid(100, 465), valid(0, 3650)],
            },
            leaf_subject: PIN.subject_sha256,
            issuer_spki: PIN.ca_spki_sha256,
            timestamp: Some(Timestamp {
                error: CERT_E_UNTRUSTEDROOT.0 as u32,
                at: 200 * DAY,
                chain: Chain {
                    errors: CERT_TRUST_IS_UNTRUSTED_ROOT,
                    elements: vec![valid(0, 4000), untrusted_root],
                },
            }),
        }
    }

    /// The same file after the leaf expired: Windows could not anchor the
    /// timestamp, judged the chain now and found the leaf out of time.
    fn expired() -> Facts {
        let mut facts = facts();
        facts.status = CERT_E_EXPIRED.0;
        facts.signer_error = CERT_E_EXPIRED.0 as u32;
        facts.chain.errors |= CERT_TRUST_IS_NOT_TIME_VALID;
        facts.chain.elements[0].errors = CERT_TRUST_IS_NOT_TIME_VALID;
        facts
    }

    #[test]
    fn a_pinned_signature_with_an_unanchored_root_passes() {
        judge(&facts(), &PIN).unwrap();
        let mut clean = facts();
        clean.status = 0;
        clean.chain.errors = 0;
        judge(&clean, &PIN).unwrap();
    }

    #[test]
    fn an_expired_leaf_passes_when_the_timestamp_is_inside_its_validity() {
        judge(&expired(), &PIN).unwrap();
    }

    #[test]
    fn a_timestamp_without_its_issuing_ca_passes() {
        // The TSA did not embed its CA and this PC has none cached.
        let mut facts = expired();
        let timestamp = facts.timestamp.as_mut().unwrap();
        timestamp.chain.elements.truncate(1);
        timestamp.chain.errors = CERT_TRUST_IS_PARTIAL_CHAIN;
        judge(&facts, &PIN).unwrap();
    }

    #[test]
    fn a_timestamp_outside_the_leaf_validity_fails() {
        for day in [466, 99] {
            let mut facts = expired();
            facts.timestamp.as_mut().unwrap().at = day * DAY;
            let error = judge(&facts, &PIN).unwrap_err();
            assert!(error.contains("outside"), "{error}");
        }
        // Also when Windows itself saw no time error.
        let mut facts = facts();
        facts.timestamp.as_mut().unwrap().at = 500 * DAY;
        assert!(judge(&facts, &PIN).is_err());
    }

    #[test]
    fn a_signature_without_a_timestamp_fails() {
        let mut facts = expired();
        facts.timestamp = None;
        assert!(judge(&facts, &PIN).unwrap_err().contains("no timestamp"));
        let mut facts = self::facts();
        facts.timestamp = None;
        assert!(judge(&facts, &PIN).is_err());
    }

    #[test]
    fn a_failed_timestamp_or_an_expired_intermediate_fails() {
        let mut bad = expired();
        bad.timestamp.as_mut().unwrap().error = 0x8009_6005; // TRUST_E_TIME_STAMP
        assert!(judge(&bad, &PIN).unwrap_err().contains("timestamp error"));
        let mut bad = expired();
        bad.timestamp.as_mut().unwrap().chain.errors |= CERT_TRUST_IS_NOT_TIME_VALID;
        bad.timestamp.as_mut().unwrap().chain.elements[0] = Element {
            errors: CERT_TRUST_IS_NOT_TIME_VALID,
            ..valid(0, 150)
        };
        assert!(judge(&bad, &PIN).unwrap_err().starts_with("timestamp"));
        // The intermediate was already expired when the timestamp was made.
        let mut bad = expired();
        bad.chain.elements[1] = Element {
            errors: CERT_TRUST_IS_NOT_TIME_VALID,
            ..valid(0, 150)
        };
        assert!(judge(&bad, &PIN).is_err());
    }

    #[test]
    fn other_errors_signers_and_missing_intermediates_fail() {
        type Change = fn(&mut Facts);
        let cases: [(&str, Change); 7] = [
            ("bad digest", |f| f.status = 0x8009_6010_u32 as i32),
            ("other step", |f| f.other_step_failed = true),
            ("signer error", |f| f.signer_error = 0x8009_6010),
            ("subject", |f| f.leaf_subject = [9; 32]),
            ("issuer", |f| f.issuer_spki = [9; 32]),
            ("no intermediate", |f| {
                f.chain.elements.truncate(1);
            }),
            ("distrusted", |f| {
                f.chain.elements[1].errors = 0x0000_0800; // EXPLICIT_DISTRUST
                f.chain.errors |= 0x0000_0800;
            }),
        ];
        for (name, change) in cases {
            for mut facts in [facts(), expired()] {
                change(&mut facts);
                assert!(judge(&facts, &PIN).is_err(), "{name}");
            }
        }
    }
}
