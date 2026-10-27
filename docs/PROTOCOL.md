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
