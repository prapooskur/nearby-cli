use super::{
    crypto::Direction,
    payload::{Assembler, chunk},
    transport::{read_packet, write_packet},
    wire::*,
};
use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use std::{collections::VecDeque, time::Duration};
use tokio::{
    net::{TcpStream, tcp::OwnedWriteHalf},
    sync::mpsc,
    time::Instant,
};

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
pub(crate) struct Channel {
    writer: OwnedWriteHalf,
    send_key: Direction,
    incoming: mpsc::Receiver<Result<OfflineV1>>,
    reader: tokio::task::JoinHandle<()>,
    assembler: Assembler,
    pub(crate) shares: VecDeque<ShareV1>,
    files: VecDeque<Payload>,
    receive_files: bool,
    last_keep_alive: Instant,
    last_received: Instant,
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
impl Channel {
    pub(crate) fn new(socket: TcpStream, send_key: Direction, mut receive_key: Direction) -> Self {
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
            files: VecDeque::new(),
            receive_files: false,
            last_keep_alive: Instant::now(),
            last_received: Instant::now(),
        }
    }
    pub(crate) async fn send(&mut self, frame: OfflineV1) -> Result<()> {
        write_packet(&mut self.writer, &self.send_key.seal(&offline(frame))?).await?;
        Ok(())
    }
    pub(crate) async fn share(&mut self, v1: ShareV1) -> Result<()> {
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
                    1 if p.header.as_ref().is_some_and(|h| h.kind == 2) => {
                        ensure!(self.receive_files, "file payload arrived before acceptance");
                        ensure!(self.files.len() < 8, "too many buffered file payloads");
                        self.files.push_back(p);
                    }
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
    pub(crate) async fn pump_once(&mut self, deadline: Instant) -> Result<()> {
        ensure!(Instant::now() < deadline, "Protocol response timed out");
        // Check before polling: continuous incoming chunks must not starve this timer.
        self.keep_alive().await?;
        tokio::select! {
            result = self.incoming.recv() => self.handle(result.context("connection reader stopped")??).await?,
            _ = tokio::time::sleep(Duration::from_secs(1)) => self.keep_alive().await?,
        }
        Ok(())
    }
    pub(crate) async fn next_share(&mut self, deadline: Instant) -> Result<ShareV1> {
        loop {
            if let Some(frame) = self.shares.pop_front() {
                return Ok(frame);
            }
            self.pump_once(deadline).await?;
        }
    }
    pub(crate) async fn expect_share(&mut self, kind: i32, wait: Duration) -> Result<ShareV1> {
        let frame = self.next_share(Instant::now() + wait).await?;
        ensure!(
            frame.kind == kind,
            "expected sharing frame {kind}, got {}",
            frame.kind
        );
        Ok(frame)
    }
    pub(crate) fn enable_files(&mut self) {
        self.receive_files = true;
    }
    pub(crate) async fn next_file(&mut self) -> Result<Payload> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.keep_alive().await?;
            ensure!(
                self.shares.is_empty(),
                "unexpected sharing message during receive"
            );
            if let Some(file) = self.files.pop_front() {
                return Ok(file);
            }
            self.pump_once(deadline).await?;
        }
    }
    /// A receiver may disconnect as soon as the last file is complete (NearDrop
    /// does this). Only the final send phase treats that as normal completion.
    pub(crate) async fn finish_sending(&mut self) -> Result<()> {
        while let Ok(frame) = self.incoming.try_recv() {
            let frame = frame?;
            if frame.kind == 6 {
                return Ok(());
            }
            self.handle(frame).await?;
        }
        ensure!(
            self.shares.is_empty(),
            "unexpected sharing message at completion"
        );
        let result = self
            .send(OfflineV1 {
                kind: 6,
                disconnection: Some(Disconnect::default()),
                ..Default::default()
            })
            .await;
        if result.is_err() {
            // The peer's ordered disconnect may have raced our final write.
            if let Ok(Some(Ok(frame))) =
                tokio::time::timeout(Duration::from_secs(1), self.incoming.recv()).await
                && frame.kind == 6
            {
                return Ok(());
            }
        }
        result
    }
    pub(crate) async fn drain(&mut self) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::crypto::SessionKeys;
    #[tokio::test]
    async fn receiving_ready_file_chunks_does_not_starve_keep_alives() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let server_keys = SessionKeys::derive(&[1; 32], b"client", b"server");
        let mut client_keys = SessionKeys::derive(&[1; 32], b"client", b"server");
        let mut channel = Channel::new(server, server_keys.server, server_keys.client);
        channel.enable_files();
        channel.last_keep_alive = Instant::now() - Duration::from_secs(9);
        // Already-buffered files must not suppress scheduled outgoing keep-alives.
        channel
            .files
            .push_back(chunk(1, 2, 1, 0, vec![42], true).payload.unwrap());
        assert_eq!(channel.next_file().await.unwrap().chunk.unwrap().body, [42]);
        let mut client = client;
        let packet = tokio::time::timeout(Duration::from_secs(1), read_packet(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            parse_offline(&client_keys.server.open(&packet).unwrap())
                .unwrap()
                .kind,
            5
        );
    }
}
