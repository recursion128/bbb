//! Bidirectional binary WebSocket <-> Minecraft TCP stream relay with target allowlist,
//! DNS SRV resolution, RFC 6455 close-handshake replies, and zero-copy inbound framing.

use std::{
    collections::HashSet,
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use anyhow::Result;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{tcp::OwnedWriteHalf, TcpStream},
    sync::mpsc,
};

use crate::{
    dns_srv,
    http::{HttpRequest, HttpResponse},
    ws_codec::{
        complete_ws_upgrade, sanitize_close_reply_payload, validate_ws_upgrade, WsFrameRef,
        WsMessage,
    },
};

const DEFAULT_MINECRAFT_PORT: u16 = 25565;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const RELAY_BATCH_CAP: usize = 64 * 1024;
const CTRL_QUEUE_CAP: usize = 64;

enum WsControl {
    Pong(Vec<u8>),
    Close(Vec<u8>),
}

enum UpstreamConnectError {
    Forbidden(String),
    BadGateway(String),
    Timeout(String),
}

pub async fn handle_ws_relay(
    req: HttpRequest,
    client_stream: TcpStream,
    leftover: Vec<u8>,
    default_server: &str,
    allowed_servers: &HashSet<String>,
) -> Result<()> {
    handle_ws_relay_with_srv(
        req,
        client_stream,
        leftover,
        default_server,
        allowed_servers,
        |host| async move { dns_srv::lookup_minecraft_srv(&host).await },
    )
    .await
}

