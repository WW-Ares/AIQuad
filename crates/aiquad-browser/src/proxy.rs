use aiquad_core::{AiService, ProxyConfig};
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
}
