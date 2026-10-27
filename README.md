# nby

A Ratatui terminal app for **sending and receiving files** with Android Quick
Share (formerly Nearby Share) over Wi-Fi LAN. Browse local folders and select
files inside the TUI, or supply paths on the command line.

Nearby discovery, UKEY2, SecureMessage, and the sharing state machine are
implemented here from [public research](docs/PROTOCOL.md). No Nearby Share
implementation is vendored or linked into the application.

**Status:** send/receive exchanges pass local TCP tests. Both UKEY2 roles pass
against Google's independent Java reference. Physical Android transfers have
**not yet been verified**; this remains an experimental implementation.

## Start

With a current stable Rust toolchain:

```sh
# Start the TUI, then press b to browse files
cargo run --release

# Queue files immediately
cargo run --release -- photo.jpg document.pdf

# Start in receive mode, saving into a chosen directory
cargo run --release -- --receive --receive-dir ~/Downloads/nby

# Install the standalone command
cargo install --path . --locked
```

Both devices must be on the same network, with UDP 5353 multicast DNS and direct
TCP communication allowed. Guest Wi-Fi isolation can prevent sharing. When
working in a container or sandbox, run nby on the host for phone discovery;
ordinary TCP port forwarding does not forward multicast DNS.

## Send files

1. On Android, open **Files by Google → Quick Share → Receive** and keep that
   screen open. Merely enabling visibility in Settings may not advertise a LAN
   receiver.
2. Press **b** (or **a**) in nby to open the file browser. Enter opens folders;
   Space selects/unselects files. Selections persist when moving between folders.
   Press Esc when done.
3. Select the phone with ↑/↓ and press Enter to send the queued files.
4. Compare the four-digit PIN on both devices. Press **y** in nby only if it
   matches, and accept on the phone. File contents wait for both confirmations;
   file names and sizes are sent earlier for the consent prompt.

“Sent” means all payloads were written successfully. This protocol path has no
application-level receipt proving Android persisted the files; check the phone.

For Samsung or devices without the Files receive screen, public research
suggests this URL to launch Quick Share's QR receive activity:

```text
https://quickshare.google/qrcode#key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
```

Use **Everyone** visibility with this shortcut. nby supports public receiver
names, not hidden QR-only recipients. This is a receive-mode workaround, not a
QR-authenticated transfer, and support depends on the phone version.

## Receive files

Press **r** to switch to receive mode, or start with `--receive`. While receiving,
nby advertises itself to everyone on the reachable local network. On Android,
select files, choose **Share → Quick Share**, and select the computer's name.

The TUI shows the sender, incoming filenames and sizes, and PIN. Press **y** to
accept a matching PIN or **n** to decline. No incoming file is created before
approval. After completion, nby stays ready for the next transfer. Press **c** to
cancel the current transfer, **r** while idle to stop receiving, or **q** to quit.
Send and receive are separate modes; one transfer runs at a time.

Files go into `./received` by default. Override this with `--receive-dir`. Incoming
files are streamed into private temporary files in that directory. A completed
file is synced and published without overwriting existing files or following a
pre-existing destination symlink. Name collisions become `photo (1).jpg`, etc.
Incomplete temporary files are removed on failure or cancellation; files already
completed in the same transfer remain saved. Interrupted processes or power loss
may leave hidden `.nby-*.part` files that can be removed after nby has stopped.

Incoming offers support up to 1,000 files and default to a 10 GiB total limit.
Use `--max-receive-mib` to adjust that limit. Invalid paths, duplicate payload IDs,
changed offsets/sizes, premature final chunks, and non-file attachment offers
are rejected. Incoming filenames must be UTF-8 basenames of at most 240 bytes.
The size limit is not a reservation of free disk space; storage errors stop the
transfer and remove the incomplete file.

## Controls

| Key | Action |
| --- | --- |
| ↑ / ↓ or k / j | Select receiver |
| b or a | Open file browser |
| d | Remove the last queued file |
| Enter | Send queued files in send mode |
| r | Switch between send and receive while idle |
| y / n | Accept / decline the PIN and transfer |
| c or Esc | Cancel current transfer |
| q or Ctrl-C | Quit |

Inside the file browser:

| Key | Action |
| --- | --- |
| ↑ / ↓, j / k, PgUp / PgDn, Home / End | Move through entries |
| Enter / → / l | Open folder or toggle selected file |
| Space | Select/unselect a file |
| Backspace / ← / h | Go to parent folder |
| . | Show/hide dotfiles |
| g | Enter a folder path (relative to current folder or absolute) |
| Esc or q | Close browser, retaining queued files |

The folder path field is literal: no shell expansion or surrounding quotes.
Directories and special files are not queued. Don't modify source files during a
transfer: size changes are detected, but same-size edits are not snapshots.
The outgoing introduction must fit within 64 KiB even when fewer than 1,000 files
are queued.

## Options and diagnostics

```sh
nby --name 'My laptop'
nby --receive --receive-dir ~/Downloads/nby --max-receive-mib 2048
nby --discover 15
nby --connect 192.168.1.42:45678 photo.jpg
nby --receive --listen 0.0.0.0:44444
```

`--discover` prints receiver names and their current IP:port endpoints without a
TUI. A phone's listening port is chosen by the phone; it is not fixed. Direct
connection still requires the phone to be listening for Nearby connections.
The default receive listener uses an available IPv4 TCP port. A fixed `--listen`
port can simplify firewall configuration. Receiving requires incoming access to
that port as well as multicast DNS.

## Validation and scope

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

Tests cover browser navigation and selection, TUI rendering in both modes,
malformed frames, authentication/replay/commitment checks, bounded reassembly,
keep-alives under continuous traffic, complete TCP transfers, empty files,
refusal, size limits, non-overwrite saving, cancellation cleanup, and listener
reuse. The local TCP sender and receiver share primitives and do not establish
Android interoperability on their own.

Optional checks:

```sh
# Google reference: both handshake roles and encrypted messages in both directions
python3 scripts/check_reference.py

# Actual multicast advertisements, resolution, and withdrawal
cargo test --locked --test discovery_network -- --ignored

# Two actual TUIs: browser selection, PIN approval, received bytes, clean exit
cargo build --locked
python3 scripts/check_tui.py
```

The Google reference helper requires Linux x86-64, Python 3, Git, JDK 11+, Cargo,
and GitHub/Maven Central access. It builds pinned external test code in a temporary
directory and removes it afterward. Java is not needed to build or run nby.
`scripts/crypto_fixture.py` independently regenerates the committed crypto fixture
using Python's standard library and OpenSSL.

Supported transport is Wi-Fi LAN. BLE wake-up, Wi-Fi Direct/hotspot upgrades,
hidden QR recipients, Google contact authentication, resume, text/URL/Wi-Fi
credential attachment types, and directory transfer are not implemented.

The remaining Android acceptance test must exercise **both directions**, verify
matching PINs and received-file hashes, and check refusal and cancellation.
Record the phone model and Android / Google Play Services version with the result.