async fn handle_ws_relay_with_srv<F, Fut>(
    req: HttpRequest,
    mut client_stream: TcpStream,
    leftover: Vec<u8>,
    default_server: &str,
    allowed_servers: &HashSet<String>,
    lookup_srv: F,
) -> Result<()>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Option<(String, u16)>>,
{
    let requested_target = req
        .query_param("server")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_server.to_string());

    let Some((logical_host, logical_port)) =
        resolve_allowed_target(&requested_target, default_server, allowed_servers)
    else {
        HttpResponse::text(
            403,
            "Forbidden",
            format!(
                "Upstream server '{requested_target}' is not permitted by this bbb-web-host instance"
            ),
        )
        .write_to(&mut client_stream, false)
        .await?;
        return Ok(());
    };

    let accept_key = match validate_ws_upgrade(&req) {
        Ok(key) => key,
        Err(resp) => {
            resp.write_to(&mut client_stream, false).await?;
            return Ok(());
        }
    };

    let wants_srv_metadata = req.query_param("srv").as_deref() == Some("1");
    let (upstream, srv_redirect) = match connect_upstream_with_srv(
        &logical_host,
        logical_port,
        default_server,
        allowed_servers,
        lookup_srv,
    )
    .await
    {
        Ok(connected) => connected,
        Err(UpstreamConnectError::Forbidden(msg)) => {
            HttpResponse::text(403, "Forbidden", msg)
                .write_to(&mut client_stream, false)
                .await?;
            return Ok(());
        }
        Err(UpstreamConnectError::BadGateway(msg)) => {
            HttpResponse::text(502, "Bad Gateway", msg)
                .write_to(&mut client_stream, false)
                .await?;
            return Ok(());
        }
        Err(UpstreamConnectError::Timeout(msg)) => {
            HttpResponse::text(504, "Gateway Timeout", msg)
                .write_to(&mut client_stream, false)
                .await?;
            return Ok(());
        }
    };

    let dial_label = srv_redirect.as_ref().map_or_else(
        || format_host_port(&logical_host, logical_port),
        |(h, p)| format_host_port(h, *p),
    );
    let _ = upstream.set_nodelay(true);
    let _ = client_stream.set_nodelay(true);

    let ws = complete_ws_upgrade(&accept_key, client_stream, leftover).await?;

    let (mut ws_reader, mut ws_writer) = ws.into_parts();
    if wants_srv_metadata {
        let meta = serde_json::json!({
            "srv_redirect": srv_redirect.as_ref().map(|(h, p)| (h.as_str(), *p)),
        })
        .to_string();
        ws_writer.send(&WsMessage::Text(meta)).await?;
    }

    let (mut tcp_reader, mut tcp_writer) = upstream.into_split();
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<WsControl>(CTRL_QUEUE_CAP);

    let ws_to_tcp = async move {
        let mut tcp_batch = Vec::with_capacity(RELAY_BATCH_CAP);
        'outer: loop {
            let mut close_reply: Option<Vec<u8>>;
            {
                let Some(first_frame) = ws_reader.recv_frame().await? else {
                    break 'outer;
                };
                close_reply =
                    forward_ws_frame(first_frame, &mut tcp_batch, &mut tcp_writer, &ctrl_tx)
                        .await?;
            }
            while close_reply.is_none() {
                let Some(frame) = ws_reader.try_recv_buffered_frame()? else {
                    break;
                };
                close_reply =
                    forward_ws_frame(frame, &mut tcp_batch, &mut tcp_writer, &ctrl_tx).await?;
            }
            if !tcp_batch.is_empty() {
                tcp_writer.write_all(&tcp_batch).await?;
                tcp_batch.clear();
            }
            tcp_writer.flush().await?;
            if let Some(reply) = close_reply {
                let _ = tcp_writer.shutdown().await;
                let _ = ctrl_tx.send(WsControl::Close(reply)).await;
                return Ok::<(), anyhow::Error>(());
            }
        }
        let _ = tcp_writer.shutdown().await;
        Ok::<(), anyhow::Error>(())
    };

    let tcp_to_ws = async move {
        let mut buf = vec![0u8; RELAY_BATCH_CAP];
        loop {
            tokio::select! {
                ctrl = ctrl_rx.recv() => {
                    let Some(first_ctrl) = ctrl else {
                        break;
                    };
                    if handle_ws_control(&mut ws_writer, first_ctrl).await? {
                        ws_writer.flush().await?;
                        break;
                    }
                    let mut closed = false;
                    while let Ok(more_ctrl) = ctrl_rx.try_recv() {
                        if handle_ws_control(&mut ws_writer, more_ctrl).await? {
                            closed = true;
                            break;
                        }
                    }
                    ws_writer.flush().await?;
                    if closed {
                        break;
                    }
                }
                read_res = tcp_reader.read(&mut buf) => {
                    let n = read_res?;
                    if n == 0 {
                        let _ = ws_writer.send(&WsMessage::Close(Vec::new())).await;
                        break;
                    }
                    ws_writer.queue_binary(&buf[..n]).await?;
                    let mut closed = false;
                    while let Ok(ctrl) = ctrl_rx.try_recv() {
                        if handle_ws_control(&mut ws_writer, ctrl).await? {
                            closed = true;
                            break;
                        }
                    }
                    ws_writer.flush().await?;
                    if closed {
                        break;
                    }
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    };

    tokio::pin!(ws_to_tcp);
    tokio::pin!(tcp_to_ws);
    tokio::select! {
        res = &mut ws_to_tcp => {
            if let Err(err) = res {
                tracing::debug!(?err, target = %dial_label, "ws->tcp relay ended");
            }
            // Give `tcp_to_ws` a bounded window to write and flush any peer-initiated
            // Close reply frame before dropping the socket.
            let _ = tokio::time::timeout(CLOSE_REPLY_TIMEOUT, &mut tcp_to_ws).await;
        }
        res = &mut tcp_to_ws => {
            if let Err(err) = res {
                tracing::debug!(?err, target = %dial_label, "tcp->ws relay ended");
            }
        }
    }

    Ok(())
}

async fn handle_ws_control<W>(
    ws_writer: &mut crate::ws_codec::WsWriter<W>,
    ctrl: WsControl,
) -> Result<bool>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    match ctrl {
        WsControl::Pong(payload) => {
            ws_writer.queue_message(&WsMessage::Pong(payload)).await?;
            Ok(false)
        }
        WsControl::Close(payload) => {
            ws_writer.queue_message(&WsMessage::Close(payload)).await?;
            Ok(true)
        }
    }
}

async fn forward_ws_frame(
    frame: WsFrameRef<'_>,
    tcp_batch: &mut Vec<u8>,
    tcp_writer: &mut OwnedWriteHalf,
    ctrl_tx: &mpsc::Sender<WsControl>,
) -> Result<Option<Vec<u8>>> {
    match frame {
        WsFrameRef::Binary(bytes) => {
            write_tcp_payload(bytes, tcp_batch, tcp_writer).await?;
            Ok(None)
        }
        WsFrameRef::Text(text) => {
            write_tcp_payload(text.as_bytes(), tcp_batch, tcp_writer).await?;
            Ok(None)
        }
        WsFrameRef::Ping(payload) => {
            let _ = ctrl_tx.try_send(WsControl::Pong(payload.to_vec()));
            Ok(None)
        }
        WsFrameRef::Pong(_) => Ok(None),
        WsFrameRef::Close(payload) => Ok(Some(sanitize_close_reply_payload(payload))),
    }
}

async fn write_tcp_payload(
    bytes: &[u8],
    tcp_batch: &mut Vec<u8>,
    tcp_writer: &mut OwnedWriteHalf,
) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    if !tcp_batch.is_empty() && tcp_batch.len() + bytes.len() > RELAY_BATCH_CAP {
        tcp_writer.write_all(tcp_batch).await?;
        tcp_batch.clear();
    }
    if bytes.len() > RELAY_BATCH_CAP {
        tcp_writer.write_all(bytes).await?;
    } else {
        tcp_batch.extend_from_slice(bytes);
    }
    Ok(())
}

