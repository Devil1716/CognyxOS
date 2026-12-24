use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};
use spin::Mutex;

use crate::{e1000, interrupts};

pub const LOCAL_IP: [u8; 4] = [10, 0, 2, 15];
pub const NETMASK: [u8; 4] = [255, 255, 255, 0];
pub const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];

const ETH_TYPE_ARP: u16 = 0x0806;
const ETH_TYPE_IPV4: u16 = 0x0800;

const IP_PROTO_ICMP: u8 = 1;
const IP_PROTO_TCP: u8 = 6;

const TCP_FIN: u8 = 0x01;
const TCP_SYN: u8 = 0x02;
const TCP_RST: u8 = 0x04;
const TCP_PSH: u8 = 0x08;
const TCP_ACK: u8 = 0x10;

static ARP_TABLE: Mutex<BTreeMap<[u8; 4], [u8; 6]>> = Mutex::new(BTreeMap::new());
static NEXT_EPHEMERAL_PORT: AtomicU16 = AtomicU16::new(49152);
static NEXT_IP_ID: AtomicU16 = AtomicU16::new(1);

pub fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

pub fn format_ip(ip: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let mut parts = [0u8; 4];
    let mut idx = 0;
    for part in s.trim().split('.') {
        if idx >= 4 {
            return None;
        }
        parts[idx] = part.parse::<u8>().ok()?;
        idx += 1;
    }
    if idx == 4 { Some(parts) } else { None }
}

fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        let word = u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        sum += word;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn tcp_checksum(src_ip: [u8; 4], dst_ip: [u8; 4], tcp_segment: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    sum += u16::from_be_bytes([src_ip[0], src_ip[1]]) as u32;
    sum += u16::from_be_bytes([src_ip[2], src_ip[3]]) as u32;
    sum += u16::from_be_bytes([dst_ip[0], dst_ip[1]]) as u32;
    sum += u16::from_be_bytes([dst_ip[2], dst_ip[3]]) as u32;
    sum += IP_PROTO_TCP as u32;
    sum += tcp_segment.len() as u32;

    let mut i = 0;
    while i + 1 < tcp_segment.len() {
        sum += u16::from_be_bytes([tcp_segment[i], tcp_segment[i + 1]]) as u32;
        i += 2;
    }
    if i < tcp_segment.len() {
        sum += (tcp_segment[i] as u32) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn send_eth_frame(dst_mac: [u8; 6], ethertype: u16, payload: &[u8]) -> Result<(), &'static str> {
    let src_mac = e1000::stats().mac;
    let mut frame = Vec::with_capacity(14 + payload.len().max(46));
    frame.extend_from_slice(&dst_mac);
    frame.extend_from_slice(&src_mac);
    frame.extend_from_slice(&ethertype.to_be_bytes());
    frame.extend_from_slice(payload);
    while frame.len() < 60 {
        frame.push(0);
    }
    e1000::send_frame(&frame)
}

fn send_arp_request(target_ip: [u8; 4]) -> Result<(), &'static str> {
    let src_mac = e1000::stats().mac;
    let mut pkt = [0u8; 28];
    pkt[0..2].copy_from_slice(&1u16.to_be_bytes()); // Ethernet
    pkt[2..4].copy_from_slice(&ETH_TYPE_IPV4.to_be_bytes());
    pkt[4] = 6; // HLEN
    pkt[5] = 4; // PLEN
    pkt[6..8].copy_from_slice(&1u16.to_be_bytes()); // Request
    pkt[8..14].copy_from_slice(&src_mac);
    pkt[14..18].copy_from_slice(&LOCAL_IP);
    pkt[18..24].copy_from_slice(&[0; 6]);
    pkt[24..28].copy_from_slice(&target_ip);
    send_eth_frame([0xFF; 6], ETH_TYPE_ARP, &pkt)
}

