//! COM exposes display names, not persistent rule IDs. Join the two views
//! and never remove an ambiguous name, even if one of the IDs is ours.
use crate::windows::{
    WinError,
    registry::{Key, utf16},
};
use ::windows::{
    Win32::{
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, INetFwRule, INetFwRules, NET_FW_RULE_DIR_IN, NetFwPolicy2,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IClassFactory},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Ole::IEnumVARIANT,
            Registry::{HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ},
            Variant::{VARIANT, VT_DISPATCH},
        },
    },
    core::{BSTR, GUID, HRESULT, HSTRING, Interface, s},
};
use serde_json::{Value, json};
use std::{
    sync::{Condvar, Mutex, OnceLock, PoisonError, mpsc},
    time::{Duration, Instant},
};
use windows_service::{
    service::{ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};

pub(crate) const SHUTDOWN_WAIT: Duration = Duration::from_secs(7);
const KEY: &str =
    r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";

type Job = Box<dyn FnOnce() + Send>;
/// One thread runs every firewall call, one at a time. A job carries the
/// epoch it was queued in; [`Worker::settle`] starts a new epoch, so a job
/// queued before it never runs after it returns.
struct Worker {
    queue: Mutex<Option<mpsc::Sender<(u64, Job)>>>,
    busy: Mutex<Busy>,
    idle: Condvar,
}
#[derive(Default)]
struct Busy {
    in_flight: bool,
    closed: bool,
    epoch: u64,
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
impl Worker {
    fn start() -> &'static Worker {
        let (tx, rx) = mpsc::channel::<(u64, Job)>();
        let w: &'static Worker = Box::leak(Box::new(Worker {
            queue: Mutex::new(Some(tx)),
            busy: Mutex::new(Busy::default()),
            idle: Condvar::new(),
        }));
        let spawned = std::thread::Builder::new()
            .name("etd-firewall".into())
            .spawn(move || w.serve(rx));
        if spawned.is_err() {
            lock(&w.queue).take();
        }
        w
    }
    fn serve(&self, rx: mpsc::Receiver<(u64, Job)>) {
        for (epoch, job) in rx {
            {
                let mut busy = lock(&self.busy);
                if busy.closed || epoch != busy.epoch {
                    continue; // dropping the job tells its caller it never ran
                }
                busy.in_flight = true;
            }
            job();
            lock(&self.busy).in_flight = false;
            self.idle.notify_all();
        }
    }
    /// Run `work` on the thread, waiting at most `bound` for its result.
    fn run<R: Send + 'static>(
        &self,
        bound: Duration,
        work: impl FnOnce() -> Result<R, WinError> + Send + 'static,
    ) -> Result<R, WinError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let epoch = lock(&self.busy).epoch;
        {
            let queue = lock(&self.queue);
            let Some(queue) = queue.as_ref() else {
                return Err(WinError::invalid("the firewall thread is shut down"));
            };
            queue
                .send((
                    epoch,
                    Box::new(move || {
                        let _ = tx.send(work());
                    }),
                ))
                .map_err(|_| WinError::invalid("the firewall thread is gone"))?;
        }
        match rx.recv_timeout(bound) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(WinError::invalid(
                "fw_timeout: firewall operation timed out",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(WinError::invalid(
                "the firewall call was not run (the host lock was being released)",
            )),
        }
    }
    /// No queued call runs after this returns, and the call in flight, if
    /// any, has finished: wait up to `wait` for it. `close`: admit nothing
    /// afterwards either. `Err`: a call is still in flight; admission is
    /// then closed for good and the caller must keep its lock until the
    /// process ends.
    fn settle(&self, wait: Duration, close: bool) -> Result<(), WinError> {
        if close {
            lock(&self.queue).take();
        }
        let started = Instant::now();
        let deadline = started + wait;
        let mut busy = lock(&self.busy);
        busy.epoch += 1;
        busy.closed |= close;
        while busy.in_flight {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                busy.closed = true;
                drop(busy);
                lock(&self.queue).take();
                return Err(WinError::invalid(
                    "a firewall call is still in flight; the lock is kept until the process ends",
                ));
            }
            busy = self
                .idle
                .wait_timeout(busy, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(())
    }
}
static WORKER: std::sync::OnceLock<&'static Worker> = std::sync::OnceLock::new();
fn worker() -> &'static Worker {
    WORKER.get_or_init(Worker::start)
}

