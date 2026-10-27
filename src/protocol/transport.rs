use anyhow::{Context, Result, ensure};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Duration, timeout},
};
pub const MAX_FRAME: usize = 1024 * 1024;
pub async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let size = reader
        .read_u32()
        .await
        .context("peer closed connection or length read failed")? as usize;
    ensure!(
        (1..=MAX_FRAME).contains(&size),
        "invalid TCP frame size: {size}"
    );
    let mut bytes = vec![0; size];
    reader
        .read_exact(&mut bytes)
        .await
        .context("truncated TCP frame")?;
    Ok(bytes)
}
pub async fn write_packet<W: AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_FRAME,
        "outbound packet too large"
    );
    timeout(Duration::from_secs(30), async {
        writer.write_u32(bytes.len() as u32).await?;
        writer.write_all(bytes).await?;
        writer.flush().await
    })
    .await
    .context("peer stopped reading")??;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rejects_large_and_truncated_packets() {
        assert!(
            read_packet(&mut &0x7fff_ffffu32.to_be_bytes()[..])
                .await
                .is_err()
        );
        assert!(read_packet(&mut &[0, 0, 0, 4, 1, 2][..]).await.is_err());
        assert_eq!(
            read_packet(&mut &[0, 0, 0, 2, 1, 2][..]).await.unwrap(),
            [1, 2]
        );
    }
}
