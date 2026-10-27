use crate::{
    discovery::{Device, endpoint_info},
    protocol::{
        crypto::{ClientHandshake, Direction, random_bytes},
        payload::{Assembler, chunk},
        transport::{read_packet, write_packet},
        wire::*,
    },
};
use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use rand::{Rng, distributions::Alphanumeric};
use std::{collections::VecDeque, path::PathBuf, time::Duration};
use tokio::{
    fs::File,
    io::AsyncReadExt,
    net::{TcpStream, tcp::OwnedWriteHalf},
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub enum TransferEvent {
    Status(String),
    Verify {
        pin: String,
        reply: oneshot::Sender<bool>,
    },
    Progress {
        sent: u64,
        total: u64,
    },
    Sent,
    Failed(String),
}
struct Attachment {
    file: File,
    meta: FileMetadata,
}

/// Cancellation drops the connection and all open files, including during a blocked write.
pub async fn send(
    device: Device,
    paths: Vec<PathBuf>,
    name: String,
    events: mpsc::Sender<TransferEvent>,
    cancel: CancellationToken,
) {
    let result = tokio::select! {
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Transfer cancelled")),
        result = run(device, paths, name, &events) => result,
    };
    let event = match result {
        Ok(()) => TransferEvent::Sent,
        Err(e) => TransferEvent::Failed(format!("{e:#}")),
    };
    let _ = events.send(event).await;
}
async fn status(events: &mpsc::Sender<TransferEvent>, text: &str) {
    let _ = events.send(TransferEvent::Status(text.into())).await;
}
async fn run(
    device: Device,
    paths: Vec<PathBuf>,
    name: String,
    events: &mpsc::Sender<TransferEvent>,
) -> Result<()> {
    ensure!(
        !paths.is_empty() && paths.len() <= 1000,
        "select between 1 and 1000 files"
    );
    let info = endpoint_info(&name)?;
    let mut attachments = Vec::new();
    let mut total = 0u64;
    for path in paths {
        let file = File::open(&path)
            .await
            .with_context(|| format!("open {}", path.display()))?;
        let stat = file.metadata().await?;
        ensure!(stat.is_file(), "{} is not a regular file", path.display());
        let size = i64::try_from(stat.len()).context("file too large")?;
        total = total
            .checked_add(stat.len())
            .context("total size overflow")?;
        let raw_name = path
            .file_name()
            .context("missing filename")?
            .to_str()
            .context("filename is not UTF-8")?;
        let filename: String = raw_name
            .chars()
            .map(|c| {
                if c.is_control() || "/\\?%*:|\"<>=;".contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let mime = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string();
        let kind = if mime.starts_with("image/") {
            1
        } else if mime.starts_with("video/") {
            2
        } else if mime.starts_with("audio/") {
            4
        } else {
            5
        };
        let id = rand::random::<i64>();
        attachments.push(Attachment {
            file,
            meta: FileMetadata {
                name: filename,
                kind,
                payload_id: id,
                size,
                mime_type: mime,
                id,
            },
        });
    }
    status(events, "Connecting…").await;
    let mut stream = None;
    let mut last_error = String::from("no advertised addresses");
    for address in device.addresses {
        match timeout(Duration::from_secs(5), TcpStream::connect(address)).await {
            Ok(Ok(socket)) => {
                stream = Some(socket);
                break;
            }
            result => last_error = format!("{address}: {result:?}"),
        }
    }
    let mut socket = stream.with_context(|| format!("Could not connect: {last_error}"))?;
    socket.set_nodelay(true)?;
    let endpoint_id: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(4)
        .map(char::from)
        .collect();
    let request = OfflineV1 {
        kind: 1,
        request: Some(ConnectionRequest {
            endpoint_id,
            endpoint_name: name,
            nonce: rand::random(),
            mediums: vec![5],
            endpoint_info: info,
            keep_alive_interval_millis: 10_000,
            keep_alive_timeout_millis: 30_000,
        }),
        ..Default::default()
    };
    write_packet(&mut socket, &offline(request)).await?;
    status(events, "Establishing encrypted connection…").await;
    let handshake = ClientHandshake::new();
    write_packet(&mut socket, &handshake.init).await?;
    let server = timeout(Duration::from_secs(15), read_packet(&mut socket))
        .await
        .context("UKEY2 timed out")??;
    let keys = handshake.complete(&server)?;
    write_packet(&mut socket, &handshake.finish).await?;
    let response = timeout(Duration::from_secs(15), read_packet(&mut socket))
        .await
        .context("connection response timed out")??;
    let response = parse_offline(&response)?;
    ensure!(response.kind == 2, "expected connection response");
    let response = response.response.context("missing connection response")?;
    ensure!(
        response.response == Some(1) || (response.response.is_none() && response.status == Some(0)),
        "peer rejected connection"
    );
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
    .await?;
    let pin = keys.pin;
    let mut channel = Channel::new(socket, keys.client, keys.server);
    channel
        .share(ShareV1 {
            kind: 3,
            paired_key: Some(PairedKey {
                signed_data: random_bytes(72),
                secret_id_hash: random_bytes(6),
            }),
            ..Default::default()
        })
        .await?;
    let peer = channel.expect_share(3, Duration::from_secs(15)).await?;
    ensure!(peer.paired_key.is_some(), "missing paired-key frame");
    channel
        .share(ShareV1 {
            kind: 4,
            paired_result: Some(PairedResult { status: 3 }),
            ..Default::default()
        })
        .await?;
    let peer = channel.expect_share(4, Duration::from_secs(15)).await?;
    let result = peer.paired_result.context("missing paired-key result")?;
    ensure!(
        result.status == 1 || result.status == 3,
        "peer authentication failed"
    );
    channel
        .share(ShareV1 {
            kind: 1,
            introduction: Some(Introduction {
                files: attachments.iter().map(|a| a.meta.clone()).collect(),
                start_transfer: true,
            }),
            ..Default::default()
        })
        .await?;
    let (reply, mut confirmation) = oneshot::channel();
    events
        .send(TransferEvent::Verify { pin, reply })
        .await
        .context("UI closed")?;
    status(events, "Compare the PIN, then accept on both devices").await;
    let deadline = Instant::now() + Duration::from_secs(120);
    let (mut local_accepted, mut remote_accepted) = (false, false);
    while !local_accepted || !remote_accepted {
        if !local_accepted {
            match confirmation.try_recv() {
                Ok(true) => local_accepted = true,
                Ok(false) | Err(oneshot::error::TryRecvError::Closed) => {
                    bail!("PIN was not confirmed")
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(frame) = channel.shares.pop_front() {
            ensure!(
                !remote_accepted && frame.kind == 2,
                "unexpected transfer response"
            );
            let response = frame.response.context("missing transfer response")?;
            match response.status {
                1 => remote_accepted = true,
                2 => bail!("Phone declined the transfer"),
                3 => bail!("Phone has insufficient storage"),
                4 => bail!("Phone does not support these attachments"),
                5 => bail!("Phone acceptance timed out"),
                other => bail!("Phone returned status {other}"),
            }
        }
        if !local_accepted || !remote_accepted {
            channel.pump_once(deadline).await?;
        }
    }

    status(events, "Sending files…").await;
    let mut sent = 0u64;
    let mut last_progress = Instant::now() - Duration::from_secs(1);
    for attachment in &mut attachments {
        let mut offset = 0i64;
        let mut buffer = vec![0; 64 * 1024];
        while offset < attachment.meta.size {
            channel.drain().await?;
            let remaining = (attachment.meta.size - offset).min(buffer.len() as i64) as usize;
            let count = attachment.file.read(&mut buffer[..remaining]).await?;
            ensure!(
                count != 0,
                "file shrank during transfer: {}",
                attachment.meta.name
            );
            channel
                .send(chunk(
                    attachment.meta.payload_id,
                    2,
                    attachment.meta.size,
                    offset,
                    buffer[..count].to_vec(),
                    false,
                ))
                .await?;
            offset += count as i64;
            sent += count as u64;
            if last_progress.elapsed() >= Duration::from_millis(100) {
                let _ = events.try_send(TransferEvent::Progress { sent, total });
                last_progress = Instant::now();
            }
        }
        ensure!(
            attachment.file.metadata().await?.len() == attachment.meta.size as u64,
            "file size changed during transfer"
        );
        channel
            .send(chunk(
                attachment.meta.payload_id,
                2,
                attachment.meta.size,
                offset,
                vec![],
                true,
            ))
            .await?;
    }
    channel.drain().await?;
    // Legacy Nearby Share has no application-level persisted-file receipt. Ordered TCP
    // delivers the file chunks before this final disconnection frame.
    channel
        .send(OfflineV1 {
            kind: 6,
            disconnection: Some(Disconnect::default()),
            ..Default::default()
        })
        .await?;
    let _ = events
        .send(TransferEvent::Progress { sent: total, total })
        .await;
    Ok(())
}
pub fn offline(v1: OfflineV1) -> Vec<u8> {
    Offline {
        version: 1,
        v1: Some(v1),
    }
    .encode_to_vec()
}
pub fn parse_offline(bytes: &[u8]) -> Result<OfflineV1> {
    let frame = Offline::decode(bytes)?;
    ensure!(frame.version == 1, "unsupported OfflineFrame version");
    frame.v1.context("missing OfflineFrame v1")
}
struct Channel {
    writer: OwnedWriteHalf,
    send_key: Direction,
    incoming: mpsc::Receiver<Result<OfflineV1>>,
    reader: tokio::task::JoinHandle<()>,
    assembler: Assembler,
    shares: VecDeque<ShareV1>,
    last_keep_alive: Instant,
    last_received: Instant,
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
impl Channel {
    fn new(socket: TcpStream, send_key: Direction, mut receive_key: Direction) -> Self {
        let (mut reader, writer) = socket.into_split();
        let (tx, incoming) = mpsc::channel(16);
        // Dedicated reader preserves partial TCP packets when UI/timer futures are cancelled.
        let reader = tokio::spawn(async move {
            loop {
                let result = async {
                    let packet = read_packet(&mut reader).await?;
                    parse_offline(&receive_key.open(&packet)?)
                }
                .await;
                let failed = result.is_err();
                if tx.send(result).await.is_err() || failed {
                    break;
                }
            }
        });
        Self {
            writer,
            send_key,
            incoming,
            reader,
            assembler: Assembler::default(),
            shares: VecDeque::new(),
            last_keep_alive: Instant::now(),
            last_received: Instant::now(),
        }
    }
    async fn send(&mut self, frame: OfflineV1) -> Result<()> {
        write_packet(&mut self.writer, &self.send_key.seal(&offline(frame))?).await?;
        Ok(())
    }
    async fn share(&mut self, v1: ShareV1) -> Result<()> {
        let data = Share {
            version: 1,
            v1: Some(v1),
        }
        .encode_to_vec();
        ensure!(
            data.len() <= 65536,
            "introduction exceeds negotiation payload limit"
        );
        let (id, len) = (rand::random(), data.len() as i64);
        self.send(chunk(id, 1, len, 0, data, false)).await?;
        self.send(chunk(id, 1, len, len, vec![], true)).await
    }
    async fn handle(&mut self, frame: OfflineV1) -> Result<()> {
        self.last_received = Instant::now();
        match frame.kind {
            3 => {
                let p = frame.payload.context("missing payload")?;
                match p.packet_type {
                    1 => {
                        if let Some(bytes) = self.assembler.push(p)? {
                            let share = Share::decode(bytes.as_slice())?;
                            ensure!(share.version == 1, "unsupported share version");
                            let v1 = share.v1.context("missing sharing frame")?;
                            ensure!(v1.kind != 6, "Phone cancelled the transfer");
                            ensure!(self.shares.len() < 8, "too many sharing messages");
                            self.shares.push_back(v1);
                        }
                    }
                    2 => {
                        let c = p.control.context("missing payload control")?;
                        ensure!(
                            c.event == 3,
                            "Phone cancelled or failed payload (event {})",
                            c.event
                        );
                    }
                    3 => {} // transport receipt, not a persisted-file receipt
                    _ => bail!("unsupported payload packet type"),
                }
            }
            5 => {
                let keep = frame.keep_alive.context("missing keep-alive")?;
                if !keep.ack {
                    self.send(OfflineV1 {
                        kind: 5,
                        keep_alive: Some(KeepAlive {
                            ack: true,
                            seq_num: keep.seq_num,
                        }),
                        ..Default::default()
                    })
                    .await?;
                }
            }
            4 => {
                // Remain on the established Wi-Fi LAN connection.
                let upgrade = frame.upgrade.context("missing bandwidth negotiation")?;
                if upgrade.event == 1 {
                    self.send(OfflineV1 {
                        kind: 4,
                        upgrade: Some(Upgrade {
                            event: 5,
                            path: upgrade.path,
                        }),
                        ..Default::default()
                    })
                    .await?;
                }
            }
            6 => bail!("Phone disconnected"),
            _ => bail!("unexpected connection frame {}", frame.kind),
        }
        Ok(())
    }
    async fn keep_alive(&mut self) -> Result<()> {
        ensure!(
            self.last_received.elapsed() < Duration::from_secs(30),
            "Phone stopped responding"
        );
        if self.last_keep_alive.elapsed() >= Duration::from_secs(8) {
            self.send(OfflineV1 {
                kind: 5,
                keep_alive: Some(KeepAlive::default()),
                ..Default::default()
            })
            .await?;
            self.last_keep_alive = Instant::now();
        }
        Ok(())
    }
    async fn pump_once(&mut self, deadline: Instant) -> Result<()> {
        ensure!(Instant::now() < deadline, "Transfer acceptance timed out");
        tokio::select! {
            result = self.incoming.recv() => self.handle(result.context("connection reader stopped")??).await?,
            _ = tokio::time::sleep(Duration::from_secs(1)) => self.keep_alive().await?,
        }
        Ok(())
    }
    async fn next_share(&mut self, deadline: Instant) -> Result<ShareV1> {
        loop {
            if let Some(frame) = self.shares.pop_front() {
                return Ok(frame);
            }
            self.pump_once(deadline).await?;
        }
    }
    async fn expect_share(&mut self, kind: i32, wait: Duration) -> Result<ShareV1> {
        let frame = self.next_share(Instant::now() + wait).await?;
        ensure!(
            frame.kind == kind,
            "expected sharing frame {kind}, got {}",
            frame.kind
        );
        Ok(frame)
    }
    async fn drain(&mut self) -> Result<()> {
        while let Ok(frame) = self.incoming.try_recv() {
            self.handle(frame?).await?;
        }
        ensure!(
            self.shares.is_empty(),
            "unexpected sharing message during transfer"
        );
        self.keep_alive().await
    }
}
