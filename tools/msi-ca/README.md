# Windows Installer actions

This independent Windows workspace builds `msi_ca.dll`. It has no product
dependencies. The entry points in `src/win32` match the WiX CustomAction
table. Keep native bindings and unsafe calls in that directory.

From the repository root, build the DLL in the same target directory as
the product before running `cargo xtask dist`. With the default directory use

    cargo build --locked --release --manifest-path tools/msi-ca/Cargo.toml --target-dir target

Set `ETD_BUILD_VERSION` to stamp the release version. The packager signs a
copy when requested, then uses the same DLL for both languages.

`InspectTarget` verifies the costed paths and machine registration before
early removal. Deferred actions recheck protected paths, service ownership
and payload identity. Standard ServiceControl rows retain MSI rollback.
The migration child receives fixed arguments and a minimal environment.
Only bounded, allowlisted MSID1 events go to Windows Installer.

Run these checks from this directory on Windows.

    cargo fmt --all -- --check
    cargo clippy --locked --all-targets --all-features -- -D warnings
    cargo nextest run --locked --lib
    python check-boundaries.py
    cargo deny --locked check

Only disposable CI packages use `ci-block`. That build requires a dedicated
child installed by the hosted fixture script. The first candidate is flushed
before waiting on the GUI test event. The release packager rejects the
fixture marker, and the release job compares the Binary table stream to
the exact staging copy.
