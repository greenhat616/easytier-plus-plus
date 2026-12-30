# MSI Bootstrapper

A Windows x64 Rust workspace for a self-contained machine MSI. The only
inputs from the caller at build time are files and version metadata.
The product workspace has no Rust dependency on this tool. Native calls
belong in `src/win32`. The engine fake is compiled only for tests.

From this directory on Windows with MSVC and the Windows SDK, run

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
python check-boundaries.py
cargo deny --locked check
cargo nextest run --locked --lib
cargo build --locked --release
```

The packer accepts seven arguments. Supply the unsigned stub, MSI, output
EXE, UTF-8 TOML configuration, display version, MSI ProductVersion and
fixed-width machine registration rank. Icon paths are relative to the
configuration. The configuration carries both languages and maps action
names to display text. The MSI provides product, package and component
GUIDs. Supply a signed MSI, sign the resulting EXE with the same certificate,
then repeat the command with `--verify-signed` in place of the stub.
Unsigned builds support static comparison with `--verify` only.

Setup runs as the caller. An interactive operation authorizes one worker.
Retry stays in that worker and repeats the same MSI operation only after
registration is checked again. If the worker disconnects, reopen Setup to
check the installed version. Only the MSI owns product changes.

For deployment, run the signed EXE from an elevated account. Supported
switches include `/qn`, `/quiet`, `/S`, `--silent`, `/uninstall`, `/norestart`,
`--lang zh-CN|en-US` and, in quiet mode, `/l*v <absolute path>`. Use
`/passive` for basic progress. Quiet mode never asks for elevation and
returns 740 without it. Reboots are suppressed during MSI execution.
Treat 3010 as success pending restart. Use the standalone MSI for other
properties or transforms.

The default verbose log and repair source live under a protected
package-specific directory in ProgramData. Successful attempts remove
their log. Failed logs rotate on subsequent attempts with the same
package. An explicitly supplied log path is controlled by the deployment
administrator and can contain sensitive information. The interactive
parent exports only filtered events. An upgrade or removal outside Setup
can leave repair sources from older packages behind.

Real installer, desktop and elevation checks belong on disposable runners.
The isolated fixture must expose its first diagnostic before the child
can emit the second. A timeout here blocks acceptance of live diagnostics.
