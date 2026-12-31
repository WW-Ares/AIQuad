use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use aiquad_core::{AiService, ProxyConfig};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ResolvedProxy {
    pub host: String,
    pub port: String,
    pub proxy_type: String,
}

pub fn proxy_for_ai(ai: &AiService, global: &ProxyConfig, shared: bool) -> ProxyConfig {
    if shared {
        return global.clone();
    }
    match ai.proxy_mode.as_str() {
        "custom" => ai.proxy.clone().unwrap_or_else(|| global.clone()),
        "direct" => {
            let mut p = global.clone();
            p.mode = "none".into();
            p
        }
        _ => global.clone(),
    }
}

fn split_server(server: &str) -> (String, String) {
    let cleaned = server
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_start_matches("socks5://")
        .trim_start_matches("socks://");
    if let Some(bracket) = cleaned.rfind(']') {
        if let Some(rest) = cleaned[bracket..].find(':') {
            let idx = bracket + rest;
            return (cleaned[..idx].to_string(), cleaned[idx + 1..].to_string());
        }
    }
    match cleaned.rfind(':') {
        Some(idx) => (cleaned[..idx].to_string(), cleaned[idx + 1..].to_string()),
        None => (cleaned.to_string(), String::new()),
    }
}

fn pick_from_server_list(raw: &str, want: &str) -> ResolvedProxy {
    let raw = raw.trim();
    if raw.is_empty() {
        return ResolvedProxy {
            host: String::new(),
            port: String::new(),
            proxy_type: want.into(),
        };
    }
    if raw.contains('=') {
        let mut chosen = String::new();
        let mut chosen_key = String::new();
        let mut fallback = String::new();
        let mut fallback_key = String::new();
        for part in raw.split([';', ',', '\n']) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let value = v.trim().to_string();
            if (want == "socks5" && key == "socks") || key == want {
                chosen = value;
                chosen_key = key;
                break;
            }
            if fallback.is_empty() && matches!(key.as_str(), "http" | "https" | "socks") {
                fallback = value;
                fallback_key = key;
            }
        }
        if chosen.is_empty() {
            chosen = fallback;
            chosen_key = fallback_key;
        }
        if !chosen.is_empty() {
            let proxy_type = if chosen_key == "socks"
                || chosen.to_ascii_lowercase().starts_with("socks")
            {
                "socks5"
            } else if chosen_key == "https" || chosen.to_ascii_lowercase().starts_with("https://") {
                "https"
            } else {
                "http"
            };
            let (host, port) = split_server(&chosen);
            return ResolvedProxy {
                host,
                port,
                proxy_type: proxy_type.into(),
            };
        }
    }
    let proxy_type = if raw.to_ascii_lowercase().starts_with("socks") {
        "socks5"
    } else if raw.to_ascii_lowercase().starts_with("https://") {
        "https"
    } else {
        "http"
    };
    let (host, port) = split_server(raw);
    ResolvedProxy {
        host,
        port,
        proxy_type: proxy_type.into(),
    }
}

fn port_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn resolve_proxy_server(proxy: &ProxyConfig) -> Option<ResolvedProxy> {
    if proxy.mode == "none" {
        return None;
    }
    if proxy.mode == "system" {
        let server = proxy.system_server.as_deref().unwrap_or("");
        if server.trim().is_empty() {
            return None;
        }
        let resolved =
            pick_from_server_list(server, proxy.system_type.as_deref().unwrap_or("http"));
        return (!resolved.host.is_empty()).then_some(resolved);
    }
    let host = proxy.host.trim().to_string();
    if host.is_empty() {
        return None;
    }
    Some(ResolvedProxy {
        host,
        port: port_string(&proxy.port),
        proxy_type: if proxy.proxy_type.is_empty() {
            "http".into()
        } else {
            proxy.proxy_type.clone()
        },
    })
}

pub fn normalize_server(proxy_type: &str, host: &str, port: &str) -> Option<String> {
    let mut h = host.trim();
    for prefix in ["http://", "https://", "socks5://", "socks://"] {
        if h.to_ascii_lowercase().starts_with(prefix) {
            h = &h[prefix.len()..];
        }
    }
    let h = h.trim_end_matches('/');
    if h.is_empty() {
        return None;
    }
    let prefix = match proxy_type {
        "socks5" => "socks5://",
        "https" => "https://",
        _ => "http://",
    };
    let p = port.trim();
    Some(if p.is_empty() {
        format!("{prefix}{h}")
    } else {
        format!("{prefix}{h}:{p}")
    })
}

pub fn build_proxy_server_arg(proxy: &ProxyConfig) -> Option<String> {
    let s = resolve_proxy_server(proxy)?;
    normalize_server(&s.proxy_type, &s.host, &s.port)
}

