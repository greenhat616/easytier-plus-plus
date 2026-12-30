use super::*;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, HLOCAL, LocalFree},
        Security::{Authorization::ConvertSidToStringSidW, *},
        System::{
            Pipes::ImpersonateNamedPipeClient,
            SystemServices::{SE_GROUP_ENABLED, SE_GROUP_USE_FOR_DENY_ONLY},
            Threading::*,
        },
    },
    core::PWSTR,
};

pub(in crate::platform) struct Allocation(pub HLOCAL);
impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe {
            LocalFree(Some(self.0));
        }
    }
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut ptr = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut ptr).map_err(win_error)? };
    let _owner = Allocation(HLOCAL(ptr.0.cast()));
    unsafe { ptr.to_string() }.map_err(io::Error::other)
}

fn process_token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)
            .map_err(|e| io::Error::other(format!("OpenProcessToken: {e}")))?;
        Ok(OwnedHandle::from_raw_handle(token.0))
    }
}

fn info(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    let mut len = 0;
    let handle = HANDLE(token.as_raw_handle());
    let err = unsafe { GetTokenInformation(handle, class, None, 0, &mut len) }.unwrap_err();
    if err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() || len == 0 {
        return Err(io::Error::other(format!("token info {class:?}: {err}")));
    }
    // Token structures contain pointers. Allocate pointer-aligned storage and
    // retain it while dereferencing any SID returned inside the buffer.
    let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    unsafe {
        GetTokenInformation(handle, class, Some(data.as_mut_ptr().cast()), len, &mut len)
            .map_err(|e| io::Error::other(format!("GetTokenInformation: {e}")))?;
    }
    Ok(data)
}

fn token_user(token: &OwnedHandle) -> io::Result<OsUserId> {
    let data = info(token, TokenUser)?;
    let user = unsafe { &*data.as_ptr().cast::<TOKEN_USER>() };
    Ok(OsUserId::WindowsSid(sid_string(user.User.Sid)?))
}

pub(super) fn current_user() -> io::Result<OsUserId> {
    token_user(&process_token(unsafe { GetCurrentProcess() })?)
}

fn token_peer(token: &OwnedHandle, pid: u32) -> io::Result<PeerIdentity> {
    let user = token_user(token)?;
    let data = info(token, TokenGroups)?;
    // TOKEN_GROUPS has a variable-length trailing array, possibly empty.
    // Address it through raw pointers without borrowing a fictitious first entry.
    let ptr = data.as_ptr().cast::<TOKEN_GROUPS>();
    let entries = unsafe {
        let count = (*ptr).GroupCount as usize;
        std::slice::from_raw_parts(
            (&raw const (*ptr).Groups).cast::<SID_AND_ATTRIBUTES>(),
            count,
        )
    };
    let mut groups = Vec::new();
    let mut deny_only_administrators = false;
    for group in entries {
        let enabled = group.Attributes & SE_GROUP_ENABLED as u32 != 0;
        let deny_only = group.Attributes & SE_GROUP_USE_FOR_DENY_ONLY as u32 != 0;
        if enabled && !deny_only {
            groups.push(OsGroupId::WindowsSid(sid_string(group.Sid)?));
        } else if deny_only && sid_string(group.Sid)? == ADMINISTRATORS {
            deny_only_administrators = true;
        }
    }
    if deny_only_administrators && filtered_administrator(&token_facts(token)?) {
        groups.push(OsGroupId::WindowsSid(ADMINISTRATORS.into()));
    }
    let mut session = 0u32;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut len = 0;
    unsafe {
        let h = HANDLE(token.as_raw_handle());
        GetTokenInformation(
            h,
            TokenSessionId,
            Some((&raw mut session).cast()),
            size_of_val(&session) as u32,
            &mut len,
        )
        .map_err(win_error)?;
        GetTokenInformation(
            h,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of_val(&elevation) as u32,
            &mut len,
        )
        .map_err(win_error)?;
    }
    let elevated = elevation.TokenIsElevated != 0;
    Ok(PeerIdentity {
        user,
        groups,
        pid,
        session: Some(session),
        elevated,
    })
}

