//! Optional external-reference check, run by scripts/check_reference.py.
//! Google code is built outside the repository and is never linked into nby.
use anyhow::{Context, Result, ensure};
use nby::protocol::{
    crypto::ClientHandshake,
    transport::{read_packet, write_packet},
};
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

async fn exchange(classpath: &str) -> Result<()> {
    let mut process = Command::new("java")
        .args(["-cp", classpath, "Ukey2Peer"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = process.stdin.take().context("missing Java stdin")?;
    let mut output = process.stdout.take().context("missing Java stdout")?;
    let handshake = ClientHandshake::new();
    write_packet(&mut input, &handshake.init).await?;
    let server = read_packet(&mut output).await?;
    let mut keys = handshake.complete(&server)?;
    write_packet(&mut input, &handshake.finish).await?;
    let reference_pin = read_packet(&mut output).await?;
    ensure!(
        keys.pin.as_bytes() == reference_pin,
        "Google and nby PINs differ"
    );
    for size in [1, 15, 64 * 1024, 190_003] {
        let plain: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        write_packet(&mut input, &keys.client.seal(&plain)?).await?;
        let response = read_packet(&mut output).await?;
        ensure!(
            keys.server.open(&response)? == plain,
            "reference echo differed"
        );
    }
    ensure!(process.wait().await?.success(), "reference process failed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires separately built Google Java peer; run scripts/check_reference.py"]
async fn google_ukey2_and_securemessage_interoperate() -> Result<()> {
    let classpath =
        std::env::var("NBY_REFERENCE_CLASSPATH").context("run scripts/check_reference.py")?;
    // Repeated handshakes exercise random key coordinates and independent sequences.
    for _ in 0..16 {
        timeout(Duration::from_secs(20), exchange(&classpath))
            .await
            .context("reference peer timed out")??;
    }
    Ok(())
}
