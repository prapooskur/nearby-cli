//! Android's Nearby discovery trigger, independently encoded from public research.
//! BlueZ is only the generic BLE transport; no Nearby implementation is linked.
use crate::discovery::DiscoveryEvent;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Advertise while searching. Stopping or dropping the handle withdraws the ad.
pub struct Wakeup {
    stop: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Wakeup {
    pub fn start(events: mpsc::Sender<DiscoveryEvent>) -> Self {
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let task = tokio::spawn(async move {
            #[cfg(target_os = "linux")]
            {
                let connection = tokio::select! {
                    _=cancel.cancelled()=>return,
                    result=tokio::time::timeout(std::time::Duration::from_secs(8), linux::start())=>result,
                };
                match connection {
                    Ok(Ok(advertisement)) => {
                        let _=events.send(DiscoveryEvent::Notice(format!("Bluetooth wake-up active on {} — unlock the phone with Bluetooth and Quick Share enabled",advertisement.adapter))).await;
                        tokio::select! {
                            _=cancel.cancelled()=>{},
                            _=advertisement.released.cancelled()=>{
                                let _=events.send(DiscoveryEvent::Notice("Bluetooth wake-up was stopped by BlueZ; open the phone's Quick Share Receive screen or restart discovery".into())).await;
                            }
                        }
                        advertisement.stop().await;
                    }
                    Ok(Err(error)) => {
                        let _=events.send(DiscoveryEvent::Notice(format!("Bluetooth wake-up unavailable: {error:#}. Open Quick Share Receive on the phone; Everyone visibility alone may not advertise it."))).await;
                    }
                    Err(_) => {
                        let _=events.send(DiscoveryEvent::Notice("Bluetooth wake-up timed out; open Quick Share Receive on the phone".into())).await;
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = cancel;
                let _=events.send(DiscoveryEvent::Notice("Automatic Bluetooth wake-up is supported on Linux; open Quick Share Receive on the phone".into())).await;
            }
        });
        Self {
            stop,
            task: Some(task),
        }
    }
    pub async fn stop(mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
impl Drop for Wakeup {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{Context, Result, bail};
    use std::collections::HashMap;
    use tokio_util::sync::CancellationToken;
    use zbus::{
        Connection, Proxy,
        fdo::ObjectManagerProxy,
        zvariant::{ObjectPath, OwnedObjectPath, Value},
    };
    const PATH: &str = "/org/nby/NearbyWakeup";
    const MANAGER: &str = "org.bluez.LEAdvertisingManager1";
    const UUID: &str = "0000fe2c-0000-1000-8000-00805f9b34fb";
    const PREFIX: [u8; 14] = [0xfc, 0x12, 0x8e, 0x01, 0x42, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    struct Advertisement {
        data: Vec<u8>,
        released: CancellationToken,
    }
    #[zbus::interface(name = "org.bluez.LEAdvertisement1")]
    impl Advertisement {
        fn release(&self) {
            self.released.cancel();
        }
        #[zbus(property, name = "Type")]
        fn advertisement_type(&self) -> &str {
            "broadcast"
        }
        #[zbus(property)]
        fn service_data(&self) -> HashMap<&str, Value<'_>> {
            HashMap::from([(UUID, Value::from(self.data.clone()))])
        }
        // Do not add ServiceUUIDs or a name: the service-data AD structure already
        // carries UUID FE2C and must fit the 31-byte legacy advertisement limit.
    }
    pub(super) struct Active {
        connection: Connection,
        pub adapter: OwnedObjectPath,
        pub released: CancellationToken,
    }
    impl Active {
        pub async fn stop(self) {
            if let Ok(proxy) = Proxy::new(
                &self.connection,
                "org.bluez",
                self.adapter.as_str(),
                MANAGER,
            )
            .await
            {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    proxy.call::<_, _, ()>(
                        "UnregisterAdvertisement",
                        &(ObjectPath::try_from(PATH).unwrap(),),
                    ),
                )
                .await;
            }
            let _ = self.connection.close().await;
        }
    }
    pub(super) async fn start() -> Result<Active> {
        let connection = Connection::system()
            .await
            .context("connect to system D-Bus/BlueZ")?;
        register(connection).await
    }
    async fn register(connection: Connection) -> Result<Active> {
        let objects = ObjectManagerProxy::builder(&connection)
            .destination("org.bluez")?
            .path("/")?
            .build()
            .await?
            .get_managed_objects()
            .await
            .context("read BlueZ adapters")?;
        let mut powered_off = false;
        let mut failures = Vec::new();
        let released = CancellationToken::new();
        let mut data = PREFIX.to_vec();
        data.extend(crate::protocol::crypto::random_bytes(10));
        connection
            .object_server()
            .at(
                PATH,
                Advertisement {
                    data,
                    released: released.clone(),
                },
            )
            .await?;
        for (adapter, interfaces) in objects {
            if !interfaces.contains_key(MANAGER) {
                continue;
            }
            let powered = interfaces
                .get("org.bluez.Adapter1")
                .and_then(|p| p.get("Powered"))
                .and_then(|p| bool::try_from(p).ok())
                .unwrap_or(false);
            if !powered {
                powered_off = true;
                continue;
            }
            let proxy = Proxy::new(&connection, "org.bluez", adapter.as_str(), MANAGER).await?;
            let options: HashMap<&str, Value<'_>> = HashMap::new();
            match proxy
                .call::<_, _, ()>(
                    "RegisterAdvertisement",
                    &(ObjectPath::try_from(PATH)?, options),
                )
                .await
            {
                Ok(()) => {
                    return Ok(Active {
                        connection,
                        adapter,
                        released,
                    });
                }
                Err(error) => failures.push(format!("{adapter}: {error}")),
            }
        }
        if !failures.is_empty() {
            bail!("BlueZ rejected advertisement ({})", failures.join("; "));
        }
        if powered_off {
            bail!("Bluetooth is switched off");
        }
        bail!("no Bluetooth adapter with LE advertising support")
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::{Arc, Mutex};
        use zbus::zvariant::OwnedValue;
        #[derive(Clone, Default)]
        struct FakeManager {
            record: Arc<Mutex<Option<HashMap<String, OwnedValue>>>>,
            unregistered: CancellationToken,
        }
        #[zbus::interface(name = "org.bluez.LEAdvertisingManager1")]
        impl FakeManager {
            async fn register_advertisement(
                &self,
                path: ObjectPath<'_>,
                _options: HashMap<String, OwnedValue>,
                #[zbus(connection)] connection: &Connection,
            ) -> zbus::fdo::Result<()> {
                let properties = zbus::fdo::PropertiesProxy::builder(connection)
                    .destination("org.nby")?
                    .path(path)?
                    .build()
                    .await?;
                let values = properties
                    .get_all(
                        zbus::names::InterfaceName::try_from("org.bluez.LEAdvertisement1").unwrap(),
                    )
                    .await?;
                *self.record.lock().unwrap() = Some(values);
                Ok(())
            }
            fn unregister_advertisement(&self, _path: ObjectPath<'_>) {
                self.unregistered.cancel();
            }
        }
        struct Adapter {
            powered: bool,
        }
        #[zbus::interface(name = "org.bluez.Adapter1")]
        impl Adapter {
            #[zbus(property)]
            fn powered(&self) -> bool {
                self.powered
            }
        }
        async fn fake_bluez(powered: bool) -> (Connection, Connection, FakeManager) {
            let (client, server) = tokio::net::UnixStream::pair().unwrap();
            let manager = FakeManager::default();
            let guid = zbus::Guid::generate();
            let server = zbus::connection::Builder::unix_stream(server)
                .p2p()
                .server(guid)
                .unwrap()
                .serve_at("/", zbus::fdo::ObjectManager)
                .unwrap()
                .serve_at("/org/bluez/hci0", Adapter { powered })
                .unwrap()
                .serve_at("/org/bluez/hci0", manager.clone())
                .unwrap()
                .build();
            let client = zbus::connection::Builder::unix_stream(client).p2p().build();
            let (server, client) = tokio::join!(server, client);
            (server.unwrap(), client.unwrap(), manager)
        }
        #[tokio::test]
        async fn registers_exact_nearby_wakeup_and_unregisters() {
            let (_server, client, manager) = fake_bluez(true).await;
            let active = register(client).await.unwrap();
            {
                let record = manager.record.lock().unwrap();
                let properties = record.as_ref().unwrap();
                assert_eq!(
                    <&str>::try_from(properties.get("Type").unwrap()).unwrap(),
                    "broadcast"
                );
                assert!(!properties.contains_key("ServiceUUIDs"));
                let service_data = HashMap::<String, OwnedValue>::try_from(
                    properties.get("ServiceData").unwrap().try_clone().unwrap(),
                )
                .unwrap();
                let data =
                    Vec::<u8>::try_from(service_data.get(UUID).unwrap().try_clone().unwrap())
                        .unwrap();
                assert_eq!(data.len(), 24);
                assert_eq!(&data[..14], PREFIX);
                assert!(2 + 2 + data.len() + 3 <= 31);
            }
            active.stop().await;
            assert!(manager.unregistered.is_cancelled());
        }
        #[tokio::test]
        async fn powered_off_adapter_gives_actionable_error() {
            let (_server, client, manager) = fake_bluez(false).await;
            let error = register(client).await.err().unwrap();
            assert!(error.to_string().contains("switched off"));
            assert!(manager.record.lock().unwrap().is_none());
        }
    }
}