fn token_dword(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
    let mut value = 0u32;
    let mut len = 0;
    // SAFETY: the buffer is a live, writable u32 of the stated size, and the
    // handle is an open token with TOKEN_QUERY.
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            class,
            Some((&raw mut value).cast()),
            size_of_val(&value) as u32,
            &mut len,
        )
        .map_err(|e| io::Error::other(format!("token info {class:?}: {e}")))?;
    }
    Ok(value)
}

/// The last subauthority of the token's mandatory label, e.g. 0x2000 for
/// Medium.
fn token_integrity(token: &OwnedHandle) -> io::Result<u32> {
    let data = info(token, TokenIntegrityLevel)?;
    // SAFETY: `data` holds a TOKEN_MANDATORY_LABEL written by the kernel,
    // pointer-aligned, whose SID points into `data`, which outlives every
    // use here. The kernel only returns valid SIDs, so the subauthority
    // index below is in bounds.
    unsafe {
        let label = &*data.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        if count == 0 {
            return Err(io::Error::other("integrity label without a level"));
        }
        Ok(*GetSidSubAuthority(label.Label.Sid, u32::from(count) - 1))
    }
}

/// BUILTIN\Administrators.
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// TokenElevationTypeLimited: the filtered half of a UAC split token.
const ELEVATION_TYPE_LIMITED: u32 = 3;

/// What decides whether a token's deny-only Administrators counts.
struct TokenFacts {
    elevation_type: u32,
    integrity: u32,
    app_container: bool,
    restricted: bool,
}

