use super::wire::*;
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
/// Byte payloads are small control messages, never unbounded peer allocations.
#[derive(Default)]
pub struct Assembler {
    pending: HashMap<i64, (i64, Vec<u8>)>,
}
impl Assembler {
    pub fn push(&mut self, payload: Payload) -> Result<Option<Vec<u8>>> {
        let h = payload.header.context("missing payload header")?;
        ensure!(
            h.kind == 1 && (0..=65536).contains(&h.total_size),
            "invalid negotiation payload size/type"
        );
        let c = payload.chunk.context("missing payload chunk")?;
        ensure!(c.flags & !1 == 0, "unsupported payload flags");
        ensure!(
            self.pending.contains_key(&h.id) || self.pending.len() < 8,
            "too many pending payloads"
        );
        let (size, data) = self
            .pending
            .entry(h.id)
            .or_insert((h.total_size, Vec::new()));
        ensure!(
            *size == h.total_size && c.offset == data.len() as i64,
            "inconsistent payload size/offset"
        );
        ensure!(
            data.len() + c.body.len() <= *size as usize,
            "payload exceeds advertised size"
        );
        data.extend(c.body);
        if c.flags & 1 != 0 {
            ensure!(data.len() == *size as usize, "incomplete final payload");
            return Ok(Some(self.pending.remove(&h.id).unwrap().1));
        }
        Ok(None)
    }
}
pub fn chunk(
    id: i64,
    kind: i32,
    total_size: i64,
    offset: i64,
    body: Vec<u8>,
    last: bool,
) -> OfflineV1 {
    OfflineV1 {
        kind: 3,
        payload: Some(Payload {
            packet_type: 1,
            header: Some(PayloadHeader {
                id,
                kind,
                total_size,
                file_name: None,
            }),
            chunk: Some(Chunk {
                flags: i32::from(last),
                offset,
                body,
            }),
            control: None,
        }),
        ..Default::default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reassembles_and_rejects_gaps() {
        let mut a = Assembler::default();
        assert!(
            a.push(chunk(1, 1, 3, 0, b"abc".to_vec(), false).payload.unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            a.push(chunk(1, 1, 3, 3, vec![], true).payload.unwrap())
                .unwrap()
                .unwrap(),
            b"abc"
        );
        assert!(
            a.push(chunk(2, 1, 3, 1, vec![1], false).payload.unwrap())
                .is_err()
        );
        assert!(
            a.push(chunk(3, 1, i64::MAX, 0, vec![], false).payload.unwrap())
                .is_err()
        );
    }
}
