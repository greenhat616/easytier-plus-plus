---
name: edpp-ctl
description: Inspect and control the Easytier++ virtual network app from the terminal with edpp-ctl. Use it to check which networks (instances) exist and whether they are running, read their logs, see leftover system changes awaiting cleanup, and, after the user confirms, start, stop or create a network.
---

# Controlling Easytier++ with `edpp-ctl`

`edpp-ctl` talks to one Easytier++ host on this computer through a local pipe or
socket. It acts with the rights of the user who runs it. It never starts the
host and never elevates.

## Finding the tool

Run `edpp-ctl`. If the shell cannot find it, use the full path:
Windows `C:\Program Files\Easytier++\edpp-ctl.exe` (PowerShell:
`& 'C:\Program Files\Easytier++\edpp-ctl.exe' ...`), Linux `/usr/bin/edpp-ctl`.
If neither exists, ask the user where Easytier++ is installed.

## Ground rules

- Always pass `--json`. Never parse the text tables.
- Pick the host once: `--host service` unless the user or the app's
  AI Agents page names another (`user`, `elevated-session`). If the host
  is unreachable (exit 3), tell the user. Do not try other host forms.
- Start with `edpp-ctl --json --host <form> status`. It shows your role
  (`host.role`): `viewer` can only read; `control` can also change state.
- Reading is safe: `status`, `logs`, `reclaim-report`. Run them freely.
- Before any change, say what it will change and ask the user to confirm.
  Run one change at a time, read its result, then continue.
- Never elevate: no `runas`, `sudo` or elevated shell, and never switch host
  forms to get more rights. Exit 6 means the user lacks a role: report it.
- Never run `etd-host` or `edpp-host`, never edit files under the install or
  host data directories, never stop host or `easytier-core` processes, and
  never change services, firewall rules or network adapters yourself.

## Secrets

- Output shows only `network_secret_set`; logs already read `<redacted>`.
  Never try to recover a network secret.
- Never put a network secret in a file, a command line or a reply. Leave
  `network_secret` out of an apply file: an absent key keeps the stored secret.
  For a new network, ask the user to set its password in the app.
- Logs can hold peer addresses and host names. Summarise them; do not paste
  whole logs into replies.

## Everyday commands

Read:

- `edpp-ctl --json status` and `edpp-ctl --json status <instance>`
- `edpp-ctl --json logs <instance> --tail 200` (the host's own log without an
  instance). Do not use `--follow`; it runs until interrupted.
- `edpp-ctl --json reclaim-report`: system changes left to clean up.

Change, after the user confirms:

- `edpp-ctl --json start <instance>`; for state `gave_up`, `start <instance> --retry`
- `edpp-ctl --json stop <instance>`
- `edpp-ctl --json apply -f - --start` with the configuration on standard
  input creates a new network. `apply` replaces a whole configuration and
  `status` does not show one, so never apply to an existing instance unless the
  user gave you its complete file. Fields: `references/apply-file.md`.

## When a change fails

| Code | Meaning | What to do |
| ---- | ------- | ---------- |
| 0 | Done; the host durably accepted the change | Continue. |
| 1 | Internal or local error | Report it; do not retry blindly. |
| 2 | Bad arguments or configuration file | Fix the input. |
| 3 | Host unavailable | Tell the user. After a change, see below. |
| 4 | The endpoint failed host verification | Stop and tell the user: something is impersonating the host. |
| 5 | Contract version mismatch | Tell the user to update Easytier++. |
| 6 | Permission denied or elevation required | Tell the user which role is missing. Do not elevate. |
| 7 | Revision conflict | Someone else changed it. Run status again and re-confirm with the user. |
| 8 | Rejected by the host, or unknown instance | Read the message; tell the user. |
| 9 | Capability not offered by this host | Tell the user; try nothing else. |

A change that ends with exit 3 may or may not have happened. The error JSON
carries `request_id` and `expected_revision`. Run `status`; if the change is
not there, repeat the same command with exactly those flags. Never send it
again as a new request.