fn token_facts(token: &OwnedHandle) -> io::Result<TokenFacts> {
    // What IsTokenRestricted checks, read so that a failure is an error
    // rather than "not restricted".
    let data = info(token, TokenRestrictedSids)?;
    // SAFETY: `data` holds a TOKEN_GROUPS written by the kernel, pointer
    // aligned; only its fixed count field is read.
    let restricted = unsafe { (*data.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount } != 0;
    Ok(TokenFacts {
        elevation_type: token_dword(token, TokenElevationType)?,
        integrity: token_integrity(token)?,
        app_container: token_dword(token, TokenIsAppContainer)? != 0,
        restricted,
    })
}

/// An administrator's non-elevated token under UAC: Windows holds
/// Administrators deny-only in the filtered half of the split token. The
/// account is still a member, so peer identity reports the group (topic#131:
/// whoever can install the service may use it). Whether the peer may act as
/// an administrator is `elevated`, never this group. A sandboxed copy (Low,
/// AppContainer, restricting SIDs) or a deny-only group from any other
/// source (SAFER, CreateRestrictedToken) does not count.
fn filtered_administrator(facts: &TokenFacts) -> bool {
    facts.elevation_type == ELEVATION_TYPE_LIMITED
        && facts.integrity >= MEDIUM_INTEGRITY
        && !facts.app_container
        && !facts.restricted
}

/// SECURITY_MANDATORY_MEDIUM_RID.
const MEDIUM_INTEGRITY: u32 = 0x2000;
/// SECURITY_MANDATORY_HIGH_RID.
const HIGH_INTEGRITY: u32 = 0x3000;

/// Whether a token can act with its elevation. `TokenElevation` alone is not
/// enough: a restricted or lowered copy of an elevated token (Administrators
/// deny-only, integrity Medium) still reports elevated, but cannot write
/// to anything labelled High. The elevated session counts such a token as
/// not elevated.
fn effectively_elevated(token_elevated: bool, integrity: u32) -> bool {
    token_elevated && integrity >= HIGH_INTEGRITY
}

/// The account and Windows session of this process: the elevated session
/// host's, read once when the listener binds, or the connecting client's.
#[derive(Debug, Clone)]
pub(in crate::platform) struct SessionOwner {
    pub(super) user: OsUserId,
    session: u32,
}

impl SessionOwner {
    pub(in crate::platform) fn user(&self) -> &OsUserId {
        &self.user
    }
    pub(in crate::platform) fn session(&self) -> u32 {
        self.session
    }
}

pub(in crate::platform) fn session_owner() -> io::Result<SessionOwner> {
    // SAFETY: the pseudo handle of the current process needs no closing.
    let token = process_token(unsafe { GetCurrentProcess() })?;
    Ok(SessionOwner {
        user: token_user(&token)?,
        session: token_dword(&token, TokenSessionId)?,
    })
}

/// The interactive account can differ from the over-the-shoulder UAC
/// administrator. Session zero and headless runners have no desktop user.
pub(in crate::platform) fn desktop_owner() -> io::Result<SessionOwner> {
    use windows::Win32::System::RemoteDesktop::{
        WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
    };
    let mut owner = session_owner()?;
    if owner.session == 0 {
        return Ok(owner);
    }
    let read = |class| -> io::Result<String> {
        let mut value = PWSTR::null();
        let mut bytes = 0;
        // SAFETY: WTS provides a UTF-16 buffer and its length in bytes.
        unsafe { WTSQuerySessionInformationW(None, owner.session, class, &mut value, &mut bytes) }
            .map_err(win_error)?;
        if value.is_null() {
            return Ok(String::new());
        }
        // SAFETY: copy within the reported length and free the WTS allocation once.
        unsafe {
            let text = String::from_utf16(std::slice::from_raw_parts(value.0, bytes as usize / 2));
            WTSFreeMemory(value.0.cast());
            text.map(|v| v.trim_end_matches('\0').to_owned())
                .map_err(denied)
        }
    };
    let user = read(WTSUserName)?;
    if user.is_empty() {
        return Ok(owner);
    }
    let domain = read(WTSDomainName)?;
    if domain.is_empty() {
        return Err(denied("desktop account domain unavailable"));
    }
    let account = HSTRING::from(format!(r"{domain}\{user}"));
    let mut sid = [0u64; 16];
    let mut bytes = std::mem::size_of_val(&sid) as u32;
    let mut domain = [0u16; 256];
    let mut len = domain.len() as u32;
    let mut kind = SID_NAME_USE::default();
    let ptr = PSID(sid.as_mut_ptr().cast());
    // SAFETY: aligned SID storage, domain buffer and both capacities remain live.
    unsafe {
        LookupAccountNameW(
            None,
            &account,
            Some(ptr),
            &mut bytes,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut len,
            &mut kind,
        )
    }
    .map_err(win_error)?;
    if kind != SidTypeUser {
        return Err(denied("expected a desktop user"));
    }
    owner.user = OsUserId::WindowsSid(sid_string(ptr)?);
    Ok(owner)
}

/// Grant only the two query rights used by server_identity. Do this before
/// publishing a cross-account pipe. Existing deny ACEs remain in force.
pub(super) fn allow_desktop_queries(owner: &SessionOwner) -> io::Result<()> {
    use windows::Win32::Security::Authorization::*;
    let OsUserId::WindowsSid(desktop) = owner.user() else {
        return Err(denied("missing desktop SID"));
    };
    if current_user()? == owner.user {
        return Ok(());
    }
    let mut sid = PSID::default();
    // SAFETY: SID is allocated by Windows and stays live across both ACL merges.
    unsafe { ConvertStringSidToSidW(&windows::core::HSTRING::from(desktop), &mut sid) }
        .map_err(win_error)?;
    let _sid = Allocation(HLOCAL(sid.0));
    let grant = |object: HANDLE, rights: u32| -> io::Result<()> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut acl = std::ptr::null_mut();
        let mut updated = std::ptr::null_mut();
        // SAFETY: object is a live kernel handle. The old ACL belongs to sd,
        // the new ACL has its own LocalFree allocation. SetSecurityInfo copies it.
        unsafe {
            GetSecurityInfo(
                object,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut acl),
                None,
                Some(&mut sd),
            )
            .ok()
            .map_err(win_error)?;
            let _sd = Allocation(HLOCAL(sd.0));
            if acl.is_null() {
                return Err(denied("missing object DACL"));
            }
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: rights,
                grfAccessMode: GRANT_ACCESS,
                Trustee: TRUSTEE_W {
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: PWSTR(sid.0.cast()),
                    ..Default::default()
                },
                ..Default::default()
            };
            SetEntriesInAclW(Some(&[entry]), Some(acl), &mut updated)
                .ok()
                .map_err(win_error)?;
            let _acl = Allocation(HLOCAL(updated.cast()));
            SetSecurityInfo(
                object,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(updated),
                None,
            )
            .ok()
            .map_err(win_error)
        }
    };
    // SAFETY: current process pseudo handle stays valid and the token handle
    // is owned only after a successful open. READ_CONTROL | WRITE_DAC.
    let process = unsafe { GetCurrentProcess() };
    let mut token = HANDLE::default();
    // SAFETY: process is live and token is a writable out parameter.
    let token = unsafe {
        OpenProcessToken(process, TOKEN_ACCESS_MASK(0x0006_0000), &mut token).map_err(win_error)?;
        OwnedHandle::from_raw_handle(token.0)
    };
    grant(HANDLE(token.as_raw_handle()), TOKEN_QUERY.0)?;
    grant(process, PROCESS_QUERY_LIMITED_INFORMATION.0)
}

