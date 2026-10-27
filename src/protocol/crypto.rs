//! UKEY2 and SecureMessage, implemented from the public protocol references.
use super::wire::*;
use anyhow::{Context, Result, ensure};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::{
    PublicKey as P256PublicKey, ecdh::EphemeralSecret, elliptic_curve::sec1::ToEncodedPoint,
};
use prost::Message;
use rand::{RngCore, rngs::OsRng};
use sha2::{Digest, Sha256, Sha512};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0; n];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn hkdf(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut key)
        .expect("32-byte HKDF output");
    key
}

fn signed_coordinate(bytes: &[u8]) -> Vec<u8> {
    let start = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len() - 1);
    let mut out = bytes[start..].to_vec();
    if out[0] & 128 != 0 {
        out.insert(0, 0);
    }
    out
}

pub fn encode_public_key(key: &P256PublicKey) -> Vec<u8> {
    let point = key.to_encoded_point(false);
    PublicKey {
        kind: 1,
        ec: Some(EcPoint {
            x: signed_coordinate(point.x().unwrap()),
            y: signed_coordinate(point.y().unwrap()),
        }),
    }
    .encode_to_vec()
}

pub fn decode_public_key(bytes: &[u8]) -> Result<P256PublicKey> {
    let key = PublicKey::decode(bytes)?;
    ensure!(key.kind == 1, "peer public key is not P-256");
    let point = key.ec.context("missing P-256 point")?;
    let mut sec1 = [0u8; 65];
    sec1[0] = 4;
    for (coord, target) in [&point.x, &point.y]
        .into_iter()
        .zip(sec1[1..].chunks_mut(32))
    {
        ensure!(
            !coord.is_empty() && coord.len() <= 33 && coord[0] & 128 == 0,
            "invalid signed P-256 coordinate"
        );
        let unsigned = if coord.len() == 33 {
            ensure!(coord[0] == 0, "oversize coordinate");
            &coord[1..]
        } else {
            coord.as_slice()
        };
        target[32 - unsigned.len()..].copy_from_slice(unsigned);
    }
    P256PublicKey::from_sec1_bytes(&sec1).context("P-256 point is not on the curve")
}

pub struct ClientHandshake {
    secret: EphemeralSecret,
    pub init: Vec<u8>,
    pub finish: Vec<u8>,
}
impl Default for ClientHandshake {
    fn default() -> Self {
        Self::new()
    }
}
impl ClientHandshake {
    pub fn new() -> Self {
        let secret = EphemeralSecret::random(&mut OsRng);
        let finish = Ukey {
            kind: 4,
            data: ClientFinish {
                public_key: encode_public_key(&secret.public_key()),
            }
            .encode_to_vec(),
        }
        .encode_to_vec();
        let init = Ukey {
            kind: 2,
            data: ClientInit {
                version: 1,
                random: random_bytes(32),
                commitments: vec![Commitment {
                    cipher: 100,
                    commitment: Sha512::digest(&finish).to_vec(),
                }],
                next_protocol: "AES_256_CBC-HMAC_SHA256".into(),
            }
            .encode_to_vec(),
        }
        .encode_to_vec();
        Self {
            secret,
            init,
            finish,
        }
    }
    pub fn complete(&self, server_raw: &[u8]) -> Result<SessionKeys> {
        let wrapper = Ukey::decode(server_raw)?;
        ensure!(
            wrapper.kind == 3,
            "expected UKEY2 ServerInit, got {}",
            wrapper.kind
        );
        let server = ServerInit::decode(wrapper.data.as_slice())?;
        ensure!(
            server.version == 1 && server.random.len() == 32 && server.cipher == 100,
            "unsupported or malformed UKEY2 ServerInit"
        );
        let public = decode_public_key(&server.public_key)?;
        let shared = self.secret.diffie_hellman(&public);
        Ok(SessionKeys::derive(
            shared.raw_secret_bytes().as_slice(),
            &self.init,
            server_raw,
        ))
    }
}

