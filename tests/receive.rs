use anyhow::{Context, Result, ensure};
use nby::{
    discovery::Device,
    receive::{ReceiveConfig, Receiver},
    transfer::{TransferEvent, send},
};
use std::time::Duration;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

async fn round_trip(accept: bool, limit: u64) -> Result<()> {
    let source = tempfile::tempdir()?;
    let destination = tempfile::tempdir()?;
    let bytes: Vec<u8> = (0..190_003).map(|i| (i % 251) as u8).collect();
    let photo = source.path().join("photo.bin");
    let empty = source.path().join("empty.txt");
    std::fs::write(&photo, &bytes)?;
    std::fs::write(&empty, [])?;
    std::fs::write(destination.path().join("photo.bin"), b"do not replace")?;
    let mut config = ReceiveConfig::new("receiving laptop".into(), destination.path().into());
    config.bind = "127.0.0.1:0".parse()?;
    config.max_bytes = limit;
    let receiver = Receiver::bind(config).await?;
    let address = receiver.local_addr()?;
    let (receive_tx, mut receive_rx) = mpsc::channel(64);
    let stop = CancellationToken::new();
    let receive_task = tokio::spawn(receiver.run(receive_tx, stop.clone()));
    let (send_tx, mut send_rx) = mpsc::channel(64);
    let send_task = tokio::spawn(send(
        Device {
            id: "test".into(),
            name: "receiver".into(),
            addresses: vec![address],
        },
        vec![photo, empty],
        "sending laptop".into(),
        send_tx,
        CancellationToken::new(),
    ));
    let (mut sender_done, mut receiver_done) = (false, false);
    let (mut sender_pin, mut receiver_pin) = (None, None);
    let expected_success = accept && limit >= bytes.len() as u64;
    while !sender_done || !receiver_done {
        tokio::select! {
            event=send_rx.recv(),if !sender_done=>match event.context("sender stopped without result")? {
                TransferEvent::Verify{pin,reply}=>{sender_pin=Some(pin);let _=reply.send(true);},
                TransferEvent::Sent=>{ensure!(expected_success,"sender succeeded without consent/within invalid limit");sender_done=true;},
                TransferEvent::Failed(e)=>{ensure!(!expected_success,"sender failed: {e}");sender_done=true;},
                _=>{},
            },
            event=receive_rx.recv(),if !receiver_done=>match event.context("receiver stopped without result")? {
                TransferEvent::Incoming{sender,pin,files,reply,..}=>{
                    ensure!(limit>=bytes.len()as u64,"oversized offer reached approval");
                    ensure!(sender=="sending laptop"&&files.len()==2,"wrong incoming offer");
                    receiver_pin=Some(pin);let _=reply.send(accept);
                },
                TransferEvent::Received(paths)=>{ensure!(expected_success,"receiver accepted rejected transfer");ensure!(paths.len()==2,"wrong saved count");receiver_done=true;},
                TransferEvent::Failed(e)=>{ensure!(!expected_success,"receiver failed: {e}");receiver_done=true;},
                _=>{},
            }
        }
    }
    stop.cancel();
    receive_task.await?;
    send_task.await?;
    ensure!(
        std::fs::read(destination.path().join("photo.bin"))? == b"do not replace",
        "existing file overwritten"
    );
    if expected_success {
        ensure!(
            sender_pin == receiver_pin && sender_pin.is_some(),
            "PINs differ"
        );
        ensure!(
            std::fs::read(destination.path().join("photo (1).bin"))? == bytes,
            "received bytes differ"
        );
        ensure!(
            std::fs::read(destination.path().join("empty.txt"))?.is_empty(),
            "empty file differs"
        );
    } else {
        ensure!(
            std::fs::read_dir(destination.path())?.count() == 1,
            "unapproved file was created"
        );
    }
    ensure!(
        std::fs::read_dir(destination.path())?.all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part")),
        "staging files leaked"
    );
    Ok(())
}
#[tokio::test]
async fn sender_and_receiver_transfer_files_without_overwriting() -> Result<()> {
    timeout(Duration::from_secs(15), round_trip(true, 1024 * 1024)).await?
}
#[tokio::test]
async fn receiver_decline_writes_nothing() -> Result<()> {
    timeout(Duration::from_secs(15), round_trip(false, 1024 * 1024)).await?
}
#[tokio::test]
async fn receiver_size_limit_rejects_before_prompt() -> Result<()> {
    timeout(Duration::from_secs(15), round_trip(true, 1)).await?
}

#[tokio::test]
async fn cancelling_receive_removes_partial_file_and_keeps_listener_usable() -> Result<()> {
    timeout(Duration::from_secs(15),async {
        let source=tempfile::NamedTempFile::new()?;source.as_file().set_len(128*1024*1024)?;
        let destination=tempfile::tempdir()?;
        let mut config=ReceiveConfig::new("receiver".into(),destination.path().into());config.bind="127.0.0.1:0".parse()?;
        let receiver=Receiver::bind(config).await?;let address=receiver.local_addr()?;
        let (tx,mut rx)=mpsc::channel(64);let stop=CancellationToken::new();let receiver_task=tokio::spawn(receiver.run(tx,stop.clone()));
        let (tx,mut sx)=mpsc::channel(64);let sender_stop=CancellationToken::new();
        let sender_task=tokio::spawn(send(Device{id:"test".into(),name:"receiver".into(),addresses:vec![address]},vec![source.path().into()],"sender".into(),tx,sender_stop.clone()));
        let mut current=None;let mut cancelled=false;
        loop {tokio::select!{
            event=sx.recv()=>if let Some(TransferEvent::Verify{reply,..})=event{let _=reply.send(true);},
            event=rx.recv()=>match event.context("receiver stopped")?{
                TransferEvent::Receiving{cancel}=>current=Some(cancel),
                TransferEvent::Incoming{reply,..}=>{let _=reply.send(true);},
                TransferEvent::Progress{sent,..} if sent>0=>{current.as_ref().unwrap().cancel();cancelled=true;},
                TransferEvent::Failed(e)=>{ensure!(cancelled&&e.contains("cancelled"),"unexpected failure: {e}");break;},
                TransferEvent::Received(_)=>anyhow::bail!("transfer finished before cancellation"),
                _=>{},
            }
        }}
        sender_stop.cancel();sender_task.await?;
        ensure!(std::fs::read_dir(destination.path())?.next().is_none(),"cancelled transfer left a file");
        // A new connection reaches the same listener after cancellation.
        let socket=tokio::net::TcpStream::connect(address).await?;
        loop {if let TransferEvent::Receiving{cancel}=rx.recv().await.context("listener stopped")?{cancel.cancel();break;}}
        drop(socket);stop.cancel();drop(rx);receiver_task.await?;Ok(())
    }).await?
}