pub fn build_bypass_arg(proxy: &ProxyConfig) -> String {
    let mut out = vec![
        "<-loopback>".to_string(),
        "localhost".into(),
        "127.0.0.1".into(),
    ];
    for item in proxy.bypass_list.split([';', '\n', ',']) {
        let item = item.trim();
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out.join(";")
}

#[derive(Debug, Clone, Default)]
pub struct SystemProxyInfo {
    pub enabled: bool,
    pub server: String,
    pub bypass: String,
}

#[cfg(windows)]
pub fn get_system_proxy() -> SystemProxyInfo {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
        KEY_READ,
    ) else {
        return SystemProxyInfo::default();
    };
    SystemProxyInfo {
        enabled: key.get_value::<u32, _>("ProxyEnable").unwrap_or(0) != 0,
        server: key
            .get_value::<String, _>("ProxyServer")
            .unwrap_or_default(),
        bypass: key
            .get_value::<String, _>("ProxyOverride")
            .unwrap_or_default(),
    }
}

#[cfg(not(windows))]
pub fn get_system_proxy() -> SystemProxyInfo {
    SystemProxyInfo::default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyTestResult {
    pub ok: bool,
    pub ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

impl ProxyTestResult {
    fn finish(
        started: Instant,
        result: Result<(Option<String>, Option<String>), String>,
        via: String,
    ) -> Self {
        match result {
            Ok((detail, via_override)) => Self {
                ok: true,
                ms: started.elapsed().as_millis() as u64,
                error: None,
                detail,
                via: Some(via_override.unwrap_or(via)),
            },
            Err(error) => Self {
                ok: false,
                ms: started.elapsed().as_millis() as u64,
                error: Some(error),
                detail: None,
                via: Some(via),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct TargetUrl {
    host: String,
    port: u16,
    path: String,
    https: bool,
}

fn parse_target_url(raw: &str) -> Option<TargetUrl> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let split = rest
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..split];
    let tail = &rest[split..];
    if authority.is_empty() {
        return None;
    }
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if https { 443 } else { 80 };

    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']')?;
        let host = stripped[..end].to_string();
        let after = &stripped[end + 1..];
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        (host, port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        match port.parse::<u16>() {
            Ok(port) => (host.to_string(), port),
            Err(_) => (authority.to_string(), default_port),
        }
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return None;
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}")
    };
    Some(TargetUrl {
        host,
        port,
        path,
        https,
    })
}

fn host_for_header(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    (now < deadline).then(|| (deadline - now).max(Duration::from_millis(50)))
}

fn set_timeouts(stream: &TcpStream, deadline: Instant) {
    if let Some(rem) = remaining(deadline) {
        let _ = stream.set_read_timeout(Some(rem));
        let _ = stream.set_write_timeout(Some(rem));
    }
}

fn connect_host(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析 {host}:{port} 失败：{e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("找不到地址 {host}:{port}"));
    }
    let mut last_error = String::new();
    for addr in addrs {
        let Some(rem) = remaining(deadline) else {
            return Err("连接超时".into());
        };
        match TcpStream::connect_timeout(&addr, rem) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                set_timeouts(&stream, deadline);
                return Ok(stream);
            }
            Err(err) => last_error = err.to_string(),
        }
    }
    Err(last_error)
}

fn read_http_head(stream: &mut TcpStream, deadline: Instant) -> Vec<u8> {
    const MAX_HEAD: usize = 16 * 1024;
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if remaining(deadline).is_none() {
            break;
        }
        set_timeouts(stream, deadline);
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() >= MAX_HEAD {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(_) => break,
        }
    }
    raw
}

fn http_status_line(head: &[u8]) -> (Option<u16>, String) {
    let line = String::from_utf8_lossy(head)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok());
    (status, line)
}

fn test_direct(
    target: &TargetUrl,
    deadline: Instant,
) -> Result<(Option<String>, Option<String>), String> {
    let _stream = connect_host(&target.host, target.port, deadline)?;
    Ok((
        Some(format!(
            "TCP 连接 {}:{} 成功（直连，未校验证书）",
            target.host, target.port
        )),
        None,
    ))
}

