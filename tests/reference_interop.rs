//! Optional external-reference check, run by scripts/check_reference.py.
//! Google code is built outside the repository and is never linked into nby.
use anyhow::{Context, Result, ensure};
use nby::protocol::{
    crypto::{ClientHandshake, ServerHandshake},
    transport::{read_packet, write_packet},
};
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

async fn exchange(classpath: &str, responder: bool) -> Result<()> {
    let mut process = Command::new("java")
        .args([
            "-cp",
            classpath,
            "Ukey2Peer",
            if responder { "initiator" } else { "responder" },
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = process.stdin.take().context("missing Java stdin")?;
    let mut output = process.stdout.take().context("missing Java stdout")?;
    let (mut encode, mut decode, pin) = if responder {
        let client = read_packet(&mut output).await?;
        let handshake = ServerHandshake::new(&client)?;
        write_packet(&mut input, &handshake.init).await?;
        let finish = read_packet(&mut output).await?;
        let keys = handshake.complete(&finish)?;
        (keys.server, keys.client, keys.pin)
    } else {
        let handshake = ClientHandshake::new();
        write_packet(&mut input, &handshake.init).await?;
        let server = read_packet(&mut output).await?;
        let keys = handshake.complete(&server)?;
        write_packet(&mut input, &handshake.finish).await?;
        (keys.client, keys.server, keys.pin)
    };
    let reference_pin = read_packet(&mut output).await?;
    ensure!(
        pin.as_bytes() == reference_pin,
        "Google and nby PINs differ"
    );
    for size in [1, 15, 64 * 1024, 190_003] {
        let plain: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        write_packet(&mut input, &encode.seal(&plain)?).await?;
        let response = read_packet(&mut output).await?;
        ensure!(decode.open(&response)? == plain, "reference echo differed");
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
    for responder in [false, true] {
        for _ in 0..16 {
            timeout(Duration::from_secs(20), exchange(&classpath, responder))
                .await
                .context("reference peer timed out")??;
        }
    }
    Ok(())
}
