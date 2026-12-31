use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

pub const EXTERNAL_LINK_TAG: &str = "[aiquad-ext-link]";
pub const EXTERNAL_LINK_HOOK_VERSION: u32 = 2;
pub const FOCUS_INPUT_SCRIPT: &str = r#"
(() => {
  const sels = ['textarea', 'div[contenteditable="true"]', '[contenteditable="true"]', 'input[type="text"]'];
  for (const s of sels) {
    const el = document.querySelector(s);
    if (el) { el.focus(); return true; }
  }
  return false;
})()
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpTarget {
    pub id: String,
    #[serde(rename = "type")]
    pub target_type: String,
    pub url: String,
    pub title: String,
    pub web_socket_debugger_url: String,
}

fn decode_chunked(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let line_end = data[pos..].windows(2).position(|w| w == b"\r\n")? + pos;
        let line = std::str::from_utf8(&data[pos..line_end]).ok()?;
        let size_text = line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        let end = pos.checked_add(size)?;
        if end > data.len() {
            return None;
        }
        out.extend_from_slice(&data[pos..end]);
        if data.get(end..end + 2) != Some(b"\r\n") {
            return None;
        }
        pos = end + 2;
    }
    Some(out)
}

fn http_get(port: u16, path: &str) -> Option<Vec<u8>> {
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut expected_len: Option<usize> = None;
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if expected_len.is_none() {
                    if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
                        if let Some(len) = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                        {
                            expected_len = Some(split + 4 + len);
                        }
                    }
                }
                if expected_len
                    .map(|total| raw.len() >= total)
                    .unwrap_or(false)
                {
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
            Err(_) => return None,
        }
    }

    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    if !head.starts_with("http/1.1 200") && !head.starts_with("http/1.0 200") {
        return None;
    }
    let body = &raw[split + 4..];
    if head.contains("transfer-encoding: chunked") {
        decode_chunked(body)
    } else if let Some(len) = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        Some(body[..body.len().min(len)].to_vec())
    } else {
        Some(body.to_vec())
    }
}

pub fn read_devtools_port(profile_dir: &Path) -> Option<u16> {
    let text = fs::read_to_string(profile_dir.join("DevToolsActivePort")).ok()?;
    text.lines().next()?.trim().parse::<u16>().ok()
}

pub fn list_page_targets(port: u16) -> Vec<CdpTarget> {
    let Some(body) = http_get(port, "/json/list") else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_slice::<Vec<CdpTarget>>(&body) else {
        return Vec::new();
    };
    list.into_iter()
        .filter(|t| {
            t.target_type == "page"
                && (t.url.starts_with("http://")
                    || t.url.starts_with("https://")
                    || t.url.starts_with("about:")
                    || t.url.starts_with("chrome:"))
                && !t.web_socket_debugger_url.is_empty()
        })
        .collect()
}

/// 选出属于某分格的页面目标：优先原 targetId，其次未占用且域名匹配的新目标。
pub fn pick_cdp_target<'a>(
    targets: &'a [CdpTarget],
    preferred_id: Option<&str>,
    before_ids: &HashSet<String>,
    taken_by_others: &HashSet<String>,
    want_host: &str,
) -> Option<&'a CdpTarget> {
    let free = |t: &&CdpTarget| !taken_by_others.contains(&t.id);
    if let Some(id) = preferred_id {
        if let Some(hit) = targets
            .iter()
            .find(|t| t.id == id && !taken_by_others.contains(&t.id))
        {
            return Some(hit);
        }
    }
    let is_new = |t: &&CdpTarget| !before_ids.contains(&t.id);
    let host_hit = |t: &&CdpTarget| host_of_url(&t.url) == want_host;
    targets
        .iter()
        .find(|t| is_new(t) && free(t) && host_hit(t))
        .or_else(|| targets.iter().find(|t| is_new(t) && free(t)))
        .or_else(|| targets.iter().find(|t| is_new(t) && host_hit(t)))
        .or_else(|| targets.iter().find(|t| is_new(t)))
        .or_else(|| targets.iter().find(|t| host_hit(t) && free(t)))
        .or_else(|| targets.iter().find(free))
}
pub fn host_of_url(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    host_port.to_ascii_lowercase()
}

