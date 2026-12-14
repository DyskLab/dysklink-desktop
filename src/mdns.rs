//! Announces `_phonelink._tcp` on the local networks, as the Mac does with Bonjour, so phones find this PC. Plain
//! Rust, so neither Windows nor Linux needs Bonjour or Avahi. Phones that can't see multicast still find it by
//! scanning port 47821 on the subnet.

use anyhow::Result;
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use std::collections::HashMap;

pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    pub fn start(name: &str, port: u16, device_id: &str, platform: &str) -> Result<Advertiser> {
        let daemon = ServiceDaemon::new()?;
        // Phones dial an IPv4 address; IPv6 answers only add traffic.
        let _ = daemon.disable_interface(IfKind::IPv6);
        // Windows, macOS, and Avahi already answer for the computer's own name, so this gets a name of its own.
        let host = format!("dysklink-{}.local.", &device_id[..8.min(device_id.len())]);
        let properties: HashMap<String, String> = [
            ("id".to_string(), device_id.to_string()),
            ("platform".to_string(), platform.to_string()),
        ]
        .into();
        let info = ServiceInfo::new(
            crate::proto::SERVICE_TYPE,
            name,
            &host,
            "",
            port,
            properties,
        )?
        .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon.register(info)?;
        log::info!("Announced {fullname} on port {port}");
        Ok(Advertiser { daemon, fullname })
    }

    /// Watches for other computers (Macs and PCs) announcing the same service, with their `id` from the TXT record.
    /// [found] gets the ID, an IPv4 address, and the port; [lost] the ID. Runs on a thread of its own.
    pub fn browse(
        &self,
        own_id: &str,
        found: impl Fn(&str, &str, u16) + Send + 'static,
        lost: impl Fn(&str) + Send + 'static,
    ) -> Result<()> {
        let events = self.daemon.browse(crate::proto::SERVICE_TYPE)?;
        let own_id = own_id.to_string();
        std::thread::Builder::new()
            .name("dysklink-browse".into())
            .spawn(move || {
                // Removals only name the service, so the ID each name had is kept.
                let mut ids: HashMap<String, String> = HashMap::new();
                while let Ok(event) = events.recv() {
                    match event {
                        mdns_sd::ServiceEvent::ServiceResolved(info) => {
                            let Some(id) = info.get_property_val_str("id").map(str::to_string)
                            else {
                                continue;
                            };
                            let computer = info
                                .get_property_val_str("platform")
                                .is_some_and(crate::proto::is_computer);
                            if id == own_id || !computer {
                                continue;
                            }
                            let Some(address) = info
                                .get_addresses_v4()
                                .into_iter()
                                .next()
                                .map(|a| a.to_string())
                            else {
                                continue;
                            };
                            ids.insert(info.get_fullname().to_string(), id.clone());
                            found(&id, &address, info.get_port());
                        }
                        mdns_sd::ServiceEvent::ServiceRemoved(_, fullname) => {
                            if let Some(id) = ids.remove(&fullname) {
                                lost(&id);
                            }
                        }
                        _ => {}
                    }
                }
            })?;
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}