/// Admission to the elevated session pipe: the desktop or elevated host account in the
/// host's Windows session, at least Medium integrity, not an AppContainer.
/// The returned identity reports `elevated` only for an elevated token at
/// High integrity or above ([`effectively_elevated`]). Which role the client
/// then gets is the host's decision.
fn admit_session_client(
    mut peer: PeerIdentity,
    integrity: u32,
    app_container: bool,
    owner: &SessionOwner,
    host: &OsUserId,
) -> io::Result<PeerIdentity> {
    if app_container {
        return Err(denied("AppContainer client refused"));
    }
    if integrity < MEDIUM_INTEGRITY {
        return Err(denied("client integrity below Medium refused"));
    }
    if peer.user != owner.user
        && (&peer.user != host || !effectively_elevated(peer.elevated, integrity))
    {
        return Err(denied("client is not the session host's account"));
    }
    if peer.session != Some(owner.session) {
        return Err(denied(
            "client is not in the session host's Windows session",
        ));
    }
    peer.elevated = effectively_elevated(peer.elevated, integrity);
    Ok(peer)
}

/// [`client_peer`] for the elevated session pipe, with every fact read from
/// the same token and checked by [`admit_session_client`].
pub(super) fn session_client_peer(
    pipe: &NamedPipeServer,
    owner: &SessionOwner,
) -> io::Result<PeerIdentity> {
    let mut pid = 0;
    // SAFETY: the pipe handle is open for the duration of the call.
    unsafe {
        GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid).map_err(win_error)?
    };
    let token = pipe_token(pipe)?;
    let peer = token_peer(&token, pid)?;
    let integrity = token_integrity(&token)?;
    let app_container = token_dword(&token, TokenIsAppContainer)? != 0;
    admit_session_client(peer, integrity, app_container, owner, &current_user()?)
}

/// Duplicate the pipe's effective thread token before restoring the host
/// identity. No user code runs and no await is possible while impersonating.
fn pipe_token(pipe: &NamedPipeServer) -> io::Result<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe {
        ImpersonateNamedPipeClient(HANDLE(pipe.as_raw_handle())).map_err(win_error)?;
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token);
        if RevertToSelf().is_err() {
            std::process::abort();
        }
        opened.map_err(win_error)?;
        Ok(OwnedHandle::from_raw_handle(token.0))
    }
}