pub struct SessionKeys {
    pub client: Direction,
    pub server: Direction,
    pub pin: String,
}
impl SessionKeys {
    pub fn derive(ecdh: &[u8], client_init: &[u8], server_init: &[u8]) -> Self {
        let shared = Zeroizing::new(Sha256::digest(ecdh).to_vec());
        let transcript = [client_init, server_init].concat();
        let auth = Zeroizing::new(hkdf(&shared, b"UKEY2 v1 auth", &transcript));
        let next = Zeroizing::new(hkdf(&shared, b"UKEY2 v1 next", &transcript));
        let salt = Sha256::digest(b"D2D");
        let client = Zeroizing::new(hkdf(next.as_ref(), &salt, b"client"));
        let server = Zeroizing::new(hkdf(next.as_ref(), &salt, b"server"));
        Self {
            client: Direction::new(client.as_ref()),
            server: Direction::new(server.as_ref()),
            pin: pin(auth.as_ref()),
        }
    }
}
pub fn pin(auth: &[u8]) -> String {
    let (mut hash, mut multiplier) = (0i32, 1i32);
    for &byte in auth {
        hash = (hash + i32::from(byte as i8) * multiplier) % 9973;
        multiplier = (multiplier * 31) % 9973;
    }
    format!("{:04}", hash.abs())
}

#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Direction {
    enc: [u8; 32],
    sig: [u8; 32],
    sequence: i32,
}
impl Direction {
    fn new(key: &[u8]) -> Self {
        let salt = Sha256::digest(b"SecureMessage");
        Self {
            enc: hkdf(key, &salt, b"ENC:2"),
            sig: hkdf(key, &salt, b"SIG:1"),
            sequence: 0,
        }
    }
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        let sequence = self.sequence.checked_add(1).context("sequence exhausted")?;
        let plain = D2D {
            message: message.to_vec(),
            sequence,
        }
        .encode_to_vec();
        let iv = random_bytes(16);
        let body = cbc::Encryptor::<aes::Aes256>::new_from_slices(&self.enc, &iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let header_and_body = HeaderAndBody {
            header: Some(Header {
                signature_scheme: 1,
                encryption_scheme: 2,
                iv,
                public_metadata: GcmMetadata {
                    kind: 13,
                    version: 1,
                }
                .encode_to_vec(),
                ..Default::default()
            }),
            body,
        }
        .encode_to_vec();
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.sig).unwrap();
        mac.update(&header_and_body);
        let signature = mac.finalize().into_bytes().to_vec();
        self.sequence = sequence;
        Ok(SecureMessage {
            header_and_body,
            signature,
        }
        .encode_to_vec())
    }
    pub fn open(&mut self, bytes: &[u8]) -> Result<Vec<u8>> {
        let secure = SecureMessage::decode(bytes)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.sig).unwrap();
        mac.update(&secure.header_and_body);
        mac.verify_slice(&secure.signature)
            .map_err(|_| anyhow::anyhow!("message authentication failed"))?;
        let hb = HeaderAndBody::decode(secure.header_and_body.as_slice())?;
        let header = hb.header.context("missing secure header")?;
        ensure!(
            header.signature_scheme == 1
                && header.encryption_scheme == 2
                && header.iv.len() == 16
                && header.associated_data_length == 0
                && header.verification_key_id.is_empty()
                && header.decryption_key_id.is_empty(),
            "unsupported secure header"
        );
        let metadata = GcmMetadata::decode(header.public_metadata.as_slice())?;
        ensure!(
            metadata.kind == 13 && metadata.version == 1,
            "unsupported secure metadata"
        );
        let plain = cbc::Decryptor::<aes::Aes256>::new_from_slices(&self.enc, &header.iv)
            .unwrap()
            .decrypt_padded_vec_mut::<Pkcs7>(&hb.body)
            .map_err(|_| anyhow::anyhow!("invalid encrypted body"))?;
        let d2d = D2D::decode(plain.as_slice())?;
        ensure!(
            Some(d2d.sequence) == self.sequence.checked_add(1),
            "replayed or out-of-order secure message"
        );
        self.sequence = d2d.sequence;
        Ok(d2d.message)
    }
}