pub fn site_hosts_from_urls<S: AsRef<str>, I: IntoIterator<Item = S>>(urls: I) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for url in urls {
        let host = host_of_url(url.as_ref());
        if !host.is_empty() && seen.insert(host.clone()) {
            out.push(host);
        }
    }
    out
}

pub fn build_external_link_script(site_hosts: &[String]) -> String {
    let hosts: Vec<String> = site_hosts.iter().map(|h| h.to_ascii_lowercase()).collect();
    let hosts_json = serde_json::to_string(&hosts).unwrap_or_else(|_| "[]".into());
    let template = r##"
(() => {
  const VER = 2;
  if (window.__aiquadLinkHooked === VER) return 'already';
  window.__aiquadLinkHooked = VER;
  const TAG = '[aiquad-ext-link]';
  const SITE_HOSTS = __AIQUAD_SITE_HOSTS__;
  const hostOf = (u) => { try { return new URL(u).host.toLowerCase(); } catch { return ''; } };
  const OLD = '__aiquadLinkHandler';
  if (window[OLD]) { try { document.removeEventListener('click', window[OLD], true); } catch {} }
  const isPlainLeftClick = (e) =>
    e.button === 0 && !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey;
  const handler = (e) => {
    if (!isPlainLeftClick(e)) return;
    const a = e.target && e.target.closest && e.target.closest('a[href]');
    if (!a) return;
    if (a.hasAttribute('download')) return;
    let href = a.getAttribute('href') || '';
    if (!href || href.startsWith('#')) return;
    let abs;
    try { abs = new URL(href, document.baseURI).href; } catch { return; }
    let proto;
    try { proto = new URL(abs).protocol; } catch { return; }
    if (proto !== 'http:' && proto !== 'https:') return;
    const host = hostOf(abs);
    if (host && SITE_HOSTS.indexOf(host) >= 0) return;
    e.preventDefault();
    e.stopPropagation();
    console.log(TAG + abs);
  };
  window[OLD] = handler;
  document.addEventListener('click', handler, true);
  return 'hooked';
})()
"##;
    template.replace("__AIQUAD_SITE_HOSTS__", &hosts_json)
}

type LinkCallback = Arc<dyn Fn(String) + Send + Sync>;
type Pending = Arc<Mutex<HashMap<u64, SyncSender<Result<Value, String>>>>>;

struct CdpInner {
    tx: Mutex<Sender<String>>,
    pending: Pending,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    link_callback: Arc<Mutex<Option<LinkCallback>>>,
}

impl fmt::Debug for CdpSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CdpSession")
            .field("closed", &self.inner.closed.load(Ordering::SeqCst))
            .finish()
    }
}

#[derive(Clone)]
pub struct CdpSession {
    inner: Arc<CdpInner>,
}

