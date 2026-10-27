//! Opt-in check of real mDNS advertisements; requires working multicast networking.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use nby::discovery::{Discovery, DiscoveryEvent, SERVICE, endpoint_info};
use rand::{Rng, distributions::Alphanumeric};
use std::time::Duration;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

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

#[tokio::test]
#[ignore = "requires working multicast; run cargo test --test discovery_network -- --ignored"]
async fn discovers_and_removes_a_nearby_advertisement() -> Result<()> {
    let listener = TcpListener::bind("0.0.0.0:0").await?;
    let port = listener.local_addr()?.port();
    let (events, mut receiver) = mpsc::channel(16);
    let _discovery = Discovery::start(events)?;
    let endpoint: Vec<u8> = rand::thread_rng()
        .sample_iter(Alphanumeric)
        .take(4)
        .collect();
    let mut instance = vec![0x23];
    instance.extend(&endpoint);
    instance.extend([0xfc, 0x9f, 0x5e, 0, 0]);
    let instance = URL_SAFE_NO_PAD.encode(instance);
    let properties = [(
        "n",
        URL_SAFE_NO_PAD.encode(endpoint_info("nby test receiver")?),
    )];
    let host = format!("nby-test-{}.local.", String::from_utf8(endpoint)?);
    let service =
        ServiceInfo::new(SERVICE, &instance, &host, "", port, &properties[..])?.enable_addr_auto();
    let fullname = service.get_fullname().to_owned();
    let advertisement = Advertisement {
        daemon: ServiceDaemon::new()?,
        fullname: fullname.clone(),
    };
    advertisement.daemon.register(service)?;
    let found = timeout(Duration::from_secs(15), async {
        loop {
            match receiver.recv().await.context("discovery stopped")? {
                DiscoveryEvent::Found(device) if device.id == fullname => {
                    return Ok::<_, anyhow::Error>(device);
                }
                DiscoveryEvent::Error(error) => anyhow::bail!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .context("test advertisement was not discovered; check multicast networking")??;
    ensure!(
        found.name == "nby test receiver",
        "incorrect decoded receiver name"
    );
    ensure!(
        !found.addresses.is_empty() && found.addresses.iter().all(|a| a.port() == port),
        "incorrect resolved endpoint"
    );
    let unregister = advertisement.daemon.unregister(&fullname)?;
    timeout(Duration::from_secs(3), unregister.recv_async()).await??;
    timeout(Duration::from_secs(15), async {
        loop {
            match receiver.recv().await.context("discovery stopped")? {
                DiscoveryEvent::Removed(id) if id == fullname => return Ok::<_, anyhow::Error>(()),
                DiscoveryEvent::Error(error) => anyhow::bail!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .context("withdrawn advertisement was not removed")??;
    Ok(())
}
