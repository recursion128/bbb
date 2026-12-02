//! Minecraft DNS SRV (`_minecraft._tcp.<host>`) lookup and RFC 2782 target selection.
//!
//! Mirrors Vanilla `ServerNameResolver.java:21-33` / `ServerRedirectHandler.java:34-48`
//! so `bbb-web-host` can resolve SRV-advertised Minecraft servers for browser WebSocket
//! sessions without requiring extra resolver crate dependencies.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(any(not(windows), test))]
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicU16, Ordering},
};

#[cfg(any(not(windows), test))]
use tokio::net::UdpSocket;

const DNS_TYPE_SRV: u16 = 33;
#[cfg(any(not(windows), test))]
const DNS_CLASS_IN: u16 = 1;
#[cfg(any(not(windows), test))]
const MAX_DNS_POINTER_HOPS: usize = 16;
const SRV_LOOKUP_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub target: String,
}

/// Resolves `_minecraft._tcp.<host>` via the host OS DNS resolver and selects one
/// target per RFC 2782. Returns `None` on lookup failure, timeout, or empty results.
pub async fn lookup_minecraft_srv(host: &str) -> Option<(String, u16)> {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let query_name = format!("_minecraft._tcp.{trimmed}");
    let records = lookup_srv_records(&query_name, SRV_LOOKUP_TIMEOUT).await?;
    let draw = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64 ^ d.as_secs());
    select_srv_target(&records, draw)
}

/// Selects one DNS SRV target per RFC 2782 (lowest priority first, then weight-ordered
/// selection within the lowest priority tier), stripping any trailing DNS root dot and
/// rejecting empty or port-0 targets.
pub fn select_srv_target(records: &[SrvRecord], random_draw: u64) -> Option<(String, u16)> {
    let mut candidates: Vec<(u16, u16, &str, u16)> = records
        .iter()
        .filter_map(|rec| {
            let host = rec.target.trim().trim_end_matches('.');
            (!host.is_empty() && rec.port != 0).then_some((
                rec.priority,
                rec.weight,
                host,
                rec.port,
            ))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let min_priority = candidates
        .iter()
        .map(|(priority, _, _, _)| *priority)
        .min()?;
    candidates.retain(|(priority, _, _, _)| *priority == min_priority);
    // RFC 2782: place weight-0 records first before building cumulative weight sums.
    candidates.sort_by_key(|(_, weight, host, port)| (*weight > 0, *weight, *host, *port));
    let total_weight: u64 = candidates
        .iter()
        .map(|(_, weight, _, _)| u64::from(*weight))
        .sum();
    if total_weight == 0 {
        let idx = (random_draw as usize) % candidates.len();
        let (_, _, host, port) = candidates[idx];
        return Some((host.to_string(), port));
    }
    let pick = random_draw % (total_weight + 1);
    let mut running = 0u64;
    for (_, weight, host, port) in &candidates {
        running += u64::from(*weight);
        if running >= pick {
            return Some(((*host).to_string(), *port));
        }
    }
    let (_, _, host, port) = candidates.last()?;
    Some(((*host).to_string(), *port))
}

/// Encodes a standard recursive RFC 1035 DNS SRV query message.
#[cfg(any(not(windows), test))]
pub(crate) fn encode_srv_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() + 20);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // RD = 1
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return None;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0); // Root label
    out.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    Some(out)
}