/// Responder half of UKEY2. The committed ClientFinish is checked before ECDH.
pub struct ServerHandshake {
    secret: EphemeralSecret,
    client_init: Vec<u8>,
    commitment: Vec<u8>,
    pub init: Vec<u8>,
}
impl ServerHandshake {
    pub fn new(client_raw: &[u8]) -> Result<Self> {
        let wrapper = Ukey::decode(client_raw)?;
        ensure!(wrapper.kind == 2, "expected UKEY2 ClientInit");
        let client = ClientInit::decode(wrapper.data.as_slice())?;
        ensure!(
            client.version == 1 && client.random.len() == 32,
            "invalid UKEY2 version/random"
        );
        ensure!(
            client.next_protocol == "AES_256_CBC-HMAC_SHA256",
            "unsupported next protocol"
        );
        let mut ciphers = std::collections::HashSet::new();
        ensure!(
            client.commitments.iter().all(|c| ciphers.insert(c.cipher)),
            "duplicate handshake cipher"
        );
        let commitment = client
            .commitments
            .iter()
            .find(|c| c.cipher == 100)
            .context("P-256 cipher not offered")?
            .commitment
            .clone();
        ensure!(commitment.len() == 64, "invalid commitment length");
        let secret = EphemeralSecret::random(&mut OsRng);
        let init = Ukey {
            kind: 3,
            data: ServerInit {
                version: 1,
                random: random_bytes(32),
                cipher: 100,
                public_key: encode_public_key(&secret.public_key()),
            }
            .encode_to_vec(),
        }
        .encode_to_vec();
        Ok(Self {
            secret,
            client_init: client_raw.to_vec(),
            commitment,
            init,
        })
    }
    pub fn complete(self, finish_raw: &[u8]) -> Result<SessionKeys> {
        ensure!(
            Sha512::digest(finish_raw).as_slice() == self.commitment,
            "UKEY2 commitment mismatch"
        );
        let wrapper = Ukey::decode(finish_raw)?;
        ensure!(wrapper.kind == 4, "expected UKEY2 ClientFinish");
        let finish = ClientFinish::decode(wrapper.data.as_slice())?;
        let public = decode_public_key(&finish.public_key)?;
        let shared = self.secret.diffie_hellman(&public);
        Ok(SessionKeys::derive(
            shared.raw_secret_bytes().as_slice(),
            &self.client_init,
            &self.init,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responder_rejects_changed_commitment_and_duplicate_ciphers() {
        let client = ClientHandshake::new();
        let server = ServerHandshake::new(&client.init).unwrap();
        let mut changed = client.finish.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(
            server
                .complete(&changed)
                .err()
                .unwrap()
                .to_string()
                .contains("commitment")
        );
        let mut wrapper = Ukey::decode(client.init.as_slice()).unwrap();
        let mut init = ClientInit::decode(wrapper.data.as_slice()).unwrap();
        init.commitments.push(init.commitments[0].clone());
        wrapper.data = init.encode_to_vec();
        assert!(ServerHandshake::new(&wrapper.encode_to_vec()).is_err());
    }
    #[test]
    fn matches_independent_python_openssl_fixture() {
        let lines: Vec<_> = include_str!("../../tests/fixtures/secure_message.txt")
            .lines()
            .collect();
        let ecdh: Vec<u8> = (1..=32).collect();
        let mut keys = SessionKeys::derive(&ecdh, b"client-init-test", b"server-init-test");
        assert_eq!(keys.pin, lines[0]);
        assert_eq!(
            keys.client.open(&hex::decode(lines[2]).unwrap()).unwrap(),
            hex::decode(lines[1]).unwrap()
        );
        assert!(keys.server.open(&hex::decode(lines[2]).unwrap()).is_err());
    }
    #[test]
    fn authenticated_channel_rejects_tampering_and_replay() {
        let mut sender = Direction::new(&[42; 32]);
        let mut receiver = Direction::new(&[42; 32]);
        let bytes = sender.seal(b"payload").unwrap();
        let mut corrupt = bytes.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        assert!(receiver.open(&corrupt).is_err());
        assert_eq!(receiver.open(&bytes).unwrap(), b"payload");
        assert!(receiver.open(&bytes).is_err());
        assert_eq!(
            receiver.open(&sender.seal(b"next").unwrap()).unwrap(),
            b"next"
        );
    }
    #[test]
    fn public_key_encoding_and_invalid_points() {
        for _ in 0..64 {
            let secret = EphemeralSecret::random(&mut OsRng);
            assert_eq!(
                decode_public_key(&encode_public_key(&secret.public_key())).unwrap(),
                secret.public_key()
            );
        }
        assert!(
            decode_public_key(
                &PublicKey {
                    kind: 1,
                    ec: Some(EcPoint {
                        x: vec![0; 32],
                        y: vec![0; 32]
                    })
                }
                .encode_to_vec()
            )
            .is_err()
        );
    }
}
