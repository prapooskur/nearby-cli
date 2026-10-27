# Progress and remaining verification

## Implemented

- Independent protocol implementation and research references.
- Ratatui sender with file queue and receiver discovery.
- Encrypted LAN transfers and two-sided consent.
- Unit, independent crypto fixture, and loopback transfer tests.
- Host-network and Android receive-mode setup instructions.

## Verified locally

- `cargo test`: 11 tests passing (2026-10-27), plus two opt-in environment tests.
- `python3 scripts/check_reference.py`: passed 16 handshakes against Google
  UKEY2 Java revision `10fc737aa901e873a3367e7e26b88eb01cd55d69`, with
  matching PINs and 64 encrypted round trips across four payload sizes.
- `cargo clippy --all-targets -- -D warnings`: clean.
- `cargo fmt --check` and `cargo build --release --locked`: successful.
- Live PTY smoke test at 100×30: receiver/file panels rendered, `a` added a
  second file, and `q` exited successfully with alternate screen/raw mode restored.
- Real mDNS advertisement/discovery/withdrawal test: passed in this sandbox.
  Daemon errors now reach the TUI and cause `--discover` to exit with an error.
- `nby --discover 3`: started and exited successfully; no receiver advertised
  in this sandbox during the observation.

## Remaining

The goal is still active. Run an actual Android transfer, verify the PIN and
received bytes, and fix any compatibility differences found. No Android device
or ADB connection is available in the current sandbox. Device information was
requested while implementation continued. Multicast between processes in this sandbox works; reachability to a phone
on the host Wi-Fi has not been established; the README explains running on the host.

Public protocol support is limited to the Wi-Fi LAN sender. Broader radio and
Google-account features are not claimed. See README for the exact limitations.