/// Parses SRV answer records from a raw RFC 1035 DNS response packet.
#[cfg(any(not(windows), test))]
pub(crate) fn decode_srv_response(packet: &[u8], expected_id: u16) -> Option<Vec<SrvRecord>> {
    if packet.len() < 12 {
        return None;
    }
    let id = u16::from_be_bytes([packet[0], packet[1]]);
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if id != expected_id || (flags & 0x8000) == 0 || (flags & 0x000f) != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;

    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_dns_name(packet, pos)?;
        pos = pos.checked_add(4)?;
        if pos > packet.len() {
            return None;
        }
    }

    let mut records = Vec::new();
    for _ in 0..ancount {
        pos = skip_dns_name(packet, pos)?;
        if pos.checked_add(10)? > packet.len() {
            return None;
        }
        let rr_type = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let rr_class = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]);
        let rdlength = u16::from_be_bytes([packet[pos + 8], packet[pos + 9]]) as usize;
        pos += 10;
        let rdata_end = pos.checked_add(rdlength)?;
        if rdata_end > packet.len() {
            return None;
        }
        if rr_type == DNS_TYPE_SRV && rr_class == DNS_CLASS_IN && rdlength >= 7 {
            let priority = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
            let weight = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]);
            let port = u16::from_be_bytes([packet[pos + 4], packet[pos + 5]]);
            let (target, _) = read_dns_name(packet, pos + 6)?;
            records.push(SrvRecord {
                priority,
                weight,
                port,
                target,
            });
        }
        pos = rdata_end;
    }
    Some(records)
}

#[cfg(any(not(windows), test))]
fn skip_dns_name(packet: &[u8], mut pos: usize) -> Option<usize> {
    let mut steps = 0usize;
    loop {
        if pos >= packet.len() || steps > 128 {
            return None;
        }
        steps += 1;
        let len = packet[pos];
        if len == 0 {
            return Some(pos + 1);
        }
        if (len & 0xc0) == 0xc0 {
            return (pos + 2 <= packet.len()).then_some(pos + 2);
        }
        if (len & 0xc0) != 0 {
            return None;
        }
        pos = pos.checked_add(1 + usize::from(len))?;
    }
}

#[cfg(any(not(windows), test))]
fn read_dns_name(packet: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut jumped = false;
    let mut after_first_jump = 0usize;
    let mut jumps = 0usize;
    let mut total_len = 0usize;

    loop {
        if pos >= packet.len() {
            return None;
        }
        let len = packet[pos];
        if len == 0 {
            let next_pos = if jumped { after_first_jump } else { pos + 1 };
            return Some((labels.join("."), next_pos));
        }
        if (len & 0xc0) == 0xc0 {
            if pos + 1 >= packet.len() || jumps >= MAX_DNS_POINTER_HOPS {
                return None;
            }
            let offset = usize::from(u16::from_be_bytes([len & 0x3f, packet[pos + 1]]));
            if offset >= packet.len() {
                return None;
            }
            if !jumped {
                after_first_jump = pos + 2;
                jumped = true;
            }
            pos = offset;
            jumps += 1;
            continue;
        }
        if (len & 0xc0) != 0 {
            return None;
        }
        let label_len = usize::from(len);
        let start = pos + 1;
        let end = start.checked_add(label_len)?;
        if end > packet.len() {
            return None;
        }
        let label = std::str::from_utf8(&packet[start..end]).ok()?;
        total_len = total_len.saturating_add(label_len + 1);
        if total_len > 255 {
            return None;
        }
        labels.push(label.to_string());
        pos = end;
    }
}

