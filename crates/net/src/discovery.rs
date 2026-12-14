//! Finding other DualVoice machines on the local network.
//!
//! Every machine broadcasts a small announcement (name, key fingerprint, voice
//! port) every two seconds on each network interface. Announcements are not
//! authenticated: they only tell the application where to try a handshake.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dualvoice_core::identity::Fingerprint;
use dualvoice_core::wire::{self, Announcement, Datagram};
use socket2::{Domain, Protocol, Socket, Type};

/// How often a machine announces itself.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(2);
/// A machine not heard for this long is considered gone.
const EXPIRE_AFTER: Duration = Duration::from_secs(7);
/// Upper bound on remembered machines, so a flood cannot exhaust memory.
const MAX_PEERS: usize = 256;

/// A machine seen on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// Name chosen by its user.
    pub name: String,
    /// Fingerprint of its public key (not verified until a handshake).
    pub fingerprint: Fingerprint,
    /// Where to send voice traffic.
    pub addr: SocketAddr,
}

#[derive(Debug)]
struct Seen {
    info: PeerInfo,
    at: Instant,
}

/// The machines currently announcing themselves. Cheap to clone and share.
#[derive(Debug, Clone, Default)]
pub struct PeerTable {
    inner: Arc<Mutex<Vec<Seen>>>,
}

impl PeerTable {
    /// Creates an empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Machines heard recently, sorted by name.
    pub fn snapshot(&self) -> Vec<PeerInfo> {
        let mut peers: Vec<PeerInfo> = self.lock().iter().map(|seen| seen.info.clone()).collect();
        peers.sort_by_key(|peer| peer.name.to_lowercase());
        peers
    }

    /// The machine announcing from this address, if any.
    pub fn by_ip(&self, ip: IpAddr) -> Option<PeerInfo> {
        self.lock()
            .iter()
            .find(|seen| seen.info.addr.ip() == ip)
            .map(|seen| seen.info.clone())
    }

    /// Records an announcement.
    pub fn record(&self, info: PeerInfo, now: Instant) {
        let mut peers = self.lock();
        peers.retain(|seen| now.saturating_duration_since(seen.at) < EXPIRE_AFTER);
        if let Some(existing) = peers
            .iter_mut()
            .find(|seen| seen.info.fingerprint == info.fingerprint)
        {
            existing.info = info;
            existing.at = now;
        } else if peers.len() < MAX_PEERS {
            peers.push(Seen { info, at: now });
        }
    }

    fn prune(&self, now: Instant) {
        self.lock()
            .retain(|seen| now.saturating_duration_since(seen.at) < EXPIRE_AFTER);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Seen>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the discovery thread needs.
#[derive(Debug, Clone)]
pub struct DiscoveryConfig {
    /// UDP port used for announcements (same on every machine).
    pub port: u16,
    /// Voice port announced to the others.
    pub audio_port: u16,
    /// Our own fingerprint, to ignore our own announcements.
    pub fingerprint: Fingerprint,
    /// Our name, which the user can change at any time.
    pub name: Arc<Mutex<String>>,
    /// Address to bind (`0.0.0.0` in the application).
    pub bind: Ipv4Addr,
    /// Extra destinations besides the broadcast addresses (used by tests).
    pub extra_targets: Vec<SocketAddr>,
}

/// A running discovery service. Stops when dropped.
#[derive(Debug)]
pub struct Discovery {
    table: PeerTable,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Discovery {
    /// Starts announcing and listening.
    pub fn start(config: DiscoveryConfig) -> std::io::Result<Self> {
        let socket = bind(config.bind, config.port)?;
        let table = PeerTable::new();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("dv-discovery".to_string())
            .spawn({
                let table = table.clone();
                let stop = stop.clone();
                move || run(&socket, &config, &table, &stop)
            })?;
        Ok(Self {
            table,
            stop,
            thread: Some(thread),
        })
    }

    /// The machines currently visible.
    pub fn peers(&self) -> PeerTable {
        self.table.clone()
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn bind(address: Ipv4Addr, port: u16) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.bind(&SocketAddr::new(IpAddr::V4(address), port).into())?;
    let socket: UdpSocket = socket.into();
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    Ok(socket)
}

/// Broadcast addresses of every active IPv4 network, plus the global one.
fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), port)];
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for interface in interfaces {
            if interface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = interface.addr
                && let Some(broadcast) = v4.broadcast
            {
                let target = SocketAddr::new(IpAddr::V4(broadcast), port);
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
    }
    targets
}

fn run(socket: &UdpSocket, config: &DiscoveryConfig, table: &PeerTable, stop: &AtomicBool) {
    let mut last_announce: Option<Instant> = None;
    let mut buffer = [0u8; wire::MAX_DATAGRAM];
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if last_announce.is_none_or(|at| now.saturating_duration_since(at) >= ANNOUNCE_EVERY) {
            last_announce = Some(now);
            // Interfaces change (Wi-Fi, VPN, cable): look again each time.
            let mut targets = broadcast_targets(config.port);
            targets.extend(config.extra_targets.iter().copied());
            announce(socket, config, &targets);
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                let Some(datagram) = buffer.get(..length) else {
                    continue;
                };
                if let Ok(Datagram::Announce(announcement)) = wire::parse(datagram)
                    && announcement.fingerprint != config.fingerprint
                {
                    table.record(
                        PeerInfo {
                            name: announcement.name,
                            fingerprint: announcement.fingerprint,
                            addr: SocketAddr::new(from.ip(), announcement.audio_port),
                        },
                        Instant::now(),
                    );
                }
            }
            Err(_) => {
                // Timeouts are the normal idle case; other errors (such as a
                // reset caused by an unreachable target on Windows) are harmless.
            }
        }
        table.prune(Instant::now());
    }
}

