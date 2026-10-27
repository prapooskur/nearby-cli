use crate::{
    discovery::{Device, endpoint_info},
    protocol::{
        channel::Channel,
        crypto::{ClientHandshake, random_bytes},
        payload::chunk,
        transport::{read_packet, write_packet},
        wire::*,
    },
};
use anyhow::{Context, Result, bail, ensure};
use rand::{Rng, distributions::Alphanumeric};
use std::{path::PathBuf, time::Duration};
use tokio::{
    fs::File,
    io::AsyncReadExt,
    net::TcpStream,
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub enum TransferEvent {
    Receiving {
        cancel: CancellationToken,
    },
    Incoming {
        sender: String,
        pin: String,
        files: Vec<(String, u64)>,
        directory: PathBuf,
        reply: oneshot::Sender<bool>,
    },
    Saved(PathBuf),
    Received(Vec<PathBuf>),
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
                ..Default::default()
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
    // All file chunks have been written; an orderly peer disconnect is now normal.
    channel.finish_sending().await?;
    let _ = events
        .send(TransferEvent::Progress { sent: total, total })
        .await;
    Ok(())
}
pub use crate::protocol::channel::{offline, parse_offline};
