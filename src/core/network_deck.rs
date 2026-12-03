use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::models::{DeviceKind, WindowState};
use super::hardware::DeckDevice;

const CORA_MAGIC: &[u8; 4] = b"\x43\x93\x8a\x41";
const FLAG_VERBATIM: u16 = 0x8000;
const FLAG_ACK_NAK: u16 = 0x0200;
const HID_OP_WRITE: u8 = 0x00;
const HID_OP_SEND_REPORT: u8 = 0x01;
const HID_OP_GET_REPORT: u8 = 0x02;
pub const DEFAULT_NETWORK_DOCK_PORT: u16 = 5343;

/// Result of probing a live Elgato Network Dock (or Studio) over TCP 5343 via CORA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNetworkDock {
    pub endpoint: String,
    /// Detected docked Stream Deck model (`None` if the dock is powered on with no deck attached).
    pub kind: Option<DeviceKind>,
    pub model_name: String,
    pub pid: u16,
    pub serial: Option<String>,
}

/// Normalizes a user-provided endpoint string, appending `:5343` if no port was specified.
pub fn normalize_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(':') {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}:{DEFAULT_NETWORK_DOCK_PORT}"))
    }
}

/// Probes a single Elgato Network Dock endpoint via TCP 5343 using the CORA protocol.
/// Returns `Some(DiscoveredNetworkDock)` ONLY if the host is reachable and replies with a valid
/// CORA magic handshake (`0x43 0x93 0x8a 0x41`). Never fabricates offline/phantom devices.
pub fn probe_endpoint(endpoint: &str, connect_timeout: Duration) -> Option<DiscoveredNetworkDock> {
    let target = normalize_endpoint(endpoint)?;
    let addr: SocketAddr = target.to_socket_addrs().ok()?.next()?;

    let mut stream = TcpStream::connect_timeout(&addr, connect_timeout).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_nodelay(true);

    let mut init_buf = [0u8; 1024];
    let n_init = stream.read(&mut init_buf).ok()?;
    if n_init < 16 || &init_buf[0..4] != CORA_MAGIC {
        return None;
    }

    // 1. Send CORA ACK back to the dock
    let hid_op = init_buf[6];
    let msg_id = u32::from_le_bytes([init_buf[8], init_buf[9], init_buf[10], init_buf[11]]);
    let conn_no = if n_init > 21 { init_buf[21] } else { 0 };

    let mut ack_pkt = [0u8; 48];
    ack_pkt[0..4].copy_from_slice(CORA_MAGIC);
    ack_pkt[4..6].copy_from_slice(&FLAG_ACK_NAK.to_le_bytes());
    ack_pkt[6] = hid_op;
    ack_pkt[8..12].copy_from_slice(&msg_id.to_le_bytes());
    ack_pkt[12..16].copy_from_slice(&32u32.to_le_bytes());
    ack_pkt[16] = 3;
    ack_pkt[17] = 26;
    ack_pkt[18] = conn_no;

    if stream.write_all(&ack_pkt).is_err() {
        return None;
    }

    // 2. Query child device descriptor report (0x1c)
    let mut q_pkt = [0u8; 18];
    q_pkt[0..4].copy_from_slice(CORA_MAGIC);
    q_pkt[4..6].copy_from_slice(&0u16.to_le_bytes());
    q_pkt[6] = HID_OP_GET_REPORT;
    q_pkt[8..12].copy_from_slice(&1u32.to_le_bytes());
    q_pkt[12..16].copy_from_slice(&2u32.to_le_bytes());
    q_pkt[16] = 0x03;
    q_pkt[17] = 0x1c;

    let mut kind = None;
    let mut model_name = "No Stream Deck Docked".to_string();
    let mut pid = 0u16;
    let mut serial = None;

    if stream.write_all(&q_pkt).is_ok() {
        let mut resp_buf = [0u8; 2048];
        if let Ok(n_resp) = stream.read(&mut resp_buf) {
            if n_resp >= 48 && &resp_buf[0..4] == CORA_MAGIC {
                let payload = &resp_buf[16..n_resp];
                if payload.len() >= 30 {
                    let parsed_pid = u16::from_le_bytes([payload[28], payload[29]]);
                    pid = parsed_pid;
                    if payload.len() >= 125 {
                        let s_slice = &payload[94..125];
                        let s_len = s_slice.iter().position(|&b| b == 0).unwrap_or(s_slice.len());
                        let clean = String::from_utf8_lossy(&s_slice[..s_len]).trim().to_string();
                        if !clean.is_empty() {
                            serial = Some(clean);
                        }
                    }
                    if let Some((k, name)) = DeviceKind::from_usb_pid(parsed_pid) {
                        kind = Some(k);
                        model_name = name.to_string();
                    }
                }
            }
        }
    }

    let _ = stream.shutdown(Shutdown::Both);
    Some(DiscoveredNetworkDock {
        endpoint: target,
        kind,
        model_name,
        pid,
        serial,
    })
}

