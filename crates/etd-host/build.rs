use std::{env, fs, path::PathBuf};

mod core_lock;
#[cfg(windows)]
#[path = "../../packaging/windows/resources.rs"]
mod resources;

fn main() {
    #[cfg(windows)]
    resources::embed("edpp-host", "Host");
    println!("cargo:rerun-if-changed=cores.lock");
    println!("cargo:rerun-if-changed=core_lock.rs");
    // DLL hardening (doc#13): the loader resolves edpp-host.exe's own
    // imported DLLs from System32 only (LOAD_LIBRARY_SEARCH_SYSTEM32),
    // never from the possibly user-writable image directory.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=edpp-host=/DEPENDENTLOADFLAG:0x800");
    }
    let target = env::var("TARGET").expect("Cargo target");
    if !core_lock::supported_target(&target) {
        println!("cargo:warning=no trusted release kernels for unsupported build target {target}");
    }
    let input = fs::read_to_string("cores.lock").expect("checked-in release hash table");
    let table = core_lock::parse(&input).expect("valid release hash table");
    let pairs = |map: &std::collections::BTreeMap<&str, &str>| {
        map.iter()
            .map(|(name, digest)| format!("({name:?}, {digest:?}),"))
            .collect::<String>()
    };
    let entries = table
        .iter()
        .filter(|((platform, _), _)| *platform == target)
        .map(|((_, version), bundle)| {
            let hash = bundle.exe.expect("validated executable hash");
            let companions = pairs(&bundle.files);
            let signed = pairs(&bundle.signed);
            format!("    ({version:?}, {hash:?}, &[{companions}], &[{signed}]),\n")
        })
        .collect::<String>();
    let signer = match core_lock::signers(&input)
        .expect("valid release hash table")
        .get(target.as_str())
    {
        Some(signer) => format!("Some(({:?}, {:?}))", signer.subject, signer.ca_spki),
        None => "None".into(),
    };
    let output = format!(
        "pub type TrustedCoreRow = (&'static str, &'static str, &'static [(&'static str, &'static str)], &'static [(&'static str, &'static str)]);\n\
         pub const TRUSTED_CORES: &[TrustedCoreRow] = &[\n{entries}];\n\
         /// The check_sign signer: (subject SHA-256, issuing CA key SHA-256).\n\
         /// Signatures are verified on Windows only.\n\
         #[cfg_attr(not(windows), allow(dead_code))]\n\
         pub const CORE_SIGNER: Option<(&str, &str)> = {signer};\n"
    );
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"))
            .join("trusted_cores.rs"),
        output,
    )
    .expect("write embedded core table");
}