fn send_arp_reply(dst_mac: [u8; 6], dst_ip: [u8; 4]) -> Result<(), &'static str> {
    let src_mac = e1000::stats().mac;
    let mut pkt = [0u8; 28];
    pkt[0..2].copy_from_slice(&1u16.to_be_bytes());
    pkt[2..4].copy_from_slice(&ETH_TYPE_IPV4.to_be_bytes());
    pkt[4] = 6;
    pkt[5] = 4;
    pkt[6..8].copy_from_slice(&2u16.to_be_bytes()); // Reply
    pkt[8..14].copy_from_slice(&src_mac);
    pkt[14..18].copy_from_slice(&LOCAL_IP);
    pkt[18..24].copy_from_slice(&dst_mac);
    pkt[24..28].copy_from_slice(&dst_ip);
    send_eth_frame(dst_mac, ETH_TYPE_ARP, &pkt)
}

fn send_ipv4(dst_mac: [u8; 6], dst_ip: [u8; 4], proto: u8, payload: &[u8]) -> Result<(), &'static str> {
    let total_len = (20 + payload.len()) as u16;
    let ip_id = NEXT_IP_ID.fetch_add(1, Ordering::Relaxed);
    let mut pkt = Vec::with_capacity(total_len as usize);
    pkt.push(0x45); // IPv4, IHL=5
    pkt.push(0x00); // DSCP/ECN
    pkt.extend_from_slice(&total_len.to_be_bytes());
    pkt.extend_from_slice(&ip_id.to_be_bytes());
    pkt.extend_from_slice(&0x4000u16.to_be_bytes()); // Don't Fragment
    pkt.push(64); // TTL
    pkt.push(proto);
    pkt.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    pkt.extend_from_slice(&LOCAL_IP);
    pkt.extend_from_slice(&dst_ip);

    let csum = internet_checksum(&pkt[..20]);
    pkt[10..12].copy_from_slice(&csum.to_be_bytes());
    pkt.extend_from_slice(payload);

    send_eth_frame(dst_mac, ETH_TYPE_IPV4, &pkt)
}

fn handle_arp(payload: &[u8]) {
    if payload.len() < 28 {
        return;
    }
    let op = u16::from_be_bytes([payload[6], payload[7]]);
    let mut sender_mac = [0u8; 6];
    sender_mac.copy_from_slice(&payload[8..14]);
    let mut sender_ip = [0u8; 4];
    sender_ip.copy_from_slice(&payload[14..18]);
    let mut target_ip = [0u8; 4];
    target_ip.copy_from_slice(&payload[24..28]);

    ARP_TABLE.lock().insert(sender_ip, sender_mac);

    if op == 1 && target_ip == LOCAL_IP {
        let _ = send_arp_reply(sender_mac, sender_ip);
    }
}

fn next_hop(dst_ip: [u8; 4]) -> [u8; 4] {
    let same_subnet = (0..4).all(|i| (dst_ip[i] & NETMASK[i]) == (LOCAL_IP[i] & NETMASK[i]));
    if same_subnet { dst_ip } else { GATEWAY_IP }
}

/// Poll any pending frames (handling ARP and unsolicited ICMP Echo Requests).
pub fn poll_background() {
    while let Some(frame) = e1000::recv_frame() {
        if frame.len() < 14 {
            continue;
        }
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        if ethertype == ETH_TYPE_ARP {
            handle_arp(&frame[14..]);
        } else if ethertype == ETH_TYPE_IPV4 && frame.len() >= 34 {
            let ip = &frame[14..];
            let ihl = ((ip[0] & 0x0F) as usize) * 4;
            if ip[9] == IP_PROTO_ICMP && ip.len() >= ihl + 8 {
                let icmp = &ip[ihl..];
                if icmp[0] == 8 {
                    // Echo Request -> send Echo Reply
                    let mut src_ip = [0u8; 4];
                    src_ip.copy_from_slice(&ip[12..16]);
                    let mut src_mac = [0u8; 6];
                    src_mac.copy_from_slice(&frame[6..12]);
                    let total_len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
                    let icmp_len = total_len.saturating_sub(ihl).min(icmp.len());
                    let mut reply = icmp[..icmp_len].to_vec();
                    reply[0] = 0; // Echo Reply
                    reply[2] = 0;
                    reply[3] = 0;
                    let csum = internet_checksum(&reply);
                    reply[2..4].copy_from_slice(&csum.to_be_bytes());
                    let _ = send_ipv4(src_mac, src_ip, IP_PROTO_ICMP, &reply);
                }
            }
        }
    }
}

