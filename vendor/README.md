# Vendored crates

Copies of crates.io packages that carry a fix we need before upstream releases it.
The root `Cargo.toml` points at them with `[patch.crates-io]` and excludes this
directory from the workspace, so they build like registry dependencies: they are not
workspace members, Clippy and our tests do not run on them, and `check-boundaries`
does not apply to them.

Each directory is the published `.crate` package unpacked as it is, its SHA-256 equal
to the `checksum` the registry entry had in `Cargo.lock` before the patch; only the
files listed under "Our diff" differ. The package's own licence files stay in place.

Remove a copy, its `[patch.crates-io]` entry and its section here once we depend on an
upstream release that contains the fix.

| Directory | Package | Upstream | Licence |
| --- | --- | --- | --- |
| `gpui-fast-windows/` | `gpui-fast-windows` 0.1.19, SHA-256 `8051f3079f399692b4cddbcd413f08610a0bd30732e051ce5f9d0de331e3a9a5` | [longbridge/gpui-fast](https://github.com/longbridge/gpui-fast) tag `v0.1.19`, commit `fd15f82cd04839f1fd5e00111dd0cd9c9fe6468a` | Apache-2.0 (`LICENSE`) |
| `tray-icon/` | `tray-icon` 0.26.1, SHA-256 `4f5cc5858ecf9574ddd8f0032a2ff7ffd6f7724d2b81e48b9374984b3fd6ddc9` | [tauri-apps/tray-icon](https://github.com/tauri-apps/tray-icon), commit `17e3196a15aa6174a21588ac4c5a52e322878479` (`.cargo_vcs_info.json`) | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`) |

To check a copy against the registry, unpack the package and compare:

```sh
curl -sL https://static.crates.io/crates/tray-icon/tray-icon-0.26.1.crate | sha256sum
mkdir -p /tmp/pristine && curl -sL https://static.crates.io/crates/tray-icon/tray-icon-0.26.1.crate | tar -xz -C /tmp/pristine
diff -r /tmp/pristine/tray-icon-0.26.1 vendor/tray-icon
```