fn announce(socket: &UdpSocket, config: &DiscoveryConfig, targets: &[SocketAddr]) {
    let name = config
        .name
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let announcement = Announcement {
        name,
        fingerprint: config.fingerprint,
        audio_port: config.audio_port,
    };
    let mut buffer = [0u8; wire::MAX_DATAGRAM];
    let Ok(length) = wire::encode_announcement(&announcement, &mut buffer) else {
        return;
    };
    let Some(bytes) = buffer.get(..length) else {
        return;
    };
    for target in targets {
        let _ = socket.send_to(bytes, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dualvoice_core::identity::Identity;

    fn start(name: &str, port: u16, audio_port: u16, peer_port: u16) -> (Discovery, Fingerprint) {
        let identity = Identity::generate().unwrap();
        let fingerprint = identity.fingerprint();
        let discovery = Discovery::start(DiscoveryConfig {
            port,
            audio_port,
            fingerprint,
            name: Arc::new(Mutex::new(name.to_string())),
            bind: Ipv4Addr::LOCALHOST,
            extra_targets: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), peer_port)],
        })
        .unwrap();
        (discovery, fingerprint)
    }

    fn wait_for(table: &PeerTable, count: usize) -> Vec<PeerInfo> {
        for _ in 0..100 {
            let peers = table.snapshot();
            if peers.len() == count {
                return peers;
            }
            thread::sleep(Duration::from_millis(50));
        }
        table.snapshot()
    }

    #[test]
    fn two_machines_see_each_other_but_not_themselves() {
        let (a, fa) = start("Bureau", 41_001, 41_002, 41_003);
        let (b, fb) = start("Salon", 41_003, 41_004, 41_001);
        let seen_by_a = wait_for(&a.peers(), 1);
        let seen_by_b = wait_for(&b.peers(), 1);
        assert_eq!(seen_by_a.len(), 1, "{seen_by_a:?}");
        assert_eq!(seen_by_a[0].name, "Salon");
        assert_eq!(seen_by_a[0].fingerprint, fb);
        assert_eq!(seen_by_a[0].addr.port(), 41_004);
        assert_eq!(seen_by_b.len(), 1);
        assert_eq!(seen_by_b[0].name, "Bureau");
        assert_eq!(seen_by_b[0].fingerprint, fa);
    }

    #[test]
    fn same_name_on_two_machines_is_not_a_problem() {
        let (a, _) = start("PC", 41_011, 41_012, 41_013);
        let (b, _) = start("PC", 41_013, 41_014, 41_011);
        assert_eq!(wait_for(&a.peers(), 1).len(), 1);
        assert_eq!(wait_for(&b.peers(), 1).len(), 1);
    }

    #[test]
    fn the_table_forgets_machines_and_bounds_its_size() {
        let table = PeerTable::new();
        let long_ago = Instant::now();
        let identity = Identity::generate().unwrap();
        let info = PeerInfo {
            name: "X".to_string(),
            fingerprint: identity.fingerprint(),
            addr: "10.0.0.2:39472".parse().unwrap(),
        };
        table.record(info.clone(), long_ago);
        assert_eq!(table.snapshot().len(), 1);
        table.prune(long_ago + EXPIRE_AFTER + Duration::from_secs(1));
        assert!(table.snapshot().is_empty());

        for n in 0..(MAX_PEERS + 50) {
            let mut bytes = [0u8; 10];
            bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
            table.record(
                PeerInfo {
                    fingerprint: Fingerprint::from_bytes(bytes),
                    ..info.clone()
                },
                Instant::now(),
            );
        }
        assert_eq!(table.snapshot().len(), MAX_PEERS);
    }

    #[test]
    fn garbage_on_the_discovery_port_is_ignored() {
        let (a, _) = start("Bureau", 41_021, 41_022, 41_099);
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        for seed in 0..100u8 {
            let bytes: Vec<u8> = (0..seed).map(|i| i.wrapping_mul(seed)).collect();
            let _ = socket.send_to(&bytes, "127.0.0.1:41021");
        }
        thread::sleep(Duration::from_millis(400));
        assert!(a.peers().snapshot().is_empty());
    }
}
