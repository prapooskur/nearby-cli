# nby

A Ratatui terminal app for sending files to Android **Quick Share** (formerly
Nearby Share) over Wi-Fi LAN. The Nearby protocol, UKEY2 handshake, SecureMessage
channel, and sharing state machine are implemented in this repository from
[public research](docs/PROTOCOL.md). No Nearby Share implementation is vendored
or used as a dependency.

**Status:** builds and passes local protocol tests. A physical Android transfer
has **not yet been verified**. This is an experimental implementation, not a claim
of compatibility with every Google Play Services or Samsung version.

## Run

Install a current stable Rust toolchain, then:

```sh
cargo run --release -- /path/to/photo.jpg /path/to/document.pdf
```

Or install the binary:

```sh
cargo install --path . --locked
nby /path/to/file
```

Both devices must be on the same network, with multicast DNS and direct TCP
communication allowed. Guest networks and Wi-Fi client isolation can prevent
this. If using a container or sandbox, run the built binary on the host for LAN
discovery; ordinary port forwarding does not forward multicast DNS.

1. On Android, open **Files by Google → Quick Share → Receive**. Keep the receive
   screen open. Merely enabling visibility in Settings may not advertise a LAN
   receiver.
2. Select the phone in nby with ↑/↓ and press Enter.
3. Compare the four-digit PIN on both devices. Press **y** in nby only if it
   matches, and accept the transfer on the phone. File contents are held until
   both confirmations arrive. File names and sizes are sent earlier to populate
   the phone's consent prompt.
4. Check the received files on the phone. “Sent” means all payloads and the final
   disconnect frame were written successfully; this protocol path has no receipt
   proving that Android persisted the files.

For Samsung or devices without that receive screen, the public research describes
opening this URL on the phone to launch Quick Share's QR receive activity:

```text
https://quickshare.google/qrcode#key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
```

Set visibility to **Everyone** when using that receive-mode shortcut. nby currently
supports public receiver names, not hidden QR-only recipients. The shortcut is a
receive-mode workaround, not a QR-authenticated transfer. If it is unsupported by
your phone version, use the Files by Google receive screen where available.

## Controls

| Key | Action |
| --- | --- |
| ↑ / ↓ or k / j | Select receiver |
| a | Type a file path to add to the queue |
| d | Remove the last queued file |
| Enter | Send queued files to selected receiver |
| y / n | Confirm / reject the PIN |
| c or Esc | Cancel transfer |
| q or Ctrl-C | Quit |

The `a` path field takes a literal path (no shell expansion or surrounding quotes).
Directories are not recursively sent. Each transfer supports up to 1,000 files,
subject to the 64 KiB introduction-message limit. Don't modify a file during a
transfer. Size changes are detected, but same-size edits are not snapshots.

```sh
# Customize the name shown on Android
nby --name 'My laptop' photo.jpg

# Discover for 15 seconds without the TUI; prints names and IP:port endpoints
nby --discover 15

# Bypass multicast when you already know the receiver's advertised TCP port
nby --connect 192.168.1.42:45678 photo.jpg
```

The port is chosen by the phone; it is not a fixed Quick Share port. If nothing
appears during discovery, first check receive mode, network isolation, and that
UDP 5353 multicast is available. Direct connection still requires the phone to
be listening for Nearby connections.

## Scope and validation

Implemented: public mDNS discovery, P-256 UKEY2, PIN verification, AES-256-CBC /
HMAC-SHA256 SecureMessage, chunked negotiation, multi-file sending, keep-alives,
rejection handling, timeouts, cancellation, and bounded buffering. Only Wi-Fi LAN
is offered; requests to upgrade to another medium are declined.

Not implemented: BLE wake-up advertisements, Wi-Fi Direct/hotspot, hidden QR
recipients, Google contact authentication, resume, and receiving files on the
computer. Sender and receiver must explicitly accept each transfer.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

Tests cover malformed frames, bounded reassembly, invalid curve points,
authentication tampering, replay, independent Python/OpenSSL crypto fixtures,
TUI rendering, and actual loopback TCP transfers (including empty files,
fragmented negotiation, rejected PINs, remote rejection, and cancellation).
The loopback receiver shares wire/crypto primitives with the sender, so it does
not establish Android interoperability. The independent fixture generator is
`scripts/crypto_fixture.py`; running it requires Python 3 and OpenSSL, neither of
which is required to run nby.

For the remaining device acceptance test, record the phone model, Android / Play
Services version, discovery result, matching PIN, and hashes of a received text
file and a multi-chunk binary file. Also test rejection and mid-transfer cancel.

An optional independent interoperability check builds Google's Java UKEY2 peer
outside the repository and tests nby against it:

```sh
python3 scripts/check_reference.py
```

This helper currently requires Linux x86-64, Python 3, Git, JDK 11+, Cargo, and
network access to GitHub and Maven Central. It verifies matching PINs and encrypted
messages in both directions; it does not replace a real Android file-transfer test.

To check actual multicast discovery on your network independently of a phone:

```sh
cargo test --locked --test discovery_network -- --ignored
```

This advertises a temporary test receiver, checks its resolved name/address and
withdrawal, then removes the advertisement. It needs UDP multicast support and
is skipped by the ordinary offline test suite. Passing on one machine does not
prove that its Wi-Fi network forwards multicast to an Android device.
