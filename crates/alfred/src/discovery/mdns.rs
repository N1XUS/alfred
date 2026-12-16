//! Shared zeroconf watcher: one mdns-sd daemon (its own thread, event driven,
//! queries back off exponentially), one browse per declared service type.

use super::matchers::{match_mdns, norm_type, MdnsRecord};
use super::{Discovery, Source};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// Why the mDNS socket could not be opened (shown in Repairs), `None` while it works.
static UNAVAILABLE: Mutex<Option<String>> = Mutex::new(None);

/// The error that keeps mDNS discovery off, for the Repairs list.
pub fn unavailable() -> Option<String> {
    UNAVAILABLE.lock().clone()
}

pub(crate) fn set_unavailable(error: Option<String>) {
    *UNAVAILABLE.lock() = error;
}

pub async fn run(d: Arc<Discovery>) {
    let daemon = match ServiceDaemon::new() {
        Ok(x) => {
            set_unavailable(None);
            x
        }
        Err(e) => {
            // Typically avahi-daemon holding UDP 5353 without sharing it, or no multicast route.
            tracing::warn!("discovery: mdns unavailable: {e}");
            set_unavailable(Some(e.to_string()));
            return;
        }
    };
    // fullname → discovery keys (for removals).
    let names: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::default();
    let mut browsing: BTreeSet<String> = BTreeSet::new();
    let mut tasks = super::AbortOnDrop(vec![]);
    let _stop = Stop(daemon.clone());
    loop {
        // Plugins can add service types at runtime: pick them up on each pass.
        let types: BTreeSet<String> =
            d.owners().iter().flat_map(|(_, m)| m.mdns.iter().map(|x| norm_type(&x.service_type))).filter(|t| t.starts_with('_')).collect();
        for t in types.difference(&browsing.clone()) {
            match daemon.browse(&format!("{t}.local.")) {
                Ok(rx) => {
                    tracing::debug!("discovery: browsing {t}");
                    browsing.insert(t.clone());
                    let (d, names) = (d.clone(), names.clone());
                    tasks.0.push(tokio::spawn(async move {
                        while let Ok(ev) = rx.recv_async().await {
                            handle(&d, &names, ev);
                        }
                    }));
                }
                Err(e) => tracing::warn!("discovery: browse {t}: {e}"),
            }
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

fn handle(d: &Discovery, names: &Mutex<HashMap<String, Vec<String>>>, ev: ServiceEvent) {
    match ev {
        ServiceEvent::ServiceResolved(info) => {
            let rec = record(&info);
            if rec.host.is_empty() {
                return;
            }
            let found = match_mdns(&d.owners(), &rec);
            let keys: Vec<String> = found.iter().map(|f| f.key()).collect();
            for f in found {
                tracing::debug!("discovery: mdns {} → {} ({})", info.get_fullname(), f.key(), f.host);
                d.upsert(f);
            }
            if !keys.is_empty() {
                names.lock().insert(info.get_fullname().to_owned(), keys);
            }
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            if let Some(keys) = names.lock().remove(&fullname) {
                for k in keys {
                    d.remove(&k, Source::Mdns);
                }
            }
        }
        _ => {}
    }
}

fn record(info: &ServiceInfo) -> MdnsRecord {
    let ty = info.get_type();
    let full = info.get_fullname();
    let instance = full.strip_suffix(ty).map(|s| s.trim_end_matches('.')).unwrap_or_else(|| full.split('.').next().unwrap_or_default()).to_owned();
    let mut addrs: Vec<_> = info.get_addresses_v4().into_iter().copied().collect();
    // Prefer private LAN addresses (link-local last).
    addrs.sort_by_key(|a| (!a.is_private(), a.is_link_local(), *a));
    let txt: BTreeMap<String, String> = info.get_properties().iter().map(|p| (p.key().to_ascii_lowercase(), p.val_str().to_owned())).collect();
    MdnsRecord {
        service_type: ty.to_owned(),
        instance,
        hostname: info.get_hostname().to_owned(),
        host: addrs.first().map(|a| a.to_string()).unwrap_or_default(),
        port: info.get_port(),
        txt,
    }
}

struct Stop(ServiceDaemon);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}
