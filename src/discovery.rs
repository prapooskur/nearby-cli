use anyhow::{Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use mdns_sd::{DaemonEvent, ServiceDaemon, ServiceEvent};
use std::net::SocketAddr;
use tokio::sync::mpsc;

pub const SERVICE: &str = "_FC9F5ED42C8A._tcp.local.";
#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub addresses: Vec<SocketAddr>,
}
#[derive(Debug)]
pub enum DiscoveryEvent {
    Found(Device),
    Removed(String),
    Error(String),
}
pub struct Discovery {
    daemon: ServiceDaemon,
    task: tokio::task::JoinHandle<()>,
}
impl Discovery {
    pub fn start(events: mpsc::Sender<DiscoveryEvent>) -> Result<Self> {
        let daemon = ServiceDaemon::new()?;
        let channels = (|| Ok::<_, mdns_sd::Error>((daemon.monitor()?, daemon.browse(SERVICE)?)))();
        let (monitor, receiver) = match channels {
            Ok(channels) => channels,
            Err(error) => {
                let _ = daemon.shutdown();
                return Err(error.into());
            }
        };
        let task = tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = receiver.recv_async() => match event {
                        Ok(event) => event,
                        Err(_) => {
                            let _ = events.send(DiscoveryEvent::Error("Discovery stopped unexpectedly".into())).await;
                            break;
                        }
                    },
                    event = monitor.recv_async() => {
                        match event {
                            Ok(DaemonEvent::Error(error)) => {
                                if events.send(DiscoveryEvent::Error(format!("Discovery error: {error}"))).await.is_err() { break; }
                            }
                            Err(_) => {
                                let _ = events.send(DiscoveryEvent::Error("Discovery monitor stopped unexpectedly".into())).await;
                                break;
                            }
                            _ => {},
                        }
                        continue;
                    }
                };
                let event = match event {
                    ServiceEvent::ServiceResolved(info) => {
                        let Some(encoded) = info.get_property_val_str("n") else {
                            continue;
                        };
                        let Ok(name) = decode_name(encoded) else {
                            continue;
                        };
                        let instance = info.get_fullname().split('.').next().unwrap_or_default();
                        if decode_instance(instance).is_err() {
                            continue;
                        }
                        let mut addresses: Vec<_> = info
                            .get_addresses()
                            .iter()
                            .map(|ip| SocketAddr::new(*ip, info.get_port()))
                            .collect();
                        addresses.sort_by_key(|addr| !addr.is_ipv4());
                        if addresses.is_empty() {
                            continue;
                        }
                        DiscoveryEvent::Found(Device {
                            id: info.get_fullname().to_string(),
                            name,
                            addresses,
                        })
                    }
                    ServiceEvent::ServiceRemoved(_, name) => DiscoveryEvent::Removed(name),
                    _ => continue,
                };
                if events.send(event).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self { daemon, task })
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        self.task.abort();
        let _ = self.daemon.stop_browse(SERVICE);
        let _ = self.daemon.shutdown();
    }
}
fn decode64(s: &str) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(s).or_else(|_| URL_SAFE.decode(s))?)
}
pub fn decode_instance(s: &str) -> Result<[u8; 4]> {
    let bytes = decode64(s)?;
    ensure!(
        bytes.len() == 10 && bytes[0] == 0x23 && bytes[5..8] == [0xfc, 0x9f, 0x5e],
        "not a Nearby sharing endpoint"
    );
    Ok(bytes[1..5].try_into().unwrap())
}
pub fn decode_name(s: &str) -> Result<String> {
    let bytes = decode64(s)?;
    ensure!(bytes.len() >= 18, "truncated endpoint info");
    ensure!(bytes[0] & 0x10 == 0, "hidden endpoint");
    let len = bytes[17] as usize;
    ensure!(
        len > 0 && bytes.len() >= 18 + len,
        "invalid endpoint name length"
    );
    let name = std::str::from_utf8(&bytes[18..18 + len])?;
    Ok(display_text(name))
}
/// Remove terminal controls from network-provided names and local paths.
pub fn display_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}
pub fn endpoint_info(name: &str) -> Result<Vec<u8>> {
    ensure!(
        !name.is_empty() && name.len() <= 255,
        "device name must contain 1–255 UTF-8 bytes"
    );
    let mut bytes = vec![0x06]; // version 0, public, laptop
    bytes.extend(super::protocol::crypto::random_bytes(16));
    bytes.push(name.len() as u8);
    bytes.extend(name.as_bytes());
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_names_are_bounded_and_sanitized() {
        let bytes = endpoint_info("laptop\x1b").unwrap();
        assert_eq!(
            decode_name(&URL_SAFE_NO_PAD.encode(&bytes)).unwrap(),
            "laptop�"
        );
        for len in 0..bytes.len() {
            assert!(decode_name(&URL_SAFE_NO_PAD.encode(&bytes[..len])).is_err());
        }
        let mut hidden = bytes;
        hidden[0] |= 0x10;
        assert!(decode_name(&URL_SAFE_NO_PAD.encode(hidden)).is_err());
    }
}