async fn connect_upstream_with_srv<F, Fut>(
    logical_host: &str,
    logical_port: u16,
    default_server: &str,
    allowed_servers: &HashSet<String>,
    lookup_srv: F,
) -> std::result::Result<(TcpStream, Option<(String, u16)>), UpstreamConnectError>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Option<(String, u16)>>,
{
    let srv_redirect = if logical_port == DEFAULT_MINECRAFT_PORT
        && !is_ip_literal(logical_host)
        && !is_localhost_name(logical_host)
    {
        lookup_srv(logical_host.to_string())
            .await
            .filter(|(host, port)| !host.trim().is_empty() && *port != 0)
    } else {
        None
    };

    if let Some((srv_host, srv_port)) = srv_redirect {
        let srv_addr = format_host_port(&srv_host, srv_port);
        let explicitly_allowed =
            resolve_allowed_target(&srv_addr, default_server, allowed_servers).is_some();
        if !explicitly_allowed && is_forbidden_srv_host(&srv_host) {
            return Err(UpstreamConnectError::Forbidden(format!(
                "SRV redirect target '{srv_addr}' for '{logical_host}' is not permitted by this bbb-web-host instance"
            )));
        }
        let resolved: Vec<SocketAddr> = match tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio::net::lookup_host((srv_host.as_str(), srv_port)),
        )
        .await
        {
            Ok(Ok(addrs)) => addrs.collect(),
            Ok(Err(err)) => {
                return Err(UpstreamConnectError::BadGateway(format!(
                    "Failed to resolve SRV upstream {srv_addr}: {err}"
                )));
            }
            Err(_) => {
                return Err(UpstreamConnectError::Timeout(format!(
                    "Timed out resolving SRV upstream {srv_addr}"
                )));
            }
        };
        if resolved.is_empty() {
            return Err(UpstreamConnectError::BadGateway(format!(
                "SRV upstream {srv_addr} resolved to no addresses"
            )));
        }
        if !explicitly_allowed
            && resolved
                .iter()
                .any(|addr| is_forbidden_srv_ip(addr.ip()))
        {
            return Err(UpstreamConnectError::Forbidden(format!(
                "SRV redirect target '{srv_addr}' resolved to a forbidden local/link-local address"
            )));
        }
        let stream = match tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect(resolved.as_slice()),
        )
        .await
        {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => {
                return Err(UpstreamConnectError::BadGateway(format!(
                    "Failed to connect SRV upstream {srv_addr}: {err}"
                )));
            }
            Err(_) => {
                return Err(UpstreamConnectError::Timeout(format!(
                    "Timed out connecting SRV upstream {srv_addr}"
                )));
            }
        };
        return Ok((stream, Some((srv_host, srv_port))));
    }

    let direct_target = format_host_port(logical_host, logical_port);
    let stream = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((logical_host, logical_port)),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => {
            return Err(UpstreamConnectError::BadGateway(format!(
                "Failed to connect upstream {direct_target}: {err}"
            )));
        }
        Err(_) => {
            return Err(UpstreamConnectError::Timeout(format!(
                "Timed out connecting upstream {direct_target}"
            )));
        }
    };
    Ok((stream, None))
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn is_ip_literal(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<IpAddr>().is_ok()
}

fn is_localhost_name(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

fn is_forbidden_srv_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_srv_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_srv_ipv4(mapped);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6 == Ipv6Addr::LOCALHOST
        }
    }
}

fn is_forbidden_srv_ipv4(v4: Ipv4Addr) -> bool {
    v4.is_loopback() || v4.is_unspecified() || v4.is_link_local()
}

