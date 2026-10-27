# Protocol implementation notes

The Nearby Share / Quick Share Wi-Fi LAN sender is implemented here. No Nearby,
UKEY2, rquickshare, or NearDrop implementation is linked or vendored. Dependencies
provide general cryptography, protobuf encoding, DNS discovery, and UI primitives.
The wire subset is handwritten in Rust; unknown protobuf fields remain extensible.

Public research consulted:

- https://github.com/grishka/NearDrop/blob/master/PROTOCOL.md — discovery,
  transport framing, payloads, sharing negotiation and key derivation.
- https://github.com/google/ukey2/blob/master/README.md — handshake and commitment.
- https://github.com/google/ukey2/blob/master/src/main/java/com/google/security/cryptauth/lib/securegcm/Ukey2Handshake.java
  — implementation details where the prose differs from deployed behavior.
- https://github.com/grishka/NearDrop/tree/master/NearbyShare/ProtobufSource
  — published Chromium wire field numbers and enum values.
- Chromium `nearby_sharing_service_impl.cc`, revision
  `9468ba955b5794fdfaa7301fce4fb70940830c88` — four-digit verification code.

Key details: TCP messages have a four-byte big-endian length prefix. UKEY2 commits
with SHA-512 to the entire encoded ClientFinish (excluding TCP length). P-256
coordinates use signed, big-endian positive integers. The shared ECDH value is
SHA-256 hashed before HKDF-SHA256; the handshake transcript excludes TCP prefixes.
Directional keys use the D2D and SecureMessage salt hashes. Secure messages are
HMAC authenticated before AES-CBC decryption, and sequence numbers start at one.

LAN-only: both devices must be on the same reachable network. Android must enter
Quick Share receive mode. BLE wake-up, Wi-Fi Direct, Google contacts, and receiving
files on the computer are outside the current sender implementation.

## External reference check

`scripts/check_reference.py` builds Google's Java UKEY2 implementation at revision
`10fc737aa901e873a3367e7e26b88eb01cd55d69` in a temporary directory. It downloads
pinned, SHA-256 checked test dependencies from Maven Central and removes the
reference build afterward. Nothing from that build is copied into or linked to
nby. `tests/reference/Ukey2Peer.java` is only an adapter to the reference API.

The Rust initiator and Google responder perform 16 fresh P-256 handshakes, compare
four-digit PINs, then exchange four encrypted echoes per session (1, 15, 65,536,
and 190,003 bytes). Both encryption directions and incrementing sequence numbers
are exercised. This passed on 2026-10-27. The ordinary tests skip this optional
check so building nby does not require Java or reference-source downloads.

This verifies UKEY2 and SecureMessage interoperability, not Android's discovery,
Nearby Connections policy, sharing consent, or file persistence. A physical
Android acceptance test is still required.
