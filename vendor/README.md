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

## Our diff

### `gpui-fast-windows`: release the DirectX device when the platform goes headless

`App::request_windowing(WindowingRequest::Headless)` stops vsync and drops the
platform's `DirectXDevices`, but the dynamic texture backend
(`src/fast/dynamic_textures.rs`) keeps a clone of the first renderer's
`ID3D11Device` and immediate context in the process-wide `PLATFORM` static, so the
device, its video memory and the driver's threads stay alive. Measured on Windows 11
with an NVIDIA GPU in topic#143: with the release, a tray-only process drops from
90 MB to 24 MB private memory, from 65 MB to 0 dedicated video memory and from 81 to
about 1 wake-up per second.

- `src/fast/dynamic_textures.rs`: the backend's device is an `Option`.
  `release_device()` clears it and drops every texture's GPU objects (keeping their
  sizes, as after a lost device); `init` adopts the next renderer's device when none
  is held; creating or updating a texture without a device returns an error.
- `src/platform.rs`: `detach_gpu` calls `release_device()`.

Upstream: not yet reported (PR draft in topic#143).

### `gpui-fast-windows`: free a window closed from the title bar

A window registers an OLE drop target that holds an `Rc` to the window state, and
`WindowsWindow::drop` revoked it just before `DestroyWindow`. When the window closes
from the title bar (`WM_CLOSE` with `should_close` returning `true`), Windows has
already destroyed it by then, `RevokeDragDrop` fails, and the window state with its
renderer and GPU objects is never freed. In topic#143 that kept the DirectX device
alive after going headless: 65 MB of video memory and about 100 wake-ups a second in
a tray-only process; with the fix it drops to 0 MB and about 3.

- `src/events.rs`: `WM_DESTROY` revokes the drop target while the window still exists.
- `src/window.rs`: `WindowsWindow::drop` no longer revokes it.

Upstream: fixed in 0.1.20 by longbridge/gpui-fast#198 (commit `792db9c`), which also
skips the other teardown calls on the destroyed handle; this is only its
`RevokeDragDrop` part.

### `tray-icon`: stop the leave timer once the pointer has left (Windows)

Hovering the icon starts a 15 ms timer that should report `Leave` and stop. In 0.26.1
the first tick takes the last pointer position; if the pointer is still on the icon,
every later tick finds no position and returns without stopping the timer, so the tray
thread wakes about 64 times a second for the rest of the process's life (topic#143).

- `src/platform_impl/windows/mod.rs`: upstream's fix, backported unchanged from
  [tauri-apps/tray-icon#393](https://github.com/tauri-apps/tray-icon/pull/393), commit
  `23ef3d2fe2aff76cc4966099d560ede59191e000`, released in 0.27.0.

Upstream: fixed in 0.27.0. Drop this copy when we move to tray-icon 0.27.
