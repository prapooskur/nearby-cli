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
- Earlier multicast and terminal smoke tests passed for send mode. Receive-mode
  advertisement and live browser checks are being updated for this milestone.

## Remaining Android verification

Physical Android interoperability remains unverified. No reachable phone or ADB
connection has been available in this sandbox. The earlier device-access blocker
does not prevent the newly requested receive/browser implementation work.

For final device acceptance, test both sending and receiving with Quick Share,
compare PINs and received-file hashes, and check refusal/cancellation. Record the
phone model and Android / Google Play Services version. See README for setup,
receive-mode controls, output-directory settings, and transport limitations.