fn is_forbidden_srv_host(host: &str) -> bool {
    if is_localhost_name(host) {
        return true;
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<IpAddr>().is_ok_and(is_forbidden_srv_ip)
}

fn parse_host_port(addr: &str) -> Option<(String, u16)> {
    let trimmed = addr.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        let port = if tail.is_empty() {
            DEFAULT_MINECRAFT_PORT
        } else {
            let port_str = tail.strip_prefix(':')?;
            port_str.parse::<u16>().ok()?
        };
        return (port != 0).then(|| (host.to_string(), port));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.contains(':') {
            // Unbracketed IPv6 literal with implicit default port.
            return trimmed
                .parse::<Ipv6Addr>()
                .ok()
                .map(|_| (trimmed.to_string(), DEFAULT_MINECRAFT_PORT));
        }
        let port = port_str.parse::<u16>().ok()?;
        return (!host.is_empty() && port != 0).then(|| (host.to_string(), port));
    }
    Some((trimmed.to_string(), DEFAULT_MINECRAFT_PORT))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim_matches(['[', ']']).to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

fn resolve_allowed_target(
    candidate: &str,
    default_server: &str,
    allowed_servers: &HashSet<String>,
) -> Option<(String, u16)> {
    let (cand_host, cand_port) = parse_host_port(candidate)?;
    let cand_host_lower = cand_host.to_ascii_lowercase();

    if let Some((def_host, def_port)) = parse_host_port(default_server) {
        if def_host.eq_ignore_ascii_case(&cand_host_lower) && def_port == cand_port {
            return Some((def_host, def_port));
        }
    }
    for allowed in allowed_servers {
        if let Some((allowed_host, allowed_port)) = parse_host_port(allowed) {
            if allowed_host.eq_ignore_ascii_case(&cand_host_lower) && allowed_port == cand_port {
                return Some((allowed_host, allowed_port));
            }
        }
    }

    if is_loopback_host(&cand_host) {
        if let Some((def_host, def_port)) = parse_host_port(default_server) {
            if is_loopback_host(&def_host) && def_port == cand_port {
                return Some((def_host, def_port));
            }
        }
        for allowed in allowed_servers {
            if let Some((allowed_host, allowed_port)) = parse_host_port(allowed) {
                if is_loopback_host(&allowed_host) && allowed_port == cand_port {
                    return Some((allowed_host, allowed_port));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpMethod;
    use crate::ws_codec::WsStream;
    use bbb_mcp::HeaderMap;
    use tokio::net::TcpListener;

    fn test_ws_request(path_and_query: &str) -> HttpRequest {
        let mut headers = HeaderMap::default();
        headers.insert("upgrade", "websocket");
        headers.insert("connection", "Upgrade");
        headers.insert("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
        headers.insert("sec-websocket-version", "13");
        let (path, query) = path_and_query
            .split_once('?')
            .map_or((path_and_query.to_string(), None), |(p, q)| {
                (p.to_string(), Some(q.to_string()))
            });
        HttpRequest {
            method: HttpMethod::Get,
            method_name: "GET".to_string(),
            target: path_and_query.to_string(),
            path,
            query,
            headers,
            body: Vec::new(),
            keep_alive: false,
        }
    }

    async fn read_http_response(stream: &mut TcpStream) -> String {
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    async fn write_masked_client_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
        let mask = [0x12, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | opcode);
        if payload.len() <= 125 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(*b ^ mask[i & 3]);
        }
        stream.write_all(&frame).await.unwrap();
        stream.flush().await.unwrap();
    }

    #[test]
    fn resolve_allowed_target_normalizes_default_port() {
        let allowed = HashSet::from(["play.example.com".to_string()]);
        assert_eq!(
            resolve_allowed_target("play.example.com:25565", "127.0.0.1:25565", &allowed),
            Some(("play.example.com".to_string(), 25565))
        );
        assert_eq!(
            resolve_allowed_target("play.example.com", "127.0.0.1:25565", &allowed),
            Some(("play.example.com".to_string(), 25565))
        );
        assert_eq!(
            resolve_allowed_target("play.example.com:25566", "127.0.0.1:25565", &allowed),
            None
        );
    }

    #[tokio::test]
    async fn ws_relay_resolves_srv_emits_metadata_and_echoes_peer_close_payload() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let upstream_task = tokio::spawn(async move {
            let (mut sock, _) = upstream_listener.accept().await.unwrap();
            let mut buf = [0u8; 5];
            sock.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"hello");
            sock.write_all(b"world").await.unwrap();
            let mut eof_buf = [0u8; 1];
            assert_eq!(sock.read(&mut eof_buf).await.unwrap(), 0);
        });

        let bridge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bridge_addr = bridge_listener.local_addr().unwrap();
        let allowed = HashSet::from([
            "play.example.invalid".to_string(),
            format!("127.0.0.1:{upstream_port}"),
        ]);
        let server_task = tokio::spawn(async move {
            let (stream, _) = bridge_listener.accept().await.unwrap();
            let req = test_ws_request("/ws?server=play.example.invalid:25565&srv=1");
            handle_ws_relay_with_srv(
                req,
                stream,
                Vec::new(),
                "play.example.invalid",
                &allowed,
                move |host| async move {
                    assert_eq!(host, "play.example.invalid");
                    Some(("127.0.0.1".to_string(), upstream_port))
                },
            )
            .await
            .unwrap();
        });

        let mut client = TcpStream::connect(bridge_addr).await.unwrap();
        let mut headers = Vec::new();
        let mut byte = [0u8; 1];
        while !headers.ends_with(b"\r\n\r\n") {
            client.read_exact(&mut byte).await.unwrap();
            headers.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&headers).starts_with("HTTP/1.1 101"));

        let mut ws = WsStream::new(client, Vec::new());
        let first = ws.recv().await.unwrap().expect("SRV metadata text frame");
        assert_eq!(
            first,
            WsMessage::Text(format!(r#"{{"srv_redirect":["127.0.0.1",{upstream_port}]}}"#))
        );
        ws.send(&WsMessage::Binary(b"hello".to_vec()))
            .await
            .unwrap();
        let reply_data = ws.recv().await.unwrap().expect("binary reply from upstream");
        assert_eq!(reply_data, WsMessage::Binary(b"world".to_vec()));
        ws.send(&WsMessage::Close(1000u16.to_be_bytes().to_vec()))
            .await
            .unwrap();
        let close_reply = tokio::time::timeout(Duration::from_secs(2), ws.recv())
            .await
            .expect("Close reply after SRV session")
            .unwrap()
            .expect("expected Close frame");
        assert_eq!(close_reply, WsMessage::Close(1000u16.to_be_bytes().to_vec()));

        upstream_task.await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn ws_relay_blocks_unallowlisted_srv_redirect_to_loopback() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();

        let bridge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bridge_addr = bridge_listener.local_addr().unwrap();
        // Only the logical domain is allowlisted — NOT 127.0.0.1:<upstream_port>.
        let allowed = HashSet::from(["play.example.invalid".to_string()]);
        let server_task = tokio::spawn(async move {
            let (stream, _) = bridge_listener.accept().await.unwrap();
            let req = test_ws_request("/ws?server=play.example.invalid:25565&srv=1");
            handle_ws_relay_with_srv(
                req,
                stream,
                Vec::new(),
                "play.example.invalid",
                &allowed,
                move |_| async move { Some(("127.0.0.1".to_string(), upstream_port)) },
            )
            .await
            .unwrap();
        });

        let mut client = TcpStream::connect(bridge_addr).await.unwrap();
        let resp = read_http_response(&mut client).await;
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "got: {resp}");
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn ws_relay_replies_with_close_status_and_reason_on_peer_close() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let upstream_task = tokio::spawn(async move {
            let (mut sock, _) = upstream_listener.accept().await.unwrap();
            let mut got = [0u8; 5];
            sock.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"hello");
            sock.write_all(b"world").await.unwrap();
            let mut eof = [0u8; 1];
            assert_eq!(sock.read(&mut eof).await.unwrap(), 0);
        });

        let bridge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bridge_addr = bridge_listener.local_addr().unwrap();
        let target = format!("127.0.0.1:{upstream_port}");
        let allowed = HashSet::from([target.clone()]);
        let server_task = tokio::spawn(async move {
            let (stream, _) = bridge_listener.accept().await.unwrap();
            let req = test_ws_request(&format!("/ws?server={target}"));
            handle_ws_relay_with_srv(req, stream, Vec::new(), &target, &allowed, |_| async {
                None
            })
            .await
            .unwrap();
        });

        let mut client = TcpStream::connect(bridge_addr).await.unwrap();
        let mut headers = Vec::new();
        let mut byte = [0u8; 1];
        while !headers.ends_with(b"\r\n\r\n") {
            client.read_exact(&mut byte).await.unwrap();
            headers.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&headers).starts_with("HTTP/1.1 101"));

        write_masked_client_frame(&mut client, 0x2, b"hello").await;

        let mut close_payload = 1000u16.to_be_bytes().to_vec();
        close_payload.extend_from_slice(b"normal shutdown");

        let mut ws = WsStream::new(client, Vec::new());
        let echoed = ws.recv().await.unwrap().expect("binary reply from upstream");
        assert_eq!(echoed, WsMessage::Binary(b"world".to_vec()));
        ws.send(&WsMessage::Close(close_payload.clone()))
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), ws.recv())
            .await
            .expect("gateway must send RFC 6455 Close reply")
            .unwrap()
            .expect("expected Close frame before EOF");
        assert_eq!(reply, WsMessage::Close(close_payload));

        upstream_task.await.unwrap();
        server_task.await.unwrap();
    }
}
