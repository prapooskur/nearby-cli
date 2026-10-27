//! A loopback receiver exercises the actual TCP sender without an Android device.
//! This tests state transitions, not independent Android interoperability.
use nby::{
    discovery::Device,
    protocol::{
        crypto::{SessionKeys, decode_public_key, encode_public_key, random_bytes},
        payload::{Assembler, chunk},
        transport::{read_packet, write_packet},
        wire::*,
    },
    transfer::{TransferEvent, offline, parse_offline, send},
};
use p256::ecdh::EphemeralSecret;
use prost::Message;
use rand::rngs::OsRng;
use sha2::{Digest, Sha512};
use std::time::Duration;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

struct Peer {
    socket: TcpStream,
    keys: SessionKeys,
    assembler: Assembler,
}
impl Peer {
    async fn accept(listener: TcpListener) -> Self {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = parse_offline(&read_packet(&mut socket).await.unwrap()).unwrap();
        assert_eq!(request.kind, 1);
        assert_eq!(request.request.unwrap().mediums, [5]);
        let init_raw = read_packet(&mut socket).await.unwrap();
        let init_wrapper = Ukey::decode(init_raw.as_slice()).unwrap();
        assert_eq!(init_wrapper.kind, 2);
        let init = ClientInit::decode(init_wrapper.data.as_slice()).unwrap();
        assert_eq!(init.next_protocol, "AES_256_CBC-HMAC_SHA256");
        let secret = EphemeralSecret::random(&mut OsRng);
        let server_raw = Ukey {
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
        write_packet(&mut socket, &server_raw).await.unwrap();
        let finish_raw = read_packet(&mut socket).await.unwrap();
        assert_eq!(
            init.commitments[0].commitment,
            Sha512::digest(&finish_raw).to_vec()
        );
        let finish = Ukey::decode(finish_raw.as_slice()).unwrap();
        assert_eq!(finish.kind, 4);
        let finish = ClientFinish::decode(finish.data.as_slice()).unwrap();
        let public = decode_public_key(&finish.public_key).unwrap();
        let shared = secret.diffie_hellman(&public);
        let keys = SessionKeys::derive(shared.raw_secret_bytes(), &init_raw, &server_raw);
        write_packet(
            &mut socket,
            &offline(OfflineV1 {
                kind: 2,
                response: Some(ConnectionResponse {
                    status: Some(0),
                    response: Some(1),
                }),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        let response = parse_offline(&read_packet(&mut socket).await.unwrap()).unwrap();
        assert_eq!(response.kind, 2);
        Self {
            socket,
            keys,
            assembler: Assembler::default(),
        }
    }
    async fn write(&mut self, frame: OfflineV1) {
        let data = self.keys.server.seal(&offline(frame)).unwrap();
        write_packet(&mut self.socket, &data).await.unwrap();
    }
    async fn read(&mut self) -> OfflineV1 {
        loop {
            let data = read_packet(&mut self.socket).await.unwrap();
            let frame = parse_offline(&self.keys.client.open(&data).unwrap()).unwrap();
            if frame.kind == 5 {
                let k = frame.keep_alive.unwrap();
                if !k.ack {
                    self.write(OfflineV1 {
                        kind: 5,
                        keep_alive: Some(KeepAlive {
                            ack: true,
                            seq_num: k.seq_num,
                        }),
                        ..Default::default()
                    })
                    .await;
                }
            } else {
                return frame;
            }
        }
    }
    async fn share(&mut self, frame: ShareV1) {
        let data = Share {
            version: 1,
            v1: Some(frame),
        }
        .encode_to_vec();
        let len = data.len() as i64;
        let id = rand::random();
        // Exercise a fragmented negotiation payload, unlike the usual Android two-packet form.
        let split = data.len() / 2;
        self.write(chunk(id, 1, len, 0, data[..split].to_vec(), false))
            .await;
        self.write(chunk(
            id,
            1,
            len,
            split as i64,
            data[split..].to_vec(),
            false,
        ))
        .await;
        self.write(chunk(id, 1, len, len, vec![], true)).await;
    }
    async fn read_share(&mut self) -> ShareV1 {
        loop {
            let frame = self.read().await;
            assert_eq!(frame.kind, 3);
            if let Some(data) = self.assembler.push(frame.payload.unwrap()).unwrap() {
                return Share::decode(data.as_slice()).unwrap().v1.unwrap();
            }
        }
    }
    async fn negotiate(&mut self) -> Introduction {
        assert_eq!(self.read_share().await.kind, 3);
        self.share(ShareV1 {
            kind: 3,
            paired_key: Some(PairedKey {
                signed_data: random_bytes(72),
                secret_id_hash: random_bytes(6),
            }),
            ..Default::default()
        })
        .await;
        assert_eq!(self.read_share().await.paired_result.unwrap().status, 3);
        self.share(ShareV1 {
            kind: 4,
            paired_result: Some(PairedResult { status: 3 }),
            ..Default::default()
        })
        .await;
        self.read_share().await.introduction.unwrap()
    }
}

async fn scenario(accept: bool, local_accept: bool) {
    let fixture = tempfile::tempdir().unwrap();
    let bytes: Vec<u8> = (0..190_003).map(|n| (n % 251) as u8).collect();
    let path = fixture.path().join("sample.bin");
    let empty = fixture.path().join("empty.txt");
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(&empty, []).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let expected = bytes.clone();
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        let intro = peer.negotiate().await;
        assert_eq!(intro.files.len(), 2);
        assert_eq!(intro.files[0].size, expected.len() as i64);
        peer.write(OfflineV1 {
            kind: 5,
            keep_alive: Some(KeepAlive {
                ack: false,
                seq_num: 42,
            }),
            ..Default::default()
        })
        .await;
        peer.share(ShareV1 {
            kind: 2,
            response: Some(ShareResponse {
                status: if accept { 1 } else { 2 },
            }),
            ..Default::default()
        })
        .await;
        if !accept || !local_accept {
            // There must be no FILE payload before both parties consent.
            loop {
                match read_packet(&mut peer.socket).await {
                    Err(_) => break,
                    Ok(data) => {
                        let frame = parse_offline(&peer.keys.client.open(&data).unwrap()).unwrap();
                        assert_eq!(
                            frame.kind, 5,
                            "sent file content without both confirmations"
                        );
                    }
                }
            }
            return;
        }
        for (meta, expected) in intro.files.iter().zip([expected, vec![]]) {
            let mut received = Vec::new();
            loop {
                let frame = peer.read().await;
                assert_eq!(frame.kind, 3);
                let payload = frame.payload.unwrap();
                let h = payload.header.unwrap();
                let c = payload.chunk.unwrap();
                assert_eq!(h.kind, 2);
                assert_eq!(h.id, meta.payload_id);
                assert_eq!(c.offset, received.len() as i64);
                received.extend(c.body);
                if c.flags == 1 {
                    break;
                }
            }
            assert_eq!(received, expected);
        }
        assert_eq!(peer.read().await.kind, 6);
    });
    let (tx, mut rx) = mpsc::channel(64);
    let sender = tokio::spawn(send(
        Device {
            id: "test".into(),
            name: "test phone".into(),
            addresses: vec![address],
        },
        vec![path, empty],
        "test laptop".into(),
        tx,
        CancellationToken::new(),
    ));
    let mut finished = false;
    while let Some(event) = rx.recv().await {
        match event {
            TransferEvent::Verify { pin, reply } => {
                assert_eq!(pin.len(), 4);
                let _ = reply.send(local_accept);
            }
            TransferEvent::Sent => {
                assert!(accept && local_accept);
                finished = true;
            }
            TransferEvent::Failed(reason) => {
                assert!(!accept || !local_accept, "{reason}");
                finished = true;
            }
            _ => {}
        }
    }
    assert!(finished);
    sender.await.unwrap();
    peer.await.unwrap();
}
#[tokio::test]
async fn transfers_multiple_files_including_empty_file() {
    timeout(Duration::from_secs(15), scenario(true, true))
        .await
        .unwrap();
}
#[tokio::test]
async fn remote_rejection_prevents_file_transmission() {
    timeout(Duration::from_secs(15), scenario(false, true))
        .await
        .unwrap();
}
#[tokio::test]
async fn pin_rejection_prevents_file_transmission() {
    timeout(Duration::from_secs(15), scenario(true, false))
        .await
        .unwrap();
}
#[tokio::test]
async fn cancellation_interrupts_stalled_handshake() {
    let fixture = tempfile::NamedTempFile::new().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let device = Device {
        id: "test".into(),
        name: "test".into(),
        addresses: vec![listener.local_addr().unwrap()],
    };
    let (tx, mut rx) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(send(
        device,
        vec![fixture.path().into()],
        "test".into(),
        tx,
        cancel.clone(),
    ));
    let (_socket, _) = listener.accept().await.unwrap();
    cancel.cancel();
    timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    let mut failed = false;
    while let Some(event) = rx.recv().await {
        if let TransferEvent::Failed(reason) = event {
            assert!(reason.contains("cancelled"));
            failed = true;
        }
    }
    assert!(failed);
}