pub fn resolve_mac(dst_ip: [u8; 4]) -> Result<[u8; 6], &'static str> {
    let hop = next_hop(dst_ip);
    if let Some(&mac) = ARP_TABLE.lock().get(&hop) {
        return Ok(mac);
    }

    for _attempt in 0..3 {
        send_arp_request(hop)?;
        let start = interrupts::ticks();
        while interrupts::ticks().saturating_sub(start) < 12 {
            poll_background();
            if let Some(&mac) = ARP_TABLE.lock().get(&hop) {
                return Ok(mac);
            }
            for _ in 0..2000 {
                core::hint::spin_loop();
            }
        }
    }
    Err("ARP resolution timed out")
}

pub struct PingReply {
    pub seq: u16,
    pub bytes: usize,
    pub ttl: u8,
    pub rtt_ms: u64,
}

pub fn ping(dst_ip: [u8; 4], count: usize) -> Result<Vec<PingReply>, &'static str> {
    if !e1000::stats().present {
        return Err("no e1000 NIC detected");
    }
    let dst_mac = resolve_mac(dst_ip)?;
    let mut replies = Vec::new();
    let ident: u16 = 0xC06E;

    for seq in 1..=(count as u16) {
        let mut icmp = vec![0u8; 40]; // 8-byte header + 32-byte payload
        icmp[0] = 8; // Echo Request
        icmp[1] = 0;
        icmp[4..6].copy_from_slice(&ident.to_be_bytes());
        icmp[6..8].copy_from_slice(&seq.to_be_bytes());
        let payload = b"COGNYX-OS-ICMP-ECHO-v0.3.0-TEST!";
        icmp[8..40].copy_from_slice(payload);
        let csum = internet_checksum(&icmp);
        icmp[2..4].copy_from_slice(&csum.to_be_bytes());

        let t0 = interrupts::ticks();
        let mut spin_iters: u64 = 0;
        send_ipv4(dst_mac, dst_ip, IP_PROTO_ICMP, &icmp)?;

        let mut got = false;
        while interrupts::ticks().saturating_sub(t0) < 25 {
            if let Some(frame) = e1000::recv_frame() {
                if frame.len() < 14 {
                    continue;
                }
                let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
                if ethertype == ETH_TYPE_ARP {
                    handle_arp(&frame[14..]);
                    continue;
                }
                if ethertype == ETH_TYPE_IPV4 && frame.len() >= 34 {
                    let ip = &frame[14..];
                    let ihl = ((ip[0] & 0x0F) as usize) * 4;
                    if ip[9] == IP_PROTO_ICMP && ip.len() >= ihl + 8 {
                        let r_icmp = &ip[ihl..];
                        let r_type = r_icmp[0];
                        let r_id = u16::from_be_bytes([r_icmp[4], r_icmp[5]]);
                        let r_seq = u16::from_be_bytes([r_icmp[6], r_icmp[7]]);
                        if r_type == 0 && r_id == ident && r_seq == seq {
                            let total_len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
                            let tick_diff = interrupts::ticks().saturating_sub(t0);
                            let rtt_ms = if tick_diff == 0 {
                                (spin_iters / 500).max(1)
                            } else {
                                tick_diff * 55
                            };
                            replies.push(PingReply {
                                seq,
                                bytes: total_len.saturating_sub(ihl),
                                ttl: ip[8],
                                rtt_ms,
                            });
                            got = true;
                            break;
                        }
                    }
                }
            }
            spin_iters += 1;
            core::hint::spin_loop();
        }
        if !got {
            // Brief pause before next attempt
        }
    }

    Ok(replies)
}

fn send_tcp_segment(
    dst_mac: [u8; 6],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    payload: &[u8],
) -> Result<(), &'static str> {
    let mut seg = Vec::with_capacity(20 + payload.len());
    seg.extend_from_slice(&src_port.to_be_bytes());
    seg.extend_from_slice(&dst_port.to_be_bytes());
    seg.extend_from_slice(&seq.to_be_bytes());
    seg.extend_from_slice(&ack.to_be_bytes());
    seg.push(0x50); // Data offset = 5 (20 bytes)
    seg.push(flags);
    seg.extend_from_slice(&65535u16.to_be_bytes()); // Window size
    seg.extend_from_slice(&0u16.to_be_bytes()); // Checksum placeholder
    seg.extend_from_slice(&0u16.to_be_bytes()); // Urgent pointer
    seg.extend_from_slice(payload);

    let csum = tcp_checksum(LOCAL_IP, dst_ip, &seg);
    seg[16..18].copy_from_slice(&csum.to_be_bytes());

    send_ipv4(dst_mac, dst_ip, IP_PROTO_TCP, &seg)
}

