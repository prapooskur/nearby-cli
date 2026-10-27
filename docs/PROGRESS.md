# Progress and remaining verification

The goal is active. The user expanded the requirements to include receiving files
and an in-app file browser; both are now implemented.

## Implemented

- Independent Nearby Share Wi-Fi LAN sender and receiver, with public research
  references and no vendored Nearby implementation.
- Ratatui send/receive mode switching, file queue, and filesystem browser with
  folder navigation, multiple selection, hidden-file toggle and direct paths.
- Public receiver advertisement, server-side UKEY2, incoming PIN/file approval,
  bounded streaming, no-overwrite saving and partial-file cleanup.
- Cancellation, refusal, keep-alives, size limits, and sequential listener reuse.

## Validation

- Local TCP tests exercise nby's actual sender and receiver, including multiple
  files, empty files, existing-file collisions, rejected and oversized offers,
  cancellation cleanup, and listener reuse.
- Unit tests cover path/offset and cryptographic validation, browser navigation,
  browser keyboard selection, and rendering all modes at small terminal sizes.
- Google's separate Java reference passed 32 handshakes (16 per nby role),
  matching PINs and 128 encrypted round trips. No reference implementation is
  included in the application; the test build is external and temporary.
- 22 ordinary tests pass; formatting and Clippy checks are clean.
- `cargo build --release --locked` succeeds with both send and receive support.
- Both opt-in multicast tests pass, including the actual receiver's advertised
  listening address/port and withdrawal when stopped.
- `scripts/check_tui.py` passed: two live PTYs selected two files in the browser,
  compared displayed PINs, accepted at both ends, transferred 190,003 bytes plus
  an empty file, switched receive mode off, and exited with terminal state
  restored. Received SHA-256:
  `24f3f2e0bf47470289ac064dc164ccef75499bd0301f4a7c0865a50ba133bab9`.

## Remaining Android verification

Physical Android interoperability remains unverified. No reachable phone or ADB
connection has been available in this sandbox. The earlier device-access blocker
does not prevent the newly requested receive/browser implementation work.

For final device acceptance, test both sending and receiving with Quick Share,
compare PINs and received-file hashes, and check refusal/cancellation. Record the
phone model and Android / Google Play Services version. See README for setup,
receive-mode controls, output-directory settings, and transport limitations.