fn test_http_proxy(
    server: &ResolvedProxy,
    target: &TargetUrl,
    deadline: Instant,
) -> Result<(Option<String>, Option<String>), String> {
    let port: u16 = server
        .port
        .parse()
        .map_err(|_| format!("代理端口不合法：{}", server.port))?;
    let mut stream = connect_host(&server.host, port, deadline)?;
    let host_header = host_for_header(&target.host);
    let via = normalize_server(&server.proxy_type, &server.host, &server.port)
        .unwrap_or_else(|| format!("{}://{}:{}", server.proxy_type, server.host, port));

    let request = if target.https {
        format!(
            "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nProxy-Connection: keep-alive\r\n\r\n",
            host_header, target.port, host_header, target.port
        )
    } else {
        format!(
            "HEAD http://{}:{}{} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nUser-Agent: AIQuad\r\n\r\n",
            host_header, target.port, target.path, host_header, target.port
        )
    };
    set_timeouts(&stream, deadline);
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("向代理发送请求失败：{e}"))?;

    let head = read_http_head(&mut stream, deadline);
    if head.is_empty() {
        return Err("代理没有返回 HTTP 响应".into());
    }
    let (status, line) = http_status_line(&head);
    let Some(status) = status else {
        return Err(format!("代理响应格式异常：{line}"));
    };
    if target.https {
        if (200..300).contains(&status) {
            Ok((Some(line), Some(via)))
        } else if status == 407 {
            Err("代理要求认证（407）".into())
        } else if status == 403 {
            Err("代理拒绝了这次连接（403）".into())
        } else {
            Err(format!("代理返回 {line}"))
        }
    } else if (200..400).contains(&status) {
        Ok((Some(format!("HTTP {status}")), Some(via)))
    } else {
        Err(format!("代理返回 HTTP {status}"))
    }
}