/// Real TCP/IP HTTP/1.1 POST from inside the bare-metal kernel.
pub fn tcp_http_post(
    dst_ip: [u8; 4],
    dst_port: u16,
    path: &str,
    host_header: &str,
    json_body: &str,
) -> Result<String, String> {
    if !e1000::stats().present {
        return Err("no e1000 NIC detected".to_string());
    }
    let dst_mac = resolve_mac(dst_ip).map_err(|e| e.to_string())?;

    let src_port = NEXT_EPHEMERAL_PORT.fetch_add(1, Ordering::Relaxed);
    let mut snd_nxt: u32 = 0x1000_0000u32.wrapping_add((interrupts::ticks() as u32) * 1337);
    let mut rcv_nxt: u32 = 0;

    // 1. Send SYN
    send_tcp_segment(dst_mac, dst_ip, src_port, dst_port, snd_nxt, 0, TCP_SYN, &[])
        .map_err(|e| e.to_string())?;
    snd_nxt = snd_nxt.wrapping_add(1);

    // 2. Wait for SYN-ACK
    let mut established = false;
    let t_syn = interrupts::ticks();
    while interrupts::ticks().saturating_sub(t_syn) < 40 {
        if let Some(frame) = e1000::recv_frame() {
            if frame.len() < 14 {
                continue;
            }
            let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
            if ethertype == ETH_TYPE_ARP {
                handle_arp(&frame[14..]);
                continue;
            }
            if ethertype == ETH_TYPE_IPV4 && frame.len() >= 34 {
                let ip = &frame[14..];
                let ihl = ((ip[0] & 0x0F) as usize) * 4;
                if ip[9] == IP_PROTO_TCP && ip.len() >= ihl + 20 {
                    let tcp = &ip[ihl..];
                    let sp = u16::from_be_bytes([tcp[0], tcp[1]]);
                    let dp = u16::from_be_bytes([tcp[2], tcp[3]]);
                    let r_seq = u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]);
                    let r_ack = u32::from_be_bytes([tcp[8], tcp[9], tcp[10], tcp[11]]);
                    let flags = tcp[13];
                    if sp == dst_port && dp == src_port {
                        if (flags & TCP_RST) != 0 {
                            return Err("TCP connection refused (RST)".to_string());
                        }
                        if (flags & (TCP_SYN | TCP_ACK)) == (TCP_SYN | TCP_ACK) && r_ack == snd_nxt {
                            rcv_nxt = r_seq.wrapping_add(1);
                            send_tcp_segment(
                                dst_mac, dst_ip, src_port, dst_port, snd_nxt, rcv_nxt, TCP_ACK, &[],
                            )
                            .map_err(|e| e.to_string())?;
                            established = true;
                            break;
                        }
                    }
                }
            }
        }
        core::hint::spin_loop();
    }

    if !established {
        return Err("TCP handshake timed out".to_string());
    }

    // 3. Send HTTP POST request
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        path,
        host_header,
        json_body.len(),
        json_body
    );
    let req_bytes = req.as_bytes();
    for chunk in req_bytes.chunks(1400) {
        send_tcp_segment(
            dst_mac,
            dst_ip,
            src_port,
            dst_port,
            snd_nxt,
            rcv_nxt,
            TCP_PSH | TCP_ACK,
            chunk,
        )
        .map_err(|e| e.to_string())?;
        snd_nxt = snd_nxt.wrapping_add(chunk.len() as u32);
    }

    // 4. Receive HTTP response until FIN/RST or timeout (~30s for local LLM)
    let mut response = Vec::new();
    let t_resp = interrupts::ticks();
    let mut last_data_tick = t_resp;
    while interrupts::ticks().saturating_sub(t_resp) < 600 {
        if let Some(frame) = e1000::recv_frame() {
            if frame.len() < 14 {
                continue;
            }
            let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
            if ethertype == ETH_TYPE_ARP {
                handle_arp(&frame[14..]);
                continue;
            }
            if ethertype == ETH_TYPE_IPV4 && frame.len() >= 34 {
                let ip = &frame[14..];
                let ihl = ((ip[0] & 0x0F) as usize) * 4;
                let total_len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
                if ip[9] == IP_PROTO_TCP && ip.len() >= ihl + 20 {
                    let tcp = &ip[ihl..];
                    let sp = u16::from_be_bytes([tcp[0], tcp[1]]);
                    let dp = u16::from_be_bytes([tcp[2], tcp[3]]);
                    if sp != dst_port || dp != src_port {
                        continue;
                    }
                    let r_seq = u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]);
                    let data_off = ((tcp[12] >> 4) as usize) * 4;
                    let flags = tcp[13];
                    let seg_len = total_len.saturating_sub(ihl).min(tcp.len());
                    let payload = if seg_len > data_off {
                        &tcp[data_off..seg_len]
                    } else {
                        &[]
                    };

                    if !payload.is_empty() && r_seq == rcv_nxt {
                        response.extend_from_slice(payload);
                        rcv_nxt = rcv_nxt.wrapping_add(payload.len() as u32);
                        last_data_tick = interrupts::ticks();
                        let _ = send_tcp_segment(
                            dst_mac, dst_ip, src_port, dst_port, snd_nxt, rcv_nxt, TCP_ACK, &[],
                        );
                    } else if !payload.is_empty() && r_seq != rcv_nxt {
                        // Re-ACK expected sequence number
                        let _ = send_tcp_segment(
                            dst_mac, dst_ip, src_port, dst_port, snd_nxt, rcv_nxt, TCP_ACK, &[],
                        );
                    }

                    if (flags & TCP_FIN) != 0 {
                        rcv_nxt = rcv_nxt.wrapping_add(1);
                        let _ = send_tcp_segment(
                            dst_mac,
                            dst_ip,
                            src_port,
                            dst_port,
                            snd_nxt,
                            rcv_nxt,
                            TCP_FIN | TCP_ACK,
                            &[],
                        );
                        break;
                    }
                    if (flags & TCP_RST) != 0 {
                        break;
                    }
                }
            }
        } else {
            // If we already got data and saw complete JSON + silence for >1.5s, finish
            if !response.is_empty() && interrupts::ticks().saturating_sub(last_data_tick) > 30 {
                break;
            }
            core::hint::spin_loop();
        }
    }

    if response.is_empty() {
        return Err("no HTTP response received from server".to_string());
    }
    Ok(String::from_utf8_lossy(&response).to_string())
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\":", key);
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(out);
        }
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Ask Dark Angel's local Ollama (qwen3:8b) over real TCP/IP from inside Cognyx OS!
pub fn ask_ollama(prompt: &str) -> Result<String, String> {
    let escaped = escape_json_str(prompt);
    let body = format!(
        "{{\"model\":\"qwen3:8b\",\"prompt\":\"{}\",\"stream\":false,\"think\":false}}",
        escaped
    );
    let raw = tcp_http_post(GATEWAY_IP, 11434, "/api/generate", "10.0.2.2:11434", &body)?;
    let json_part = raw.split("\r\n\r\n").nth(1).unwrap_or(&raw);
    if let Some(resp) = extract_json_string_field(json_part, "response") {
        Ok(resp.trim().to_string())
    } else {
        Err(format!("unexpected Ollama response: {}", &json_part[..json_part.len().min(200)]))
    }
}

pub fn format_ifconfig() -> String {
    let st = e1000::stats();
    if !st.present {
        return "eth0: not detected (no Intel e1000 PCI NIC)\n".to_string();
    }
    let link = if st.link_up { "UP,RUNNING" } else { "DOWN" };
    format!(
        "eth0: flags=<{}> mtu 1500  (Intel 82540EM Gigabit Ethernet)\n      inet {}  netmask {}  gateway {}\n      ether {}  mmio {:#x}\n      RX packets {}  bytes {}\n      TX packets {}  bytes {}\n",
        link,
        format_ip(LOCAL_IP),
        format_ip(NETMASK),
        format_ip(GATEWAY_IP),
        format_mac(st.mac),
        st.mmio_phys,
        st.rx_packets,
        st.rx_bytes,
        st.tx_packets,
        st.tx_bytes
    )
}