fn program_rule_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("EasyTier ") else {
        return false;
    };
    let Some(path) = rest
        .strip_suffix(" (Inbound)")
        .or_else(|| rest.strip_suffix(" (Outbound)"))
    else {
        return false;
    };
    let b = path.as_bytes();
    let drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let unc = b.len() > 2 && b.starts_with(br"\\");
    drive || unc
}

pub(crate) fn shutdown() -> Result<(), WinError> {
    WORKER
        .get()
        .map_or(Ok(()), |w| w.settle(SHUTDOWN_WAIT, true))
}
pub(crate) fn quiesce() -> Result<(), WinError> {
    WORKER
        .get()
        .map_or(Ok(()), |w| w.settle(SHUTDOWN_WAIT, false))
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization on this thread.
        unsafe { CoUninitialize() }
    }
}

fn stopped() -> bool {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .and_then(|manager| manager.open_service("mpssvc", ServiceAccess::QUERY_STATUS))
        .and_then(|svc| svc.query_status())
        .is_ok_and(|s| s.current_state == ServiceState::Stopped)
}

/// Bypass per-user COM class registration in elevated hosts. Retain one
/// loader reference for the process lifetime, including COM teardown.
fn policy() -> Result<INetFwPolicy2, WinError> {
    type GetClass =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut std::ffi::c_void) -> HRESULT;
    static GET_CLASS: OnceLock<Result<GetClass, WinError>> = OnceLock::new();
    let get_class = GET_CLASS
        .get_or_init(|| {
            let path = crate::windows::elevation::system_directory()
                .map_err(|e| WinError::invalid(e.to_string()))?
                .join("FirewallAPI.dll");
            // SAFETY: absolute system path, dependencies limited to System32.
            // DllGetClassObject has the documented COM server entry point ABI.
            unsafe {
                let module = LoadLibraryExW(
                    &HSTRING::from(path.as_os_str()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .map_err(WinError::windows)?;
                let entry = GetProcAddress(module, s!("DllGetClassObject"))
                    .ok_or_else(|| WinError::invalid("missing firewall COM class factory"))?;
                Ok(std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    GetClass,
                >(entry))
            }
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut object = std::ptr::null_mut();
    // SAFETY: called inside the worker apartment. The successful result is
    // one owned reference to precisely the requested IClassFactory interface.
    unsafe {
        get_class(&NetFwPolicy2, &IClassFactory::IID, &mut object)
            .ok()
            .map_err(WinError::windows)?;
        if object.is_null() {
            return Err(WinError::invalid("empty firewall COM class factory"));
        }
        let factory = IClassFactory::from_raw(object);
        factory.CreateInstance(None).map_err(WinError::windows)
    }
}

fn call<T: Send + 'static>(
    operation: impl FnOnce(Option<&INetFwRules>) -> Result<T, WinError> + Send + 'static,
) -> Result<T, WinError> {
    worker().run(Duration::from_secs(15), move || {
        if stopped() {
            return operation(None);
        }
        // SAFETY: COM stays initialized until all interfaces on this worker drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(WinError::windows)?;
        let _apartment = Apartment;
        let policy = policy()?;
        // SAFETY: policy is live in the current apartment.
        let rules = unsafe { policy.Rules() }.map_err(WinError::windows)?;
        operation(Some(&rules))
    })
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn named(rules: &INetFwRules, name: &str) -> Result<Vec<INetFwRule>, WinError> {
    let mut result = Vec::new();
    // SAFETY: live collection on this worker, enumerated in its own apartment.
    let iter: IEnumVARIANT = unsafe { rules._NewEnum() }
        .and_then(|v| v.cast())
        .map_err(WinError::windows)?;
    loop {
        let mut item = [VARIANT::default()];
        let mut fetched = 0;
        // SAFETY: one writable VARIANT and count; Next sets the discriminant.
        unsafe { iter.Next(&mut item, &mut fetched) }
            .ok()
            .map_err(WinError::windows)?;
        if fetched == 0 {
            break;
        }
        // SAFETY: access pdispVal only for VT_DISPATCH and cast before item drops.
        let rule: INetFwRule = unsafe {
            let value = &item[0].Anonymous.Anonymous;
            if value.vt != VT_DISPATCH {
                return Err(WinError::invalid("unexpected firewall rule type"));
            }
            value
                .Anonymous
                .pdispVal
                .as_ref()
                .ok_or_else(|| WinError::invalid("empty firewall rule"))?
                .cast()
        }
        .map_err(WinError::windows)?;
        // SAFETY: queried the rule interface above.
        if same(
            &String::from_utf16_lossy(&unsafe { rule.Name() }.map_err(WinError::windows)?),
            name,
        ) {
            result.push(rule)
        }
    }
    Ok(result)
}

fn persistent(name: Option<&str>, recorded: Option<&str>) -> Result<Vec<Value>, WinError> {
    let Some(key) = Key::open(HKEY_LOCAL_MACHINE, KEY, KEY_READ)? else {
        return Ok(vec![]);
    };
    let mut rows = vec![];
    for id in key.value_names()? {
        let Some(v) = key.read(&id)? else { continue };
        let tracked = recorded.is_some_and(|r| same(r, &id));
        let units = match utf16(&v) {
            Ok(units) if v.ty == REG_SZ => units,
            _ if tracked => {
                return Err(WinError::invalid(
                    "fw_rule_changed: unreadable recorded rule",
                ));
            }
            _ => continue,
        };
        let text = String::from_utf16_lossy(&units);
        let text = text.trim_end_matches('\0');
        let field = |key: &str| text.split('|').find_map(|v| v.strip_prefix(key));
        let display = field("Name=").unwrap_or_default();
        if tracked && name.is_some_and(|expected| !same(expected, display)) {
            return Err(WinError::invalid("fw_rule_changed: recorded ID renamed"));
        }
        let group = field("EmbedCtxt=");
        let requested = match name {
            Some(name) => same(display, name),
            None => {
                display.to_ascii_lowercase().starts_with("easytier ")
                    || group.is_some_and(|g| same(g, "EasyTier"))
            }
        };
        if !tracked && !requested {
            continue;
        }
        if field("AppPkgId=").is_some() || field("LUOwn=").is_some() || display.is_empty() {
            if tracked || name.is_some() {
                return Err(WinError::invalid(
                    "fw_rule_changed: incompatible recorded rule",
                ));
            }
            continue;
        }
        let direction = match field("Dir=") {
            Some("In") => "Inbound",
            Some("Out") => "Outbound",
            _ => return Err(WinError::invalid("invalid firewall direction")),
        };
        let program = program_rule_name(display).then(|| field("App=").unwrap_or("Any"));
        rows.push(json!({"id":id,"name":display,"group":group,"direction":direction,"program":program,"description":text}));
    }
    Ok(rows)
}

pub(super) fn rows(name: Option<String>, recorded: Option<String>) -> Result<Vec<Value>, WinError> {
    // A stopped service leaves the local policy store intact. Preserve the
    // pre-spawn baseline and the IDs needed for cleanup after it restarts.
    call(move |rules| {
        let rows = persistent(name.as_deref(), recorded.as_deref())?;
        read_policy(rows, rules)
    })
}

fn read_policy(mut rows: Vec<Value>, rules: Option<&INetFwRules>) -> Result<Vec<Value>, WinError> {
    let Some(rules) = rules else {
        return Ok(rows);
    };
    for row in &mut rows {
        let display = row["name"].as_str().unwrap_or_default();
        // SAFETY: live collection; Item only reads the rule.
        let rule = unsafe { rules.Item(&BSTR::from(display)) }.map_err(WinError::windows)?;
        // SAFETY: both calls borrow the live COM rule in its apartment.
        let (group, app) = unsafe { (rule.Grouping(), rule.ApplicationName()) };
        if let Ok(group) = group
            && !group.is_empty()
        {
            row["group"] = json!(String::from_utf16_lossy(&group));
        }
        if !row["program"].is_null() {
            row["program"] = json!(String::from_utf16_lossy(&app.map_err(WinError::windows)?));
        }
    }
    Ok(rows)
}

pub(super) struct Credential {
    pub id: String,
    pub name: String,
    pub group: Option<String>,
    pub program: Option<(String, String)>,
}

pub(super) fn delete(c: Credential) -> Result<&'static str, WinError> {
    call(move |rules| {
        let rules = writable_policy(rules)?;
        let changed = || WinError::invalid("fw_rule_changed: ambiguous or changed firewall rule");
        let matches = named(rules, &c.name)?;
        let [rule] = matches.as_slice() else {
            return Err(changed());
        };
        // SAFETY: only getters on the unique live rule in this apartment.
        let (group, app, dir) =
            unsafe { (rule.Grouping(), rule.ApplicationName(), rule.Direction()) };
        if let Some(expected) = c.group.as_ref().filter(|g| !g.is_empty())
            && !same(
                &String::from_utf16_lossy(&group.map_err(WinError::windows)?),
                expected,
            )
        {
            return Err(changed());
        }
        if let Some((path, direction)) = &c.program {
            let actual =
                String::from_utf16_lossy(&app.map_err(WinError::windows)?).replace(r"\\?\", "");
            let dir = if dir.map_err(WinError::windows)? == NET_FW_RULE_DIR_IN {
                "Inbound"
            } else {
                "Outbound"
            };
            if !same(&actual, path) || !same(dir, direction) {
                return Err(changed());
            }
        }
        let stored = persistent(Some(&c.name), Some(&c.id))?;
        let [row] = stored.as_slice() else {
            return Err(changed());
        };
        if !same(row["id"].as_str().unwrap_or_default(), &c.id)
            || !same(row["name"].as_str().unwrap_or_default(), &c.name)
            || c.group
                .as_ref()
                .is_some_and(|group| !same(row["group"].as_str().unwrap_or_default(), group))
            || c.program.as_ref().is_some_and(|(path, dir)| {
                !same(
                    row["program"]
                        .as_str()
                        .unwrap_or_default()
                        .trim_start_matches(r"\\?\"),
                    path,
                ) || !same(row["direction"].as_str().unwrap_or_default(), dir)
            })
        {
            return Err(changed());
        }
        // SAFETY: the unique COM name and persistent ID both match the recorded credential.
        unsafe { rules.Remove(&BSTR::from(&c.name)) }.map_err(WinError::windows)?;
        if !persistent(Some(&c.name), Some(&c.id))?.is_empty() {
            return Err(WinError::invalid("fw_still_present: firewall rule remains"));
        }
        Ok("removed")
    })
}

fn writable_policy(rules: Option<&INetFwRules>) -> Result<&INetFwRules, WinError> {
    rules.ok_or_else(|| {
        WinError::invalid("BUSY: firewall service stopped; retry removal after startup")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_firewall_preserves_the_baseline_and_defers_removal() {
        let baseline = vec![json!({"id":"recorded", "name":"EasyTier test"})];
        assert_eq!(read_policy(baseline.clone(), None).unwrap(), baseline);
        assert!(matches!(
            writable_policy(None).map_err(WinError::reclaim),
            Err(etd_sysfx::ReclaimError::Busy(_))
        ));
    }
}