fn read_exact_partial(
    stream: &mut TcpStream,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<(), String> {
    let mut filled = 0usize;
    while filled < buf.len() {
        if remaining(deadline).is_none() {
            return Err("SOCKS5 响应超时".into());
        }
        set_timeouts(stream, deadline);
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err("SOCKS5 连接被提前关闭".into()),
            Ok(n) => filled += n,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err("SOCKS5 响应超时".into());
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

fn test_socks5(
    server: &ResolvedProxy,
    target: &TargetUrl,
    deadline: Instant,
) -> Result<(Option<String>, Option<String>), String> {
    let port: u16 = server
        .port
        .parse()
        .map_err(|_| format!("代理端口不合法：{}", server.port))?;
    let via = normalize_server("socks5", &server.host, &server.port)
        .unwrap_or_else(|| format!("socks5://{}:{}", server.host, port));
    let mut stream = connect_host(&server.host, port, deadline)?;

    set_timeouts(&stream, deadline);
    stream
        .write_all(&[0x05, 0x01, 0x00])
        .map_err(|e| format!("SOCKS5 握手发送失败：{e}"))?;
    let mut greet = [0u8; 2];
    read_exact_partial(&mut stream, &mut greet, deadline)?;
    if greet[0] != 0x05 {
        return Err("对方不是 SOCKS5 代理".into());
    }
    if greet[1] == 0x02 {
        return Err("SOCKS5 需要用户名密码认证（本程序未支持）".into());
    }
    if greet[1] != 0x00 {
        return Err(format!("SOCKS5 协商失败（方法码 {}）", greet[1]));
    }

    let domain = target.host.as_bytes();
    let domain_len = domain.len().min(255) as u8;
    let mut request = Vec::with_capacity(7 + domain_len as usize);
    request.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, domain_len]);
    request.extend_from_slice(&domain[..domain_len as usize]);
    request.extend_from_slice(&target.port.to_be_bytes());
    stream
        .write_all(&request)
        .map_err(|e| format!("SOCKS5 CONNECT 发送失败：{e}"))?;

    let mut reply = [0u8; 4];
    read_exact_partial(&mut stream, &mut reply, deadline)?;
    if reply[1] != 0x00 {
        let reason = match reply[1] {
            1 => "SOCKS 服务器故障",
            2 => "规则不允许连接",
            3 => "网络不可达",
            4 => "主机不可达",
            5 => "连接被拒绝",
            6 => "TTL 过期",
            7 => "不支持的命令",
            8 => "不支持的地址类型",
            code => return Err(format!("SOCKS5 连接失败（回复码 {code}）")),
        };
        return Err(reason.into());
    }
    match reply[3] {
        0x01 => {
            let mut rest = [0u8; 6];
            read_exact_partial(&mut stream, &mut rest, deadline)?;
        }
        0x04 => {
            let mut rest = [0u8; 18];
            read_exact_partial(&mut stream, &mut rest, deadline)?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            read_exact_partial(&mut stream, &mut len, deadline)?;
            let mut rest = vec![0u8; len[0] as usize + 2];
            read_exact_partial(&mut stream, &mut rest, deadline)?;
        }
        atyp => return Err(format!("SOCKS5 返回未知地址类型 {atyp}")),
    }
    Ok((
        Some(format!(
            "SOCKS5 握手成功（目标 {}:{}）",
            target.host, target.port
        )),
        Some(via),
    ))
}

/// 真实连通性探测：直连做 TCP 连接；HTTP/HTTPS 代理做 CONNECT/HEAD；SOCKS5 做完整握手。
pub fn test_proxy(proxy: Option<&ProxyConfig>, url: &str) -> ProxyTestResult {
    let started = Instant::now();
    let Some(target) = parse_target_url(url) else {
        return ProxyTestResult {
            ok: false,
            ms: started.elapsed().as_millis() as u64,
            error: Some("测试地址不合法（要以 http:// 或 https:// 开头）".into()),
            detail: None,
            via: None,
        };
    };
    let server = proxy.and_then(resolve_proxy_server);
    if let Some(server) = &server {
        if server.port.trim().is_empty() {
            return ProxyTestResult {
                ok: false,
                ms: started.elapsed().as_millis() as u64,
                error: Some("代理没有填端口".into()),
                detail: None,
                via: Some(server.proxy_type.clone()),
            };
        }
    }

    let deadline = started + Duration::from_secs(8);
    let default_via = server
        .as_ref()
        .map(|s| format!("{}://{}:{}", s.proxy_type, s.host, s.port))
        .unwrap_or_else(|| "直连".into());
    let result = if let Some(server) = &server {
        if server.proxy_type == "socks5" {
            test_socks5(server, &target, deadline)
        } else {
            test_http_proxy(server, &target, deadline)
        }
    } else {
        test_direct(&target, deadline)
    };
    ProxyTestResult::finish(started, result, default_via)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn resolves_multi_scheme_system_proxy() {
        let p = ProxyConfig {
            mode: "system".into(),
            proxy_type: "http".into(),
            host: String::new(),
            port: json!(""),
            bypass_list: String::new(),
            system_server: Some(
                "http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891".into(),
            ),
            system_type: Some("socks5".into()),
        };
        let arg = build_proxy_server_arg(&p).unwrap();
        assert_eq!(arg, "socks5://127.0.0.1:7891");
    }

    #[test]
    fn builds_bypass_list_from_base_and_extra() {
        let p = ProxyConfig {
            mode: "custom".into(),
            proxy_type: "http".into(),
            host: "127.0.0.1".into(),
            port: json!(7890),
            bypass_list: "*.local; intranet.example".into(),
            system_server: None,
            system_type: None,
        };
        assert_eq!(
            build_bypass_arg(&p),
            "<-loopback>;localhost;127.0.0.1;*.local;intranet.example"
        );
        assert_eq!(
            build_proxy_server_arg(&p).as_deref(),
            Some("http://127.0.0.1:7890")
        );
    }
    fn accept_with_timeout(listener: &TcpListener) -> Option<(TcpStream, std::net::SocketAddr)> {
        listener.set_nonblocking(true).ok()?;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match listener.accept() {
                Ok((stream, addr)) => {
                    let _ = stream.set_nonblocking(false);
                    return Some((stream, addr));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut buf = [0u8; 512];
        for _ in 0..16 {
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    #[test]
    fn parses_http_and_https_targets() {
        let https = parse_target_url("https://chat.deepseek.com/sign_in?x=1").unwrap();
        assert_eq!(https.host, "chat.deepseek.com");
        assert_eq!(https.port, 443);
        assert_eq!(https.path, "/sign_in?x=1");
        assert!(https.https);

        let http = parse_target_url("http://127.0.0.1:8080").unwrap();
        assert_eq!(http.host, "127.0.0.1");
        assert_eq!(http.port, 8080);
        assert_eq!(http.path, "/");
        assert!(!http.https);
    }

    #[test]
    fn http_proxy_connect_is_validated() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = accept_with_timeout(&listener).expect("proxy connection");
            let request = read_request_head(&mut stream);
            assert!(request.starts_with("CONNECT example.com:443 HTTP/1.1"));
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
        });

        let proxy = ProxyConfig {
            mode: "custom".into(),
            proxy_type: "http".into(),
            host: "127.0.0.1".into(),
            port: json!(port),
            bypass_list: String::new(),
            system_server: None,
            system_type: None,
        };
        let result = test_proxy(Some(&proxy), "https://example.com/");
        assert!(result.ok, "{result:?}");
        server.join().unwrap();
    }

    #[test]
    fn socks5_handshake_is_validated() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = accept_with_timeout(&listener).expect("socks connection");
            let mut greet = [0u8; 3];
            stream.read_exact(&mut greet).unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x00]);
            stream.write_all(&[0x05, 0x00]).unwrap();

            let mut head = [0u8; 5];
            stream.read_exact(&mut head).unwrap();
            assert_eq!(&head[..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut rest = vec![0u8; head[4] as usize + 2];
            stream.read_exact(&mut rest).unwrap();
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 80])
                .unwrap();
        });

        let proxy = ProxyConfig {
            mode: "custom".into(),
            proxy_type: "socks5".into(),
            host: "127.0.0.1".into(),
            port: json!(port),
            bypass_list: String::new(),
            system_server: None,
            system_type: None,
        };
        let result = test_proxy(Some(&proxy), "https://example.com/");
        assert!(result.ok, "{result:?}");
        server.join().unwrap();
    }
}
