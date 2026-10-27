#!/usr/bin/env python3
"""Independent SecureMessage fixture generator: Python stdlib + OpenSSL CLI.

The Rust test consumes the committed output; Python/OpenSSL are not required to
build or run nby. Fixed values are exclusively test keys, never session keys.
"""
import hashlib
import hmac
import pathlib
import subprocess


def hkdf(ikm, salt, info):
    prk = hmac.digest(salt, ikm, 'sha256')
    return hmac.digest(prk, info + b'\x01', 'sha256')


def integer(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def blob(tag, value):
    return integer(tag * 8 + 2) + integer(len(value)) + value


def number(tag, value):
    return integer(tag * 8) + integer(value)


# Synthetic, fixed transcript bytes test KDF inputs exactly, independently of
# the protobuf handshake builder. The ECDH output is a fixed 32-byte test value.
ecdh = bytes(range(1, 33))
transcript = b'client-init-test' + b'server-init-test'
shared = hashlib.sha256(ecdh).digest()
auth = hkdf(shared, b'UKEY2 v1 auth', transcript)
master = hkdf(shared, b'UKEY2 v1 next', transcript)
client = hkdf(master, hashlib.sha256(b'D2D').digest(), b'client')
salt = hashlib.sha256(b'SecureMessage').digest()
enc = hkdf(client, salt, b'ENC:2')
sig = hkdf(client, salt, b'SIG:1')
iv = bytes(range(16))
offline = number(1, 1) + blob(2, number(1, 5) + blob(6, number(1, 1)))
plain = blob(1, offline) + number(2, 1)
encrypted = subprocess.run(
    ['openssl', 'enc', '-aes-256-cbc', '-K', enc.hex(), '-iv', iv.hex()],
    input=plain, stdout=subprocess.PIPE, check=True,
).stdout
header = number(1, 1) + number(2, 2) + blob(5, iv) + blob(6, number(1, 13) + number(2, 1))
hb = blob(1, header) + blob(2, encrypted)
secure = blob(1, hb) + blob(2, hmac.digest(sig, hb, 'sha256'))
# Java/C++ signed remainder (Python's % differs for negative values).
hash_value, multiplier = 0, 1
for byte in auth:
    value = hash_value + (byte if byte < 128 else byte - 256) * multiplier
    hash_value = (abs(value) % 9973) * (-1 if value < 0 else 1)
    multiplier = multiplier * 31 % 9973
fixture = pathlib.Path(__file__).resolve().parents[1] / 'tests' / 'fixtures' / 'secure_message.txt'
fixture.write_text(f'{abs(hash_value):04d}\n{offline.hex()}\n{secure.hex()}\n')
print(f'Wrote {fixture}')