impl CdpSession {
    pub fn connect(ws_url: &str) -> Result<Self, String> {
        let Some(rest) = ws_url.strip_prefix("ws://") else {
            return Err("只支持本机 ws:// CDP 地址".into());
        };
        let authority = rest.split('/').next().unwrap_or(rest);
        let addr_text = if authority.contains(':') {
            authority.to_string()
        } else {
            format!("{authority}:80")
        };
        let addr = addr_text
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .next()
            .ok_or_else(|| "CDP 地址无法解析".to_string())?;
        let stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let (ws, _) = tungstenite::client(ws_url, stream).map_err(|e| e.to_string())?;
        let _ = ws
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(50)));

        let (tx, rx) = mpsc::channel::<String>();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let link_callback: Arc<Mutex<Option<LinkCallback>>> = Arc::new(Mutex::new(None));

        {
            let pending = pending.clone();
            let closed = closed.clone();
            let link_callback = link_callback.clone();
            thread::spawn(move || cdp_worker(ws, rx, pending, closed, link_callback));
        }

        Ok(Self {
            inner: Arc::new(CdpInner {
                tx: Mutex::new(tx),
                pending,
                next_id: AtomicU64::new(1),
                closed,
                link_callback,
            }),
        })
    }

    pub fn send(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err("CDP 会话已关闭".into());
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.inner
            .pending
            .lock()
            .map_err(|_| "CDP pending 锁已损坏".to_string())?
            .insert(id, reply_tx);
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let sent = self
            .inner
            .tx
            .lock()
            .map_err(|_| "CDP 发送锁已损坏".to_string())?
            .send(payload.to_string());
        if sent.is_err() {
            if let Ok(mut map) = self.inner.pending.lock() {
                map.remove(&id);
            }
            return Err("CDP 发送通道已关闭".into());
        }
        match reply_rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut map) = self.inner.pending.lock() {
                    map.remove(&id);
                }
                Err(format!("CDP timeout: {method}"))
            }
            Err(_) => Err("CDP 响应通道已关闭".into()),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    pub fn install_external_link_hook(&self, site_hosts: Vec<String>) -> bool {
        let callback: LinkCallback = Arc::new(|url: String| {
            if url.starts_with("http://") || url.starts_with("https://") {
                aiquad_diagnostics::log_info(format!("[external] 页面链接交给系统浏览器：{url}"));
                let _ = aiquad_win32::shell_open(&url);
            }
        });
        if let Ok(mut slot) = self.inner.link_callback.lock() {
            *slot = Some(callback);
        }

        if self
            .send("Runtime.enable", json!({}), Duration::from_secs(5))
            .is_err()
        {
            return false;
        }
        // Chrome 158 上 Page.addScriptToEvaluateOnNewDocument 需要先 Page.enable 才会
        // 对后续导航生效；不开启时首次安装看起来成功，导航到登录页后就丢了。
        if self
            .send("Page.enable", json!({}), Duration::from_secs(5))
            .is_err()
        {
            return false;
        }

        let source = build_external_link_script(&site_hosts);
        let registered = self
            .send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": source }),
                Duration::from_secs(5),
            )
            .is_ok();
        let installed = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": source, "returnByValue": true }),
                Duration::from_secs(5),
            )
            .is_ok();
        let mut verified = false;
        for attempt in 0..5 {
            if self.is_external_link_hook_installed() == Some(true) {
                verified = true;
                break;
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(120));
            }
        }
        if !verified {
            aiquad_diagnostics::log_warn(format!(
                "[cdp] 链接拦截器回读确认失败（registered={registered}, installed={installed}）"
            ));
        } else if !registered {
            aiquad_diagnostics::log_warn("[cdp] 链接拦截器只对当前页生效（未来导航注册失败）");
        }
        verified
    }

    pub fn is_external_link_hook_installed(&self) -> Option<bool> {
        let expr = format!("window.__aiquadLinkHooked === {EXTERNAL_LINK_HOOK_VERSION}");
        let response = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": expr, "returnByValue": true }),
                Duration::from_secs(4),
            )
            .ok()?;
        response
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_bool)
    }

    pub fn current_url(&self) -> Option<String> {
        let response = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": "location.href", "returnByValue": true }),
                Duration::from_secs(4),
            )
            .ok()?;
        response
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
    }

    pub fn focus_input(&self) -> bool {
        let Ok(response) = self.send(
            "Runtime.evaluate",
            json!({
                "expression": FOCUS_INPUT_SCRIPT,
                "returnByValue": true,
                "userGesture": true
            }),
            Duration::from_secs(4),
        ) else {
            return false;
        };
        response
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_web_lifecycle_state(&self, state: &str) -> bool {
        if !matches!(state, "frozen" | "active") {
            return false;
        }
        self.send(
            "Page.setWebLifecycleState",
            json!({ "state": state }),
            Duration::from_secs(4),
        )
        .is_ok()
    }

    pub fn bring_to_front(&self) -> bool {
        self.send("Page.bringToFront", json!({}), Duration::from_secs(3))
            .is_ok()
    }

    pub fn navigate(&self, url: &str) -> Result<(), String> {
        self.send(
            "Page.navigate",
            json!({ "url": url }),
            Duration::from_secs(6),
        )
        .map(|_| ())
    }
    pub fn reload(&self) -> Result<(), String> {
        self.send("Page.reload", json!({}), Duration::from_secs(5))
            .map(|_| ())
    }

    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
    }
}

impl Drop for CdpSession {
    fn drop(&mut self) {
        // Arc 的最后一个引用自然结束时关闭；显式 close() 仍由调用方优先调用。
        if Arc::strong_count(&self.inner) == 1 {
            self.inner.closed.store(true, Ordering::SeqCst);
        }
    }
}