/// Sends a single RFC 1035 UDP SRV query to `nameserver` within `timeout_duration`.
#[cfg(any(not(windows), test))]
pub(crate) async fn query_srv_over_udp(
    name: &str,
    nameserver: SocketAddr,
    timeout_duration: Duration,
) -> Option<Vec<SrvRecord>> {
    static NEXT_TX_ID: AtomicU16 = AtomicU16::new(0x2610);
    let tx_id = NEXT_TX_ID.fetch_add(1, Ordering::Relaxed);
    let query = encode_srv_query(tx_id, name)?;
    let bind_addr = if nameserver.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(bind_addr).await.ok()?;
    socket.connect(nameserver).await.ok()?;
    tokio::time::timeout(timeout_duration, async {
        socket.send(&query).await.ok()?;
        let mut resp = vec![0u8; 4096];
        let n = socket.recv(&mut resp).await.ok()?;
        decode_srv_response(&resp[..n], tx_id)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(windows)]
async fn lookup_srv_records(name: &str, timeout_duration: Duration) -> Option<Vec<SrvRecord>> {
    let query_name = name.to_string();
    tokio::time::timeout(
        timeout_duration,
        tokio::task::spawn_blocking(move || windows_dns_query_srv(&query_name)),
    )
    .await
    .ok()?
    .ok()?
}

#[cfg(windows)]
fn windows_dns_query_srv(name: &str) -> Option<Vec<SrvRecord>> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const DNS_QUERY_STANDARD: u32 = 0;
    const DNS_FREE_RECORD_LIST: i32 = 1;
    const DNSREC_SECTION_MASK: u32 = 0x3;
    const DNSREC_ANSWER: u32 = 1;

    #[repr(C)]
    struct DnsSrvDataW {
        name_target: *const u16,
        priority: u16,
        weight: u16,
        port: u16,
        pad: u16,
    }

    #[repr(C)]
    struct DnsRecordSrvW {
        next: *mut DnsRecordSrvW,
        name: *const u16,
        record_type: u16,
        data_length: u16,
        flags: u32,
        ttl: u32,
        reserved: u32,
        srv: DnsSrvDataW,
    }

    #[link(name = "dnsapi")]
    extern "system" {
        fn DnsQuery_W(
            psz_name: *const u16,
            w_type: u16,
            options: u32,
            p_extra: *mut std::ffi::c_void,
            pp_query_results: *mut *mut DnsRecordSrvW,
            p_reserved: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn DnsRecordListFree(p_record_list: *mut DnsRecordSrvW, free_type: i32);
    }

    struct RecordListGuard(*mut DnsRecordSrvW);
    impl Drop for RecordListGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { DnsRecordListFree(self.0, DNS_FREE_RECORD_LIST) };
            }
        }
    }

    let wide: Vec<u16> = OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut results: *mut DnsRecordSrvW = ptr::null_mut();
    let status = unsafe {
        DnsQuery_W(
            wide.as_ptr(),
            DNS_TYPE_SRV,
            DNS_QUERY_STANDARD,
            ptr::null_mut(),
            &mut results,
            ptr::null_mut(),
        )
    };
    if status != 0 || results.is_null() {
        return None;
    }
    let _guard = RecordListGuard(results);

    let mut out = Vec::new();
    let mut cur = results;
    while !cur.is_null() {
        let rec = unsafe { &*cur };
        if rec.record_type == DNS_TYPE_SRV
            && (rec.flags & DNSREC_SECTION_MASK) == DNSREC_ANSWER
            && !rec.srv.name_target.is_null()
        {
            let mut len = 0usize;
            while len < 512 && unsafe { *rec.srv.name_target.add(len) } != 0 {
                len += 1;
            }
            let slice = unsafe { std::slice::from_raw_parts(rec.srv.name_target, len) };
            if let Ok(target) = String::from_utf16(slice) {
                out.push(SrvRecord {
                    priority: rec.srv.priority,
                    weight: rec.srv.weight,
                    port: rec.srv.port,
                    target,
                });
            }
        }
        cur = rec.next;
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(not(windows))]
async fn lookup_srv_records(name: &str, timeout_duration: Duration) -> Option<Vec<SrvRecord>> {
    let nameservers = parse_resolv_conf_nameservers();
    if nameservers.is_empty() {
        return None;
    }
    let per_server = timeout_duration
        .checked_div(nameservers.len().min(3) as u32)
        .unwrap_or(timeout_duration)
        .max(Duration::from_millis(200));
    for ns in nameservers.into_iter().take(3) {
        if let Some(records) = query_srv_over_udp(name, ns, per_server).await {
            return Some(records);
        }
    }
    None
}