/// Our connector requests static identification at open time. The kernel
/// can identify that account even while the connector verifies the server.
pub(super) fn admission_user(pipe: &NamedPipeServer) -> io::Result<OsUserId> {
    token_user(&pipe_token(pipe)?)
}

/// Read again after the marker to authenticate the actual writer, including
/// impersonating clients. The process's primary token need not match.
pub(super) fn client_peer(pipe: &NamedPipeServer) -> io::Result<PeerIdentity> {
    let mut pid = 0;
    unsafe {
        GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid).map_err(win_error)?
    };
    token_peer(&pipe_token(pipe)?, pid)
}

pub(in crate::platform) fn pipe_owner(pipe: HANDLE) -> io::Result<String> {
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    let mut sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        GetSecurityInfo(
            pipe,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut sid),
            None,
            None,
            None,
            Some(&mut sd),
        )
        .ok()
        .map_err(win_error)?;
    }
    let _allocation = Allocation(HLOCAL(sd.0));
    sid_string(sid)
}

fn service_peer(
    expected: &OsUserId,
    owner: String,
    pid: u32,
    session: Option<u32>,
    token: io::Result<PeerIdentity>,
) -> io::Result<PeerIdentity> {
    let OsUserId::WindowsSid(expected) = expected else {
        return Err(denied("expected a Windows service SID"));
    };
    if !owner.eq_ignore_ascii_case(expected) {
        return Err(denied("unexpected pipe owner SID"));
    }
    if let Ok(peer) = token {
        let is_account =
            matches!(&peer.user,OsUserId::WindowsSid(sid) if sid.eq_ignore_ascii_case(expected));
        let is_service_group = peer
            .groups
            .iter()
            .any(|g| matches!(g,OsGroupId::WindowsSid(sid) if sid.eq_ignore_ascii_case(expected)));
        if !is_account && !is_service_group {
            return Err(denied("service token does not contain the expected SID"));
        }
        return Ok(peer);
    }
    // Standard UIs can read the kernel pipe owner and process image while
    // TOKEN_QUERY on LocalSystem is denied. Leave optional token evidence
    // empty/conservative. No server-side RPC is authorized from these fields.
    Ok(PeerIdentity {
        user: OsUserId::WindowsSid(owner),
        groups: vec![],
        pid,
        session,
        elevated: false,
    })
}

/// The server token's identity and integrity level.
fn server_token(process: HANDLE, pid: u32) -> io::Result<(PeerIdentity, u32)> {
    let token = process_token(process)?;
    Ok((token_peer(&token, pid)?, token_integrity(&token)?))
}

/// The Windows session of the pipe's server process.
pub(in crate::platform) fn pipe_server_session(pipe: HANDLE) -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: the pipe handle is open for the duration of the call and
    // `session` is a live u32.
    unsafe { windows::Win32::System::Pipes::GetNamedPipeServerSessionId(pipe, &mut session) }
        .map_err(win_error)?;
    Ok(session)
}

/// The elevated session host proof: an administrator's elevated token at
/// High integrity or above, in this client's Windows session. Unlike the
/// service proof there is no fallback: a server token or session that
/// cannot be read is refused.
fn elevated_session_peer(
    token: io::Result<(PeerIdentity, u32)>,
    server_session: io::Result<u32>,
    client: &SessionOwner,
) -> io::Result<PeerIdentity> {
    let (peer, integrity) =
        token.map_err(|e| denied(format!("unreadable session host token: {e}")))?;
    let server_session = server_session
        .map_err(|e| denied(format!("unreadable session host Windows session: {e}")))?;
    if server_session != client.session || peer.session != Some(server_session) {
        return Err(denied(format!(
            "session host runs in Windows session {server_session}, this client in {}",
            client.session
        )));
    }
    if !effectively_elevated(peer.elevated, integrity) {
        return Err(denied("session host token is not elevated"));
    }
    Ok(peer)
}