fn handle_cdp_text(
    text: &str,
    pending: &Pending,
    link_callback: &Arc<Mutex<Option<LinkCallback>>>,
) {
    let Ok(msg) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let result = if let Some(error) = msg.get("error") {
            Err(error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("CDP error")
                .to_string())
        } else {
            Ok(msg.get("result").cloned().unwrap_or(Value::Null))
        };
        let waiter = pending.lock().ok().and_then(|mut map| map.remove(&id));
        if let Some(tx) = waiter {
            let _ = tx.send(result);
        }
        return;
    }

    if msg.get("method").and_then(Value::as_str) == Some("Runtime.consoleAPICalled") {
        let mut urls = Vec::new();
        if let Some(args) = msg
            .get("params")
            .and_then(|p| p.get("args"))
            .and_then(Value::as_array)
        {
            for arg in args {
                if let Some(value) = arg.get("value").and_then(Value::as_str) {
                    if let Some(url) = value.strip_prefix(EXTERNAL_LINK_TAG) {
                        if !url.is_empty()
                            && (url.starts_with("http://") || url.starts_with("https://"))
                        {
                            urls.push(url.to_string());
                        }
                    }
                }
            }
        }
        if !urls.is_empty() {
            let callback = link_callback.lock().ok().and_then(|slot| slot.clone());
            if let Some(callback) = callback {
                for url in urls {
                    callback(url);
                }
            }
        }
    }
}

fn cdp_worker(
    mut ws: WebSocket<TcpStream>,
    rx: Receiver<String>,
    pending: Pending,
    closed: Arc<AtomicBool>,
    link_callback: Arc<Mutex<Option<LinkCallback>>>,
) {
    loop {
        if closed.load(Ordering::SeqCst) {
            break;
        }
        while let Ok(text) = rx.try_recv() {
            if ws.send(Message::Text(text.into())).is_err() {
                closed.store(true, Ordering::SeqCst);
                break;
            }
        }
        if closed.load(Ordering::SeqCst) {
            break;
        }
        match ws.read() {
            Ok(Message::Text(text)) => handle_cdp_text(&text, &pending, &link_callback),
            Ok(Message::Binary(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => {}
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => break,
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
        let _ = ws.flush();
    }
    closed.store(true, Ordering::SeqCst);
    if let Ok(mut map) = pending.lock() {
        for (_, tx) in map.drain() {
            let _ = tx.send(Err("CDP 会话已断开".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_unique_lowercase_hosts() {
        let hosts = site_hosts_from_urls([
            "https://ChatGPT.com/",
            "https://chatgpt.com/c/1",
            "https://gemini.google.com/app",
        ]);
        assert_eq!(hosts, vec!["chatgpt.com", "gemini.google.com"]);
    }

    #[test]
    fn script_contains_hosts_and_marker() {
        let script = build_external_link_script(&["chatgpt.com".into()]);
        assert!(script.contains("const SITE_HOSTS = [\"chatgpt.com\"]"));
        assert!(script.contains(EXTERNAL_LINK_TAG));
        assert!(script.contains("window.__aiquadLinkHooked"));
    }

    #[test]
    fn target_picker_prefers_original_then_new_host() {
        let targets = vec![
            CdpTarget {
                id: "old-other".into(),
                target_type: "page".into(),
                url: "https://other.example/".into(),
                title: String::new(),
                web_socket_debugger_url: "ws://127.0.0.1:1/a".into(),
            },
            CdpTarget {
                id: "new-chatgpt".into(),
                target_type: "page".into(),
                url: "https://chatgpt.com/".into(),
                title: String::new(),
                web_socket_debugger_url: "ws://127.0.0.1:1/b".into(),
            },
        ];
        let before: HashSet<String> = ["old-other".to_string()].into_iter().collect();
        let taken: HashSet<String> = HashSet::new();
        let picked = pick_cdp_target(&targets, None, &before, &taken, "chatgpt.com").unwrap();
        assert_eq!(picked.id, "new-chatgpt");
        let picked_old =
            pick_cdp_target(&targets, Some("old-other"), &before, &taken, "chatgpt.com").unwrap();
        assert_eq!(picked_old.id, "old-other");
    }

    #[test]
    fn focus_script_prefers_editable_controls() {
        assert!(FOCUS_INPUT_SCRIPT.contains("textarea"));
        assert!(FOCUS_INPUT_SCRIPT.contains("contenteditable"));
        assert!(FOCUS_INPUT_SCRIPT.contains("el.focus()"));
    }

    #[test]
    fn decodes_chunked_body() {
        let data = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(data).unwrap(), b"Wikipedia");
    }
}
