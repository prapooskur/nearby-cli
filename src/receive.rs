//! Nearby Share receiver: advertise, obtain consent, and persist bounded file payloads.
use crate::{
    discovery::{SERVICE, display_text, endpoint_info},
    protocol::{
        channel::{Channel, offline, parse_offline},
        crypto::{ServerHandshake, random_bytes},
        transport::{read_packet, write_packet},
        wire::*,
    },
    transfer::TransferEvent,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use rand::{Rng, distributions::Alphanumeric};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    fs::File,
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ReceiveConfig {
    pub name: String,
    pub directory: PathBuf,
    pub bind: SocketAddr,
    pub max_bytes: u64,
}
impl ReceiveConfig {
    pub fn new(name: String, directory: PathBuf) -> Self {
        Self {
            name,
            directory,
            bind: "0.0.0.0:0".parse().unwrap(),
            max_bytes: 10 * 1024 * 1024 * 1024,
        }
    }
}
pub struct Receiver {
    listener: TcpListener,
    config: ReceiveConfig,
    advertisement: Option<Advertisement>,
}
struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}
impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}
impl Receiver {
    /// Bind without advertising, useful for a known endpoint or protocol tests.
    pub async fn bind(mut config: ReceiveConfig) -> Result<Self> {
        endpoint_info(&config.name)?;
        ensure!(config.max_bytes > 0, "receive size limit must be positive");
        tokio::fs::create_dir_all(&config.directory)
            .await
            .context("create receive directory")?;
        config.directory = tokio::fs::canonicalize(&config.directory).await?;
        ensure!(
            config.directory.is_dir(),
            "receive destination is not a directory"
        );
        let listener = TcpListener::bind(config.bind)
            .await
            .context("bind receive listener")?;
        Ok(Self {
            listener,
            config,
            advertisement: None,
        })
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }
    pub fn advertise(&mut self) -> Result<()> {
        if self.advertisement.is_some() {
            return Ok(());
        }
        let id: String = rand::thread_rng()
            .sample_iter(Alphanumeric)
            .take(4)
            .map(char::from)
            .collect();
        let mut instance = vec![0x23];
        instance.extend(id.as_bytes());
        instance.extend([0xfc, 0x9f, 0x5e, 0, 0]);
        let properties = [(
            "n",
            URL_SAFE_NO_PAD.encode(endpoint_info(&self.config.name)?),
        )];
        let address = self.local_addr()?;
        let advertised_ip = if address.ip().is_unspecified() {
            String::new()
        } else {
            address.ip().to_string()
        };
        let service = ServiceInfo::new(
            SERVICE,
            &URL_SAFE_NO_PAD.encode(instance),
            &format!("nby-{id}.local."),
            advertised_ip.as_str(),
            address.port(),
            &properties[..],
        )?;
        let service = if address.ip().is_unspecified() {
            service.enable_addr_auto()
        } else {
            service
        };
        let advertisement = Advertisement {
            daemon: ServiceDaemon::new()?,
            fullname: service.get_fullname().into(),
        };
        advertisement
            .daemon
            .disable_interface(if address.is_ipv4() {
                IfKind::IPv6
            } else {
                IfKind::IPv4
            })?;
        advertisement.daemon.register(service)?;
        self.advertisement = Some(advertisement);
        Ok(())
    }
    /// One incoming transfer at a time; excess connections are closed while busy.
    pub async fn run(self, events: mpsc::Sender<TransferEvent>, stop: CancellationToken) {
        loop {
            let accepted = tokio::select! {
                _ = stop.cancelled() => break,
                accepted = self.listener.accept() => accepted,
            };
            let (socket, address) = match accepted {
                Ok(peer) => peer,
                Err(error) => {
                    let _ = events
                        .send(TransferEvent::Failed(format!("Receive listener: {error}")))
                        .await;
                    break;
                }
            };
            let cancel = stop.child_token();
            if events
                .send(TransferEvent::Receiving {
                    cancel: cancel.clone(),
                })
                .await
                .is_err()
            {
                break;
            }
            let result = {
                let session = receive_session(socket, address, &self.config, &events);
                tokio::pin!(session);
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break Err(anyhow::anyhow!("Incoming transfer cancelled")),
                        result = &mut session => break result,
                        extra = self.listener.accept() => { if let Ok((socket,_)) = extra { drop(socket); } }
                    }
                }
            };
            let event = match result {
                Ok(paths) => TransferEvent::Received(paths),
                Err(error) => TransferEvent::Failed(format!("{error:#}")),
            };
            if events.send(event).await.is_err() {
                break;
            }
        }
    }
}
async fn status(events: &mpsc::Sender<TransferEvent>, message: &str) {
    let _ = events.send(TransferEvent::Status(message.into())).await;
}
async fn packet(socket: &mut TcpStream) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(15), read_packet(socket))
        .await
        .context("incoming handshake timed out")?
}
async fn receive_session(
    mut socket: TcpStream,
    address: SocketAddr,
    config: &ReceiveConfig,
    events: &mpsc::Sender<TransferEvent>,
) -> Result<Vec<PathBuf>> {
    socket.set_nodelay(true)?;
    status(events, "Incoming connection — establishing encryption…").await;
    let request = parse_offline(&packet(&mut socket).await?)?;
    ensure!(request.kind == 1, "expected connection request");
    let request = request.request.context("missing connection request")?;
    let sender = if !request.endpoint_info.is_empty() {
        crate::discovery::decode_name(&URL_SAFE_NO_PAD.encode(&request.endpoint_info))
            .unwrap_or_else(|_| display_text(&request.endpoint_name))
    } else {
        display_text(&request.endpoint_name)
    };
    let sender = if sender.is_empty() {
        address.to_string()
    } else {
        sender
    };
    let handshake = ServerHandshake::new(&packet(&mut socket).await?)?;
    write_packet(&mut socket, &handshake.init).await?;
    let keys = handshake.complete(&packet(&mut socket).await?)?;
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
    let response = parse_offline(&packet(&mut socket).await?)?;
    ensure!(response.kind == 2, "expected connection response");
    let response = response.response.context("missing connection response")?;
    ensure!(
        response.response == Some(1) || (response.response.is_none() && response.status == Some(0)),
        "sender rejected connection"
    );
    let mut channel = Channel::new(socket, keys.server, keys.client);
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
    ensure!(
        channel
            .expect_share(3, Duration::from_secs(15))
            .await?
            .paired_key
            .is_some(),
        "missing paired key"
    );
    channel
        .share(ShareV1 {
            kind: 4,
            paired_result: Some(PairedResult { status: 3 }),
            ..Default::default()
        })
        .await?;
    let result = channel
        .expect_share(4, Duration::from_secs(15))
        .await?
        .paired_result
        .context("missing paired result")?;
    ensure!(
        result.status == 1 || result.status == 3,
        "sender authentication failed"
    );
    let intro = channel
        .expect_share(1, Duration::from_secs(15))
        .await?
        .introduction
        .context("missing introduction")?;
    let plan = validate_introduction(&intro, config.max_bytes);
    let total = match plan {
        Ok(total) => total,
        Err(error) => {
            let _ = respond(&mut channel, 4).await;
            return Err(error);
        }
    };
    let (reply, mut confirmation) = oneshot::channel();
    events
        .send(TransferEvent::Incoming {
            sender,
            pin: keys.pin,
            files: intro
                .files
                .iter()
                .map(|f| (f.name.clone(), f.size as u64))
                .collect(),
            directory: config.directory.clone(),
            reply,
        })
        .await
        .context("UI closed")?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match confirmation.try_recv() {
            Ok(true) => break,
            Ok(false) | Err(oneshot::error::TryRecvError::Closed) => {
                respond(&mut channel, 2).await?;
                bail!("Incoming transfer declined");
            }
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            let _ = respond(&mut channel, 5).await;
            bail!("Incoming approval timed out");
        }
        // Continue answering keep-alives while waiting for a human. No file payloads allowed yet.
        channel.pump_once(deadline).await?;
        ensure!(
            channel.shares.is_empty(),
            "unexpected sharing message while awaiting approval"
        );
    }
    let mut pending: HashMap<_, _> = intro
        .files
        .into_iter()
        .map(|meta| {
            (
                meta.payload_id,
                PendingFile {
                    meta,
                    offset: 0,
                    staging: None,
                },
            )
        })
        .collect();
    channel.enable_files();
    respond(&mut channel, 1).await?;
    status(events, "Receiving files…").await;
    let (mut received, mut saved) = (0u64, Vec::new());
    let mut last_progress = Instant::now() - Duration::from_secs(1);
    while !pending.is_empty() {
        let payload = channel.next_file().await?;
        let header = payload.header.context("missing file header")?;
        let chunk = payload.chunk.context("missing file chunk")?;
        let file = pending
            .get_mut(&header.id)
            .context("unknown or already completed file payload")?;
        ensure!(
            header.total_size == file.meta.size && chunk.offset == file.offset,
            "file size/offset changed"
        );
        ensure!(chunk.flags & !1 == 0, "unsupported file flags");
        let end = file
            .offset
            .checked_add(i64::try_from(chunk.body.len())?)
            .context("file offset overflow")?;
        ensure!(end <= file.meta.size, "file exceeds advertised size");
        if file.staging.is_none() {
            file.staging = Some(Staging::new(&config.directory)?);
        }
        let staging = file.staging.as_mut().unwrap();
        staging
            .writer
            .write_all(&chunk.body)
            .await
            .context("write incoming file")?;
        file.offset = end;
        received += chunk.body.len() as u64;
        if chunk.flags & 1 != 0 {
            ensure!(end == file.meta.size, "incomplete final file chunk");
            let mut file = pending.remove(&header.id).unwrap();
            let path = file
                .staging
                .take()
                .unwrap()
                .publish(&config.directory, &file.meta.name)
                .await?;
            // A completed file remains saved even if a later file is cancelled.
            events
                .send(TransferEvent::Saved(path.clone()))
                .await
                .context("UI closed")?;
            saved.push(path);
        }
        if last_progress.elapsed() >= Duration::from_millis(100) {
            let _ = events.try_send(TransferEvent::Progress {
                sent: received,
                total,
            });
            last_progress = Instant::now();
        }
    }
    let _ = events
        .send(TransferEvent::Progress { sent: total, total })
        .await;
    // Allow the sender's ordered disconnect to arrive before closing the socket.
    // Receipt is based on synced files; an optional disconnect is not a receipt.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match timeout(
            deadline.saturating_duration_since(Instant::now()),
            channel.pump_once(deadline),
        )
        .await
        {
            Ok(Ok(())) => {}
            _ => break,
        }
    }
    let _ = channel
        .send(OfflineV1 {
            kind: 6,
            disconnection: Some(Disconnect::default()),
            ..Default::default()
        })
        .await;
    Ok(saved)
}
async fn respond(channel: &mut Channel, status: i32) -> Result<()> {
    channel
        .share(ShareV1 {
            kind: 2,
            response: Some(ShareResponse { status }),
            ..Default::default()
        })
        .await
}
fn validate_introduction(intro: &Introduction, max_bytes: u64) -> Result<u64> {
    ensure!(
        intro.texts.is_empty()
            && intro.credentials.is_empty()
            && intro.apps.is_empty()
            && intro.streams.is_empty(),
        "only file attachments are supported"
    );
    ensure!(
        !intro.files.is_empty() && intro.files.len() <= 1000,
        "expected 1–1000 file attachments"
    );
    let (mut ids, mut total) = (std::collections::HashSet::new(), 0u64);
    for meta in &intro.files {
        validate_name(&meta.name)?;
        ensure!(
            meta.size >= 0 && ids.insert(meta.payload_id),
            "invalid size or duplicate payload ID"
        );
        total = total
            .checked_add(meta.size as u64)
            .context("incoming size overflow")?;
        ensure!(
            total <= max_bytes,
            "incoming transfer exceeds configured size limit"
        );
    }
    Ok(total)
}
fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name != "." && name != ".." && name.len() <= 240,
        "invalid filename"
    );
    ensure!(
        !name.chars().any(|c| c.is_control() || "/\\:".contains(c)),
        "unsafe incoming filename"
    );
    ensure!(
        Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name),
        "filename is not a basename"
    );
    Ok(())
}
struct PendingFile {
    meta: FileMetadata,
    offset: i64,
    staging: Option<Staging>,
}
struct Staging {
    writer: File,
    temporary: NamedTempFile,
}
impl Staging {
    fn new(directory: &Path) -> Result<Self> {
        let temporary = tempfile::Builder::new()
            .prefix(".nby-")
            .suffix(".part")
            .tempfile_in(directory)?;
        let writer = File::from_std(temporary.reopen()?);
        Ok(Self { writer, temporary })
    }
    async fn publish(mut self, directory: &Path, name: &str) -> Result<PathBuf> {
        self.writer.flush().await?;
        self.writer.sync_all().await?;
        drop(self.writer);
        let mut temporary = self.temporary;
        // Atomic no-clobber publication: existing files and symlinks are never followed.
        for suffix in 0..10_000 {
            let filename = if suffix == 0 {
                name.to_owned()
            } else {
                match name.rsplit_once('.') {
                    Some((stem, extension)) if !stem.is_empty() => {
                        format!("{stem} ({suffix}).{extension}")
                    }
                    _ => format!("{name} ({suffix})"),
                }
            };
            let path = directory.join(filename);
            match temporary.persist_noclobber(&path) {
                Ok(file) => {
                    drop(file);
                    return Ok(path);
                }
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    temporary = error.file
                }
                Err(error) => return Err(error.error).context("publish received file"),
            }
        }
        bail!("too many filename collisions")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_paths_duplicates_and_oversized_offers() {
        for name in [
            "../escape",
            "/tmp/escape",
            "a/b",
            "a\\b",
            "C:escape",
            "..",
            "a\0b",
            "",
        ] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name("写真.jpg").is_ok());
        let file = FileMetadata {
            name: "okay.txt".into(),
            size: 2,
            payload_id: 1,
            ..Default::default()
        };
        assert!(
            validate_introduction(
                &Introduction {
                    files: vec![file.clone()],
                    start_transfer: true,
                    ..Default::default()
                },
                1
            )
            .is_err()
        );
        assert!(
            validate_introduction(
                &Introduction {
                    files: vec![file.clone(), file],
                    start_transfer: true,
                    ..Default::default()
                },
                10
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn publishing_never_overwrites_and_abandoning_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"original").unwrap();
        let mut staging = Staging::new(dir.path()).unwrap();
        staging.writer.write_all(b"received").await.unwrap();
        let saved = staging.publish(dir.path(), "file").await.unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), b"received");
        assert_eq!(std::fs::read(dir.path().join("file")).unwrap(), b"original");
        let incomplete = Staging::new(dir.path()).unwrap();
        let path = incomplete.temporary.path().to_owned();
        drop(incomplete);
        assert!(!path.exists());
    }
}