pub(super) fn server_identity(
    pipe: &NamedPipeClient,
    exe_dir: &Path,
    binary: &str,
    proof: Proof<'_>,
) -> io::Result<ServerIdentity> {
    let mut pid = 0;
    unsafe {
        GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid)
            .map_err(|e| io::Error::other(format!("GetNamedPipeServerProcessId: {e}")))?;
    }
    let process = unsafe {
        OwnedHandle::from_raw_handle(
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                .map_err(|e| io::Error::other(format!("OpenProcess: {e}")))?
                .0,
        )
    };
    let handle = HANDLE(process.as_raw_handle());
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .map_err(|e| io::Error::other(format!("QueryFullProcessImageNameW: {e}")))?;
    }
    let path = PathBuf::from(OsString::from_wide(&path[..len as usize]));
    let exe = verify_named_image(exe_dir, &path, binary)?;
    let pipe_handle = HANDLE(pipe.as_raw_handle());
    let system = OsUserId::WindowsSid("S-1-5-18".into());
    let peer = if proof.privileged {
        let token = process_token(handle).and_then(|token| token_peer(&token, pid));
        let owner = pipe_owner(pipe_handle)?;
        let mut session = 0;
        let session = unsafe {
            windows::Win32::System::Pipes::GetNamedPipeServerSessionId(pipe_handle, &mut session)
        }
        .ok()
        .map(|_| session);
        service_peer(proof.user.unwrap_or(&system), owner, pid, session, token)?
    } else if proof.elevated {
        elevated_session_peer(
            server_token(handle, pid),
            pipe_server_session(pipe_handle),
            &session_owner()?,
        )?
    } else {
        let peer = process_token(handle).and_then(|token| token_peer(&token, pid))?;
        verify_user(proof, &peer.user, current_user()?, system)?;
        peer
    };
    // Keep the process object pinned through image and owner verification.
    let mut final_pid = 0;
    let mut exit_code = 0;
    unsafe {
        GetNamedPipeServerProcessId(pipe_handle, &mut final_pid).map_err(win_error)?;
        GetExitCodeProcess(handle, &mut exit_code).map_err(win_error)?;
    }
    if final_pid != pid || exit_code != windows::Win32::Foundation::STILL_ACTIVE.0 as u32 {
        return Err(denied("pipe server process changed"));
    }
    Ok(ServerIdentity { peer, exe })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_uac_filtered_token_counts_its_deny_only_administrators() {
        let filtered = TokenFacts {
            elevation_type: ELEVATION_TYPE_LIMITED,
            integrity: MEDIUM_INTEGRITY,
            app_container: false,
            restricted: false,
        };
        assert!(filtered_administrator(&filtered));
        assert!(filtered_administrator(&TokenFacts {
            integrity: 0x2100, // Medium Plus
            ..filtered
        }));
        for other in [
            // TokenElevationTypeDefault (SAFER, UAC off) and Full (a copy
            // of an elevated token with Administrators disabled).
            TokenFacts {
                elevation_type: 1,
                ..filtered
            },
            TokenFacts {
                elevation_type: 2,
                ..filtered
            },
            TokenFacts {
                integrity: 0x1000, // Low: a browser sandbox
                ..filtered
            },
            TokenFacts {
                app_container: true,
                ..filtered
            },
            TokenFacts {
                restricted: true,
                ..filtered
            },
        ] {
            assert!(!filtered_administrator(&other));
        }
    }

    #[test]
    fn service_owner_proof_survives_token_access_denied() {
        let system = OsUserId::WindowsSid("S-1-5-18".into());
        let peer = service_peer(
            &system,
            "S-1-5-18".into(),
            123,
            Some(0),
            Err(io::ErrorKind::PermissionDenied.into()),
        )
        .unwrap();
        assert_eq!(peer.user, system);
        assert_eq!(peer.pid, 123);
        assert!(peer.groups.is_empty());
        assert!(!peer.elevated);
        assert!(service_peer(&system, "S-1-5-19".into(), 123, Some(0), Ok(peer)).is_err());
    }

    fn peer(user: &str, session: u32, elevated: bool) -> PeerIdentity {
        PeerIdentity {
            user: OsUserId::WindowsSid(user.into()),
            groups: vec![],
            pid: 7,
            session: Some(session),
            elevated,
        }
    }

    const ME: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";

    #[test]
    fn session_server_with_unreadable_token_or_session_is_refused() {
        let me = SessionOwner {
            user: OsUserId::WindowsSid(ME.into()),
            session: 1,
        };
        for error in [
            io::ErrorKind::PermissionDenied.into(),
            io::Error::other("TokenElevation failed"),
            io::Error::other("TokenIntegrityLevel failed"),
        ] {
            let refused = elevated_session_peer(Err(error), Ok(1), &me).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        }
        let token = Ok((peer(ME, 1, true), HIGH_INTEGRITY));
        let refused =
            elevated_session_peer(token, Err(io::ErrorKind::PermissionDenied.into()), &me)
                .unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn session_server_can_be_another_elevated_account_in_this_session() {
        let me = SessionOwner {
            user: OsUserId::WindowsSid(ME.into()),
            session: 1,
        };
        let high = HIGH_INTEGRITY;
        let accepted = elevated_session_peer(Ok((peer(ME, 1, true), high)), Ok(1), &me).unwrap();
        assert_eq!(accepted.user, me.user);
        assert!(accepted.elevated);
        elevated_session_peer(Ok((peer(OTHER, 1, true), high)), Ok(1), &me).unwrap();
        elevated_session_peer(Ok((peer(ME, 1, true), 0x4000)), Ok(1), &me).unwrap();
        for (wrong, integrity, session) in [
            (peer(ME, 1, false), high, 1),
            // A Medium copy of an elevated token still reports elevated.
            (peer(ME, 1, true), MEDIUM_INTEGRITY, 1),
            (peer("S-1-5-18", 0, true), 0x4000, 1),
            (peer(ME, 2, true), high, 2),
        ] {
            let refused =
                elevated_session_peer(Ok((wrong, integrity)), Ok(session), &me).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn session_admission_requires_owner_session_medium_and_no_app_container() {
        let owner = SessionOwner {
            user: OsUserId::WindowsSid(ME.into()),
            session: 1,
        };
        let admit = |client: &PeerIdentity, integrity, app_container| {
            admit_session_client(
                client.clone(),
                integrity,
                app_container,
                &owner,
                &OsUserId::WindowsSid(OTHER.into()),
            )
        };
        let ok = peer(ME, 1, false);
        assert!(!admit(&ok, MEDIUM_INTEGRITY, false).unwrap().elevated);
        assert!(!admit(&ok, 0x2100, false).unwrap().elevated); // Medium Plus
        let elevated = peer(ME, 1, true);
        assert!(admit(&elevated, HIGH_INTEGRITY, false).unwrap().elevated);
        // An elevated token lowered to Medium is admitted, as not elevated.
        assert!(!admit(&elevated, MEDIUM_INTEGRITY, false).unwrap().elevated);
        assert!(
            admit(&peer(OTHER, 1, true), HIGH_INTEGRITY, false)
                .unwrap()
                .elevated
        );
        let no_session = PeerIdentity {
            session: None,
            ..ok.clone()
        };
        let refused = [
            (&ok, 0x1000, false), // Low
            (&ok, 0, false),      // Untrusted
            (&ok, MEDIUM_INTEGRITY, true),
            (&elevated, HIGH_INTEGRITY, true),
            (&peer(OTHER, 1, false), MEDIUM_INTEGRITY, false),
            (&peer("S-1-5-18", 1, true), HIGH_INTEGRITY, false),
            (&peer(ME, 2, false), MEDIUM_INTEGRITY, false),
            (&no_session, MEDIUM_INTEGRITY, false),
        ];
        for (client, integrity, app_container) in refused {
            let error = admit(client, integrity, app_container).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
    }
}
