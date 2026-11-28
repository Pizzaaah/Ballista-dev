use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::models::DeviceKind;
use super::hardware::DeckDevice;

const CORA_MAGIC: &[u8; 4] = b"\x43\x93\x8a\x41";
const FLAG_VERBATIM: u16 = 0x8000;
const FLAG_ACK_NAK: u16 = 0x0200;
const HID_OP_WRITE: u8 = 0x00;
const HID_OP_SEND_REPORT: u8 = 0x01;
const HID_OP_GET_REPORT: u8 = 0x02;

pub struct NetworkDeckClient {
    pub endpoint: String,
    pub kind: DeviceKind,
    pub child_port: u16,
    child_write_stream: Arc<Mutex<TcpStream>>,
    parent_stream: Arc<Mutex<TcpStream>>,
    input_rx: Mutex<Receiver<Vec<u8>>>,
    msg_id: AtomicU32,
    stop_flag: Arc<AtomicBool>,
}

impl NetworkDeckClient {
    pub fn connect(endpoint: &str, kind: DeviceKind) -> Result<Self, String> {
        let (host, parent_port) = if let Some(idx) = endpoint.find(':') {
            let (h, p) = endpoint.split_at(idx);
            let p_num = p[1..].parse::<u16>().unwrap_or(5343);
            (h.to_string(), p_num)
        } else {
            (endpoint.to_string(), 5343)
        };

        let parent_addr: SocketAddr = format!("{host}:{parent_port}")
            .parse()
            .map_err(|e| format!("Invalid parent endpoint address '{host}:{parent_port}': {e}"))?;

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
        let child_addr: SocketAddr = format!("{host}:{child_port}")
            .parse()
            .map_err(|e| format!("Invalid child endpoint address '{host}:{child_port}': {e}"))?;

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
        let parent_stream = Arc::new(Mutex::new(p_stream));
        let child_write_stream = Arc::new(Mutex::new(
            c_stream
                .try_clone()
                .map_err(|e| format!("Failed to clone child TCP write stream: {e}"))?,
        ));

        let (input_tx, input_rx) = channel::<Vec<u8>>();

        // 3. Parent Keepalive Background Loop
        {
            let p_sock = parent_stream.clone();
            let stop = stop_flag.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                while !stop.load(Ordering::SeqCst) {
                    let res = {
                        let mut guard = p_sock.lock().unwrap();
                        guard.read(&mut buf)
                    };
                    match res {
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
                                let mut guard = p_sock.lock().unwrap();
                                let _ = guard.write_all(&ack);
                                let _ = guard.flush();
                            }
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => {
                            // Normal read timeout, continue keepalive monitoring
                        }
                        Err(_) => {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(200));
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
                            // Remote closed connection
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
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => {
                            // Normal read timeout, check stop flag and continue
                        }
                        Err(_) => {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            });
        }

        let client = Self {
            endpoint: endpoint.to_string(),
            kind,
            child_port,
            child_write_stream,
            parent_stream,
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

    pub fn write_packet(&self, data: &[u8]) -> Result<(), String> {
        let mut pkt = Vec::with_capacity(16 + data.len());
        pkt.extend_from_slice(CORA_MAGIC);
        pkt.extend_from_slice(&FLAG_VERBATIM.to_le_bytes());
        pkt.push(HID_OP_WRITE);
        pkt.push(0x00);
        let mid = self.msg_id.fetch_add(1, Ordering::SeqCst);
        pkt.extend_from_slice(&mid.to_le_bytes());
        pkt.extend_from_slice(&(data.len() as u32).to_le_bytes());
        pkt.extend_from_slice(data);

        let mut stream = self.child_write_stream.lock().map_err(|e| e.to_string())?;
        stream
            .write_all(&pkt)
            .map_err(|e| format!("NetworkDeck write_packet failed: {e}"))?;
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
        if let Ok(guard) = self.parent_stream.lock() {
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
    fn write_packet(&self, data: &[u8]) -> Result<(), String> {
        self.write_packet(data)
    }

    fn send_feature_report(&self, data: &[u8]) -> Result<(), String> {
        self.send_feature_report(data)
    }

    fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String> {
        self.read_input_report(buf)
    }
}
