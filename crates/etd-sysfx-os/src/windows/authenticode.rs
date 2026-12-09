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

use crate::OsError;
use ::windows::{
    Win32::{
        Foundation::{CERT_E_CHAINING, CERT_E_UNTRUSTEDROOT, HANDLE, HWND},
        Security::{
            Cryptography::{
                CERT_CHAIN_CONTEXT, CERT_CONTEXT, CERT_TRUST_IS_OFFLINE_REVOCATION,
                CERT_TRUST_IS_PARTIAL_CHAIN, CERT_TRUST_IS_UNTRUSTED_ROOT,
                CERT_TRUST_REVOCATION_STATUS_UNKNOWN, CRYPT_ENCODE_OBJECT_FLAGS,
                CryptEncodeObjectEx, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING, X509_PUBLIC_KEY_INFO,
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

/// The signer's chain: leaf first. Chain errors outside [`ANCHOR_ERRORS`]
/// fail; anchor errors are allowed only when `pin_ca` matches the issuer.
///
/// SAFETY: `chain` must be null or point to a valid CERT_CHAIN_CONTEXT.
unsafe fn check_chain(
    chain: *const CERT_CHAIN_CONTEXT,
    pin: &SignerPin,
    root_untrusted: bool,
) -> Result<(), OsError> {
    if chain.is_null() {
        return Err(rejected("no certificate chain"));
    }
    // SAFETY: checked non-null; WinVerifyTrust's state owns the chain.
    let chain = unsafe { &*chain };
    if chain.cChain == 0 || chain.rgpChain.is_null() {
        return Err(rejected("empty certificate chain"));
    }
    // SAFETY: cChain > 0, so the first simple chain exists.
    let simple = unsafe { &**chain.rgpChain };
    if simple.cElement < 2 || simple.rgpElement.is_null() {
        return Err(rejected("the signer has no issuing CA in its chain"));
    }
    // SAFETY: cElement >= 2: the leaf and its issuer.
    let (leaf, issuer) = unsafe { (&**simple.rgpElement, &**simple.rgpElement.add(1)) };
    // SAFETY: element certificate contexts are valid while the chain is.
    let subject = unsafe {
        let blob = &(*(*leaf.pCertContext).pCertInfo).Subject;
        std::slice::from_raw_parts(blob.pbData, blob.cbData as usize)
    };
    if sha256(subject) != pin.subject_sha256 {
        return Err(rejected("signed by another certificate subject"));
    }
    // SAFETY: as above.
    if unsafe { spki_sha256(issuer.pCertContext) }? != pin.ca_spki_sha256 {
        return Err(rejected("the signing certificate was issued by another CA"));
    }
    let errors = chain.TrustStatus.dwErrorStatus;
    if errors & !ANCHOR_ERRORS != 0 || (errors != 0 && !root_untrusted) {
        return Err(rejected(format!("certificate chain status {errors:#x}")));
    }
    Ok(())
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
    let root_untrusted = status == CERT_E_UNTRUSTEDROOT.0 || status == CERT_E_CHAINING.0;
    if status != 0 && !root_untrusted {
        return Err(rejected(format!("WinVerifyTrust returned {status:#x}")));
    }
    // SAFETY: a verify call with WTD_STATEACTION_VERIFY leaves provider data
    // in hWVTStateData until the State guard closes it.
    let provider: &CRYPT_PROVIDER_DATA = unsafe {
        WTHelperProvDataFromStateData(state.data.hWVTStateData)
            .as_ref()
            .ok_or_else(|| rejected("no provider data"))?
    };
    if root_untrusted {
        // Only the final policy step may have failed, and only on the chain.
        // SAFETY: the provider owns cdwTrustStepErrors entries.
        let steps = unsafe {
            std::slice::from_raw_parts(
                provider.padwTrustStepErrors,
                provider.cdwTrustStepErrors as usize,
            )
        };
        let other = steps
            .iter()
            .enumerate()
            .any(|(step, &error)| error != 0 && step as u32 != TRUSTERROR_STEP_FINAL_POLICYPROV);
        if other {
            return Err(rejected("a signature check other than the chain failed"));
        }
    }
    // SAFETY: the provider data is valid; signer 0 is the primary signer.
    let signer: &CRYPT_PROVIDER_SGNR = unsafe {
        WTHelperGetProvSignerFromChain(std::ptr::from_ref(provider).cast_mut(), 0, false, 0)
            .as_ref()
            .ok_or_else(|| rejected("no signer"))?
    };
    if signer.dwError != 0 {
        return Err(rejected(format!("signer error {:#x}", signer.dwError)));
    }
    // A timestamp keeps the signature valid after the certificate expires;
    // without one the kernel would stop starting on that day.
    if signer.csCounterSigners == 0 {
        return Err(rejected("the signature has no timestamp"));
    }
    // SAFETY: the chain belongs to the provider state.
    unsafe { check_chain(signer.pChainContext, pin, root_untrusted) }?;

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
}