#[cfg(not(windows))]
fn parse_resolv_conf_nameservers() -> Vec<SocketAddr> {
    let Ok(contents) = std::fs::read_to_string("/etc/resolv.conf") else {
        return Vec::new();
    };
    let mut servers = Vec::new();
    for line in contents.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let Some(rest) = trimmed.strip_prefix("nameserver") else {
            continue;
        };
        let Some(token) = rest.split_whitespace().next() else {
            continue;
        };
        let ip_str = token.split('%').next().unwrap_or(token);
        if let Ok(ip) = ip_str.parse::<std::net::IpAddr>() {
            servers.push(SocketAddr::new(ip, 53));
        }
    }
    servers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_dns_name(out: &mut Vec<u8>, name: &str) {
        for label in name.trim_end_matches('.').split('.') {
            if label.is_empty() {
                continue;
            }
            out.push(label.len() as u8);
            out.extend_from_slice(label.as_bytes());
        }
        out.push(0);
    }

    fn build_srv_response(tx_id: u16, qname: &str, records: &[SrvRecord]) -> Vec<u8> {
        let mut resp = Vec::new();
        resp.extend_from_slice(&tx_id.to_be_bytes());
        resp.extend_from_slice(&0x8180u16.to_be_bytes()); // QR=1, RD=1, RA=1, NOERROR
        resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        resp.extend_from_slice(&(records.len() as u16).to_be_bytes()); // ANCOUNT
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes());
        push_dns_name(&mut resp, qname);
        resp.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
        resp.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
        for rec in records {
            // Pointer to question name at offset 12 (0xC00C).
            resp.extend_from_slice(&0xc00cu16.to_be_bytes());
            resp.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
            resp.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
            resp.extend_from_slice(&60u32.to_be_bytes()); // TTL
            let mut rdata = Vec::new();
            rdata.extend_from_slice(&rec.priority.to_be_bytes());
            rdata.extend_from_slice(&rec.weight.to_be_bytes());
            rdata.extend_from_slice(&rec.port.to_be_bytes());
            push_dns_name(&mut rdata, &rec.target);
            resp.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            resp.extend_from_slice(&rdata);
        }
        resp
    }

    #[test]
    fn select_srv_target_follows_rfc2782_priority_and_weight_rules() {
        let records = vec![
            SrvRecord {
                priority: 20,
                weight: 100,
                port: 25566,
                target: "backup.example.com.".to_string(),
            },
            SrvRecord {
                priority: 10,
                weight: 0,
                port: 25567,
                target: "zero.example.com.".to_string(),
            },
            SrvRecord {
                priority: 10,
                weight: 10,
                port: 25568,
                target: "primary-a.example.com.".to_string(),
            },
            SrvRecord {
                priority: 10,
                weight: 30,
                port: 25569,
                target: "primary-b.example.com.".to_string(),
            },
            SrvRecord {
                priority: 1,
                weight: 50,
                port: 25570,
                target: ".".to_string(),
            },
            SrvRecord {
                priority: 1,
                weight: 50,
                port: 0,
                target: "port-zero.example.com.".to_string(),
            },
        ];
        assert_eq!(
            select_srv_target(&records, 0),
            Some(("zero.example.com".to_string(), 25567))
        );
        assert_eq!(
            select_srv_target(&records, 1),
            Some(("primary-a.example.com".to_string(), 25568))
        );
        assert_eq!(
            select_srv_target(&records, 11),
            Some(("primary-b.example.com".to_string(), 25569))
        );
    }

    #[tokio::test]
    async fn query_srv_over_udp_round_trips_compressed_srv_answers() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ns_addr = server.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (n, peer) = server.recv_from(&mut buf).await.unwrap();
            assert!(n >= 12);
            let tx_id = u16::from_be_bytes([buf[0], buf[1]]);
            let resp = build_srv_response(
                tx_id,
                "_minecraft._tcp.play.example.invalid",
                &[SrvRecord {
                    priority: 5,
                    weight: 10,
                    port: 25577,
                    target: "node1.example.invalid.".to_string(),
                }],
            );
            server.send_to(&resp, peer).await.unwrap();
        });

        let records = query_srv_over_udp(
            "_minecraft._tcp.play.example.invalid",
            ns_addr,
            Duration::from_secs(1),
        )
        .await
        .expect("SRV records from loopback DNS server");
        server_task.await.unwrap();
        assert_eq!(
            records,
            vec![SrvRecord {
                priority: 5,
                weight: 10,
                port: 25577,
                target: "node1.example.invalid".to_string(),
            }]
        );
    }
}