/// Enumerates candidate IPv4 host endpoints (`x.x.x.x:5343`) across all active non-loopback
/// local IPv4 subnets (capped to each interface's local /24 to guarantee sub-second scans).
fn collect_local_subnet_candidates() -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut local_ips: HashSet<Ipv4Addr> = HashSet::new();
    let mut subnets: Vec<(Ipv4Addr, u32)> = Vec::new();

    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
            let mut cur = ifap;
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let is_up = (flags & libc::IFF_UP) != 0;
                let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                if is_up && !is_loopback && !ifa.ifa_addr.is_null() {
                    if (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                        let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                        if !ip.is_loopback() && !ip.is_link_local() {
                            local_ips.insert(ip);
                            let mask = if !ifa.ifa_netmask.is_null() {
                                let msin = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                                u32::from_be(msin.sin_addr.s_addr)
                            } else {
                                0xFFFFFF00u32
                            };
                            // Cap scan scope to at most a /24 around the local interface IP
                            let effective_mask = mask | 0xFFFFFF00u32;
                            subnets.push((ip, effective_mask));
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ifap);
        }
    }

    // Always include persisted paired endpoints first (in case one sits on a routed VLAN/subnet)
    for ep in WindowState::load().paired_network_decks {
        if let Some(norm) = normalize_endpoint(&ep) {
            if seen.insert(norm.clone()) {
                candidates.push(norm);
            }
        }
    }

    for (ip, mask) in subnets {
        let ip_u32 = u32::from(ip);
        let network = ip_u32 & mask;
        let broadcast = network | !mask;
        let start = network.saturating_add(1);
        let end = broadcast.saturating_sub(1);
        for host in start..=end {
            let addr = Ipv4Addr::from(host);
            if local_ips.contains(&addr) {
                continue;
            }
            let ep = format!("{addr}:{DEFAULT_NETWORK_DOCK_PORT}");
            if seen.insert(ep.clone()) {
                candidates.push(ep);
            }
        }
    }

    candidates
}

/// Actively probes the local LAN concurrently for reachable Elgato Network Docks (TCP 5343).
/// Returns only live docks that pass the CORA protocol handshake.
pub fn discover_network_docks() -> Vec<DiscoveredNetworkDock> {
    let candidates = collect_local_subnet_candidates();
    if candidates.is_empty() {
        return Vec::new();
    }

    let candidates = Arc::new(candidates);
    let next_idx = Arc::new(AtomicUsize::new(0));
    let found = Arc::new(Mutex::new(Vec::<DiscoveredNetworkDock>::new()));
    let worker_count = candidates.len().min(48);

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let cands = candidates.clone();
        let idx = next_idx.clone();
        let out = found.clone();
        handles.push(thread::spawn(move || loop {
            let i = idx.fetch_add(1, Ordering::Relaxed);
            if i >= cands.len() {
                break;
            }
            if let Some(dock) = probe_endpoint(&cands[i], Duration::from_millis(200)) {
                out.lock().unwrap().push(dock);
            }
        }));
    }

    for h in handles {
        let _ = h.join();
    }

    let mut results = found.lock().unwrap().clone();
    results.sort_by(|a, b| a.endpoint.cmp(&b.endpoint));
    results.dedup_by(|a, b| a.endpoint == b.endpoint);
    results
}

const MAX_CORA_PAYLOAD_LEN: usize = 65_536;

pub struct NetworkDeckClient {
    child_write_stream: Arc<Mutex<TcpStream>>,
    parent_write_stream: Arc<Mutex<TcpStream>>,
    input_rx: Mutex<Receiver<Vec<u8>>>,
    msg_id: AtomicU32,
    stop_flag: Arc<AtomicBool>,
}

impl NetworkDeckClient {
    pub fn connect(endpoint: &str, _kind: DeviceKind) -> Result<Self, String> {
        let (host, parent_port) = if let Some(idx) = endpoint.find(':') {
            let (h, p) = endpoint.split_at(idx);
            let p_num = p[1..].parse::<u16>().unwrap_or(5343);
            (h.to_string(), p_num)
        } else {
            (endpoint.to_string(), 5343)
        };

        let parent_addr: SocketAddr = format!("{host}:{parent_port}")
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve parent endpoint '{host}:{parent_port}': {e}"))?
            .next()
            .ok_or_else(|| format!("No socket address resolved for '{host}:{parent_port}'"))?;

        // 1. Connect to Parent Dock port (5343)
        let mut p_stream = TcpStream::connect_timeout(&parent_addr, Duration::from_secs(3))
            .map_err(|e| format!("Failed to connect to network dock at {parent_addr}: {e}"))?;
        let _ = p_stream.set_nodelay(true);
        let _ = p_stream.set_read_timeout(Some(Duration::from_secs(4)));
        let _ = p_stream.set_write_timeout(Some(Duration::from_secs(3)));

        // Read initial keepalive from parent
        let mut init_buf = [0u8; 1024];
        let n_init = p_stream
            .read(&mut init_buf)
            .map_err(|e| format!("Network dock initial handshake failed on {parent_addr}: {e}"))?;

        if n_init < 16 || &init_buf[0..4] != CORA_MAGIC {
            return Err(format!(
                "Network dock on {parent_addr} did not reply with CORA protocol header"
            ));
        }

        // ACK parent keepalive
        let p_hid_op = init_buf[6];
        let p_msg_id = u32::from_le_bytes([init_buf[8], init_buf[9], init_buf[10], init_buf[11]]);
        let p_conn_no = if n_init > 21 { init_buf[21] } else { 0 };

        let mut p_ack = [0u8; 48];
        p_ack[0..4].copy_from_slice(CORA_MAGIC);
        p_ack[4..6].copy_from_slice(&FLAG_ACK_NAK.to_le_bytes());
        p_ack[6] = p_hid_op;
        p_ack[8..12].copy_from_slice(&p_msg_id.to_le_bytes());
        p_ack[12..16].copy_from_slice(&32u32.to_le_bytes());
        p_ack[16] = 3;
        p_ack[17] = 26;
        p_ack[18] = p_conn_no;
        p_stream
            .write_all(&p_ack)
            .map_err(|e| format!("Failed to ACK network dock parent: {e}"))?;
        let _ = p_stream.flush();

        // Query child descriptor report 0x1c to discover child TCP streaming port
        let mut q_pkt = [0u8; 18];
        q_pkt[0..4].copy_from_slice(CORA_MAGIC);
        q_pkt[4..6].copy_from_slice(&0u16.to_le_bytes());
        q_pkt[6] = HID_OP_GET_REPORT;
        q_pkt[8..12].copy_from_slice(&1u32.to_le_bytes());
        q_pkt[12..16].copy_from_slice(&2u32.to_le_bytes());
        q_pkt[16] = 0x03;
        q_pkt[17] = 0x1c;
        let _ = p_stream.write_all(&q_pkt);
        let _ = p_stream.flush();

        let mut child_port = 20001;
        let mut resp_buf = [0u8; 2048];
        if let Ok(n_resp) = p_stream.read(&mut resp_buf) {
            if n_resp >= 48 && &resp_buf[0..4] == CORA_MAGIC {
                let payload = &resp_buf[16..n_resp];
                if payload.len() >= 128 {
                    let port_val = u16::from_le_bytes([payload[126], payload[127]]);
                    if port_val > 0 {
                        child_port = port_val;
                    }
                }
            }
        }

        tracing::info!(
            "Network Dock {endpoint} connected on parent port {parent_port}; child streaming port is {child_port}"
        );

        // 2. Connect to Child Device port (e.g. 20001)
        let child_addr: SocketAddr = SocketAddr::new(parent_addr.ip(), child_port);

        let mut c_stream = TcpStream::connect_timeout(&child_addr, Duration::from_secs(3))
            .map_err(|e| format!("Failed to connect to docked Stream Deck at {child_addr}: {e}"))?;
        let _ = c_stream.set_nodelay(true);
        let _ = c_stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = c_stream.set_write_timeout(Some(Duration::from_secs(3)));

        // Read initial child keepalive if immediately available
        let mut c_init = [0u8; 1024];
        if let Ok(n_c_init) = c_stream.read(&mut c_init) {
            if n_c_init >= 16 && &c_init[0..4] == CORA_MAGIC {
                let c_hid_op = c_init[6];
                let c_msg_id = u32::from_le_bytes([c_init[8], c_init[9], c_init[10], c_init[11]]);
                let c_conn_no = if n_c_init > 21 { c_init[21] } else { 0 };

                let mut c_ack = [0u8; 48];
                c_ack[0..4].copy_from_slice(CORA_MAGIC);
                c_ack[4..6].copy_from_slice(&FLAG_ACK_NAK.to_le_bytes());
                c_ack[6] = c_hid_op;
                c_ack[8..12].copy_from_slice(&c_msg_id.to_le_bytes());
                c_ack[12..16].copy_from_slice(&32u32.to_le_bytes());
                c_ack[16] = 3;
                c_ack[17] = 26;
                c_ack[18] = c_conn_no;
                let _ = c_stream.write_all(&c_ack);
                let _ = c_stream.flush();
            }
        }
        let _ = c_stream.set_read_timeout(Some(Duration::from_millis(500)));

        let stop_flag = Arc::new(AtomicBool::new(false));
        let parent_write_stream = Arc::new(Mutex::new(
            p_stream
                .try_clone()
                .map_err(|e| format!("Failed to clone parent TCP write stream: {e}"))?,
        ));
        let child_write_stream = Arc::new(Mutex::new(
            c_stream
                .try_clone()
                .map_err(|e| format!("Failed to clone child TCP write stream: {e}"))?,
        ));

        let (input_tx, input_rx) = channel::<Vec<u8>>();

        // 3. Parent Keepalive Background Loop (dedicated read handle so stop() never blocks on read_timeout)
        {
            let mut p_read = p_stream;
            let p_write = parent_write_stream.clone();
            let stop = stop_flag.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                while !stop.load(Ordering::SeqCst) {
                    match p_read.read(&mut buf) {
                        Ok(0) => {
                            // Remote dock closed parent socket cleanly
                            stop.store(true, Ordering::SeqCst);
                            break;
                        }
                        Ok(n) if n >= 16 && &buf[0..4] == CORA_MAGIC => {
                            let p_len = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
                            if n >= 16 + p_len && p_len >= 6 && buf[16] == 1 && buf[17] == 10 {
                                // Keepalive heartbeat: reply with ACK
                                let mut ack = [0u8; 48];
                                ack[0..4].copy_from_slice(CORA_MAGIC);
                                ack[4..6].copy_from_slice(&FLAG_ACK_NAK.to_le_bytes());
                                ack[6] = buf[6];
                                ack[8..12].copy_from_slice(&buf[8..12]);
                                ack[12..16].copy_from_slice(&32u32.to_le_bytes());
                                ack[16] = 3;
                                ack[17] = 26;
                                ack[18] = buf[21];
                                if let Ok(mut guard) = p_write.lock() {
                                    if guard.write_all(&ack).is_err() {
                                        stop.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                    let _ = guard.flush();
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::TimedOut
                                || e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted =>
                        {
                            // Normal read timeout, continue keepalive monitoring
                        }
                        Err(_) => {
                            // Fatal socket error (ConnectionReset / BrokenPipe / EBADF) — exit cleanly
                            stop.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            });
        }

        // 4. Child Socket Inbound Loop (Keepalives + Input Reports)
        {
            let mut read_stream = c_stream;
            let write_stream = child_write_stream.clone();
            let stop = stop_flag.clone();
            thread::spawn(move || {
                let mut recv_buf = Vec::with_capacity(4096);
                let mut chunk = [0u8; 2048];

                while !stop.load(Ordering::SeqCst) {
                    match read_stream.read(&mut chunk) {
                        Ok(0) => {
                            // Remote closed connection — mark disconnected so hotplug/recovery notices
                            stop.store(true, Ordering::SeqCst);
                            break;
                        }
                        Ok(n) => {
                            recv_buf.extend_from_slice(&chunk[..n]);

                            // Process complete CORA frames
                            while recv_buf.len() >= 16 {
                                if &recv_buf[0..4] != CORA_MAGIC {
                                    if let Some(idx) = recv_buf.windows(4).position(|w| w == CORA_MAGIC) {
                                        recv_buf.drain(..idx);
                                        if recv_buf.len() < 16 {
                                            break;
                                        }
                                    } else {
                                        let keep = recv_buf.len().saturating_sub(3);
                                        recv_buf.drain(..keep);
                                        break;
                                    }
                                }

                                let payload_len = u32::from_le_bytes([
                                    recv_buf[12],
                                    recv_buf[13],
                                    recv_buf[14],
                                    recv_buf[15],
                                ]) as usize;

                                if payload_len > MAX_CORA_PAYLOAD_LEN {
                                    // Corrupt header — skip magic bytes and resync
                                    recv_buf.drain(..4);
                                    continue;
                                }

                                if recv_buf.len() < 16 + payload_len {
                                    break;
                                }

                                let hid_op = recv_buf[6];
                                let msg_id_bytes = [recv_buf[8], recv_buf[9], recv_buf[10], recv_buf[11]];
                                let payload = recv_buf[16..16 + payload_len].to_vec();
                                recv_buf.drain(..16 + payload_len);

                                if payload.len() >= 6 && payload[0] == 1 && payload[1] == 10 {
                                    // Child keepalive heartbeat: reply with ACK
                                    let mut ack = [0u8; 48];
                                    ack[0..4].copy_from_slice(CORA_MAGIC);
                                    ack[4..6].copy_from_slice(&FLAG_ACK_NAK.to_le_bytes());
                                    ack[6] = hid_op;
                                    ack[8..12].copy_from_slice(&msg_id_bytes);
                                    ack[12..16].copy_from_slice(&32u32.to_le_bytes());
                                    ack[16] = 3;
                                    ack[17] = 26;
                                    ack[18] = payload[5];
                                    if let Ok(mut guard) = write_stream.lock() {
                                        let _ = guard.write_all(&ack);
                                        let _ = guard.flush();
                                    }
                                } else if !payload.is_empty() && payload[0] == 0x01 {
                                    // Input report from Stream Deck keys/dials/touchscreen
                                    let _ = input_tx.send(payload);
                                }
                            }
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::TimedOut
                                || e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted =>
                        {
                            // Normal read timeout, check stop flag and continue
                        }
                        Err(_) => {
                            // Fatal socket error — mark disconnected and exit cleanly
                            stop.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            });
        }

        let client = Self {
            child_write_stream,
            parent_write_stream,
            input_rx: Mutex::new(input_rx),
            msg_id: AtomicU32::new(1),
            stop_flag,
        };

        // Send Reset feature report [0x03, 0x02] to clear the Network Dock DHCP/Setup screen!
        let _ = client.send_feature_report(&[0x03, 0x02]);
        // Set initial 100% brightness
        let _ = client.send_feature_report(&[0x03, 0x08, 100]);

        Ok(client)
    }

    pub fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
        if packets.is_empty() {
            return Ok(());
        }
        let mut stream = self.child_write_stream.lock().map_err(|e| e.to_string())?;
        let total_cap: usize = packets.iter().map(|p| 16 + p.len()).sum();
        let mut batch = Vec::with_capacity(total_cap);
        for data in packets {
            batch.extend_from_slice(CORA_MAGIC);
            batch.extend_from_slice(&FLAG_VERBATIM.to_le_bytes());
            batch.push(HID_OP_WRITE);
            batch.push(0x00);
            let mid = self.msg_id.fetch_add(1, Ordering::SeqCst);
            batch.extend_from_slice(&mid.to_le_bytes());
            batch.extend_from_slice(&(data.len() as u32).to_le_bytes());
            batch.extend_from_slice(data);
        }
        stream
            .write_all(&batch)
            .map_err(|e| format!("NetworkDeck write_packets failed: {e}"))?;
        let _ = stream.flush();
        Ok(())
    }

    pub fn send_feature_report(&self, data: &[u8]) -> Result<(), String> {
        let mut pkt = Vec::with_capacity(16 + data.len());
        pkt.extend_from_slice(CORA_MAGIC);
        pkt.extend_from_slice(&FLAG_VERBATIM.to_le_bytes());
        pkt.push(HID_OP_SEND_REPORT);
        pkt.push(0x00);
        let mid = self.msg_id.fetch_add(1, Ordering::SeqCst);
        pkt.extend_from_slice(&mid.to_le_bytes());
        pkt.extend_from_slice(&(data.len() as u32).to_le_bytes());
        pkt.extend_from_slice(data);

        let mut stream = self.child_write_stream.lock().map_err(|e| e.to_string())?;
        stream
            .write_all(&pkt)
            .map_err(|e| format!("NetworkDeck send_feature_report failed: {e}"))?;
        let _ = stream.flush();
        Ok(())
    }

    pub fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String> {
        let rx = self.input_rx.lock().unwrap();
        match rx.recv_timeout(Duration::from_millis(5)) {
            Ok(payload) => {
                let copy_len = payload.len().min(buf.len());
                buf[..copy_len].copy_from_slice(&payload[..copy_len]);
                Ok(copy_len)
            }
            Err(RecvTimeoutError::Timeout) => Ok(0),
            Err(RecvTimeoutError::Disconnected) => {
                Err("Docked Stream Deck TCP input stream disconnected".to_string())
            }
        }
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.child_write_stream.lock() {
            let _ = guard.shutdown(Shutdown::Both);
        }
        if let Ok(guard) = self.parent_write_stream.lock() {
            let _ = guard.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for NetworkDeckClient {
    fn drop(&mut self) {
        self.stop();
    }
}

impl DeckDevice for NetworkDeckClient {
    fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
        self.write_packets(packets)
    }

    fn send_feature_report(&self, data: &[u8]) -> Result<(), String> {
        self.send_feature_report(data)
    }

    fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String> {
        self.read_input_report(buf)
    }

    fn is_blocking_read(&self) -> bool {
        true
    }

    fn is_alive(&self) -> bool {
        !self.stop_flag.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_endpoint_handles_blank_bare_ip_and_explicit_port() {
        assert_eq!(normalize_endpoint(""), None);
        assert_eq!(normalize_endpoint("   "), None);
        assert_eq!(
            normalize_endpoint("192.168.50.223"),
            Some("192.168.50.223:5343".to_string())
        );
        assert_eq!(
            normalize_endpoint(" 192.168.50.223:5343 "),
            Some("192.168.50.223:5343".to_string())
        );
    }

    #[test]
    fn probe_endpoint_returns_none_for_closed_port_never_fabricates_device() {
        // Port 1 on loopback is guaranteed closed/refused; probe must return None (never a fake XL)
        let res = probe_endpoint("127.0.0.1:1", Duration::from_millis(100));
        assert_eq!(res, None);
    }
}
