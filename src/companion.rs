use std::io::Read;
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};
use url::form_urlencoded;

const MAX_FORM_BODY: u64 = 32 * 1024;

#[derive(Debug, Clone)]
pub struct ConfigUpdate {
    pub server: Option<String>,
    pub source_manifest: Option<String>,
    pub baidu_cookie: Option<String>,
    pub quark_cookie: Option<String>,
}

pub struct Companion {
    pub url: String,
    pub qr_png: Vec<u8>,
    stop: Arc<AtomicBool>,
    updates: Receiver<ConfigUpdate>,
    worker: Option<JoinHandle<()>>,
}

impl Companion {
    pub fn start(
        current_server: String,
        current_manifest: String,
        has_baidu: bool,
        has_quark: bool,
    ) -> Option<Self> {
        let server = Server::http("0.0.0.0:18329")
            .or_else(|_| Server::http("0.0.0.0:0"))
            .ok()?;
        let port = server.server_addr().to_ip()?.port();
        let host = local_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned());
        let url = format!("http://{host}:{port}/");
        let qr_png = crate::qr::encode(&url)?.to_png(220, 4)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let (sender, updates) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("libretv-companion".into())
            .spawn(move || {
                serve(
                    server,
                    stop_worker,
                    sender,
                    current_server,
                    current_manifest,
                    has_baidu,
                    has_quark,
                )
            })
            .ok()?;
        Some(Self {
            url,
            qr_png,
            stop,
            updates,
            worker: Some(worker),
        })
    }

    pub fn poll(&self) -> Option<ConfigUpdate> {
        self.updates.try_recv().ok()
    }
}

impl Drop for Companion {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn local_ipv4() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("223.5.5.5:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() => Some(ip.to_string()),
        _ => None,
    }
}

fn serve(
    server: Server,
    stop: Arc<AtomicBool>,
    sender: Sender<ConfigUpdate>,
    mut current_server: String,
    mut current_manifest: String,
    mut has_baidu: bool,
    mut has_quark: bool,
) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        handle(
            request,
            &sender,
            &mut current_server,
            &mut current_manifest,
            &mut has_baidu,
            &mut has_quark,
        );
    }
}

fn handle(
    mut request: Request,
    sender: &Sender<ConfigUpdate>,
    current_server: &mut String,
    current_manifest: &mut String,
    has_baidu: &mut bool,
    has_quark: &mut bool,
) {
    if request.method() == &Method::Post && request.url() == "/save" {
        let mut raw = Vec::new();
        let _ = request
            .as_reader()
            .take(MAX_FORM_BODY + 1)
            .read_to_end(&mut raw);
        if raw.len() as u64 > MAX_FORM_BODY {
            let _ = request
                .respond(Response::from_string("Payload too large").with_status_code(413));
            return;
        }
        let mut server = None;
        let mut manifest = None;
        let mut baidu_cookie = None;
        let mut quark_cookie = None;
        for (key, value) in form_urlencoded::parse(&raw) {
            let trimmed = value.trim().to_owned();
            match key.as_ref() {
                "server" => {
                    *current_server = trimmed.clone();
                    server = Some(trimmed);
                }
                "manifest" => {
                    *current_manifest = trimmed.clone();
                    manifest = Some(trimmed);
                }
                "baidu_cookie" if !trimmed.is_empty() => {
                    *has_baidu = true;
                    baidu_cookie = Some(trimmed);
                }
                "quark_cookie" if !trimmed.is_empty() => {
                    *has_quark = true;
                    quark_cookie = Some(trimmed);
                }
                _ => {}
            }
        }
        let _ = sender.send(ConfigUpdate {
            server,
            source_manifest: manifest,
            baidu_cookie,
            quark_cookie,
        });
        let html = render_page(
            current_server,
            current_manifest,
            *has_baidu,
            *has_quark,
            Some("已同步到掌机！可以切回掌机浏览封面与网盘了。"),
        );
        respond_html(request, html);
        return;
    }

    let html = render_page(
        current_server,
        current_manifest,
        *has_baidu,
        *has_quark,
        None,
    );
    respond_html(request, html);
}

fn respond_html(request: Request, html: String) {
    let response = Response::from_string(html).with_header(
        Header::from_bytes("Content-Type", "text/html; charset=utf-8").expect("valid header"),
    );
    let _ = request.respond(response);
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_page(
    server: &str,
    manifest: &str,
    has_baidu: bool,
    has_quark: bool,
    saved_banner: Option<&str>,
) -> String {
    let banner = saved_banner
        .map(|text| format!(r#"<div class="ok">{text}</div>"#))
        .unwrap_or_default();
    let baidu_hint = if has_baidu {
        "当前已绑定（留空保持不变，粘贴新 Cookie 可覆盖）"
    } else {
        "粘贴浏览器 pan.baidu.com 的 Cookie（含 BDUSS 和 STOKEN）"
    };
    let quark_hint = if has_quark {
        "当前已绑定（留空保持不变，粘贴新 Cookie 可覆盖）"
    } else {
        "粘贴浏览器 pan.quark.cn 的 Cookie（含 __pus / __kps / __uid）"
    };
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>LibreTV 掌机配置助手</title>
<style>
body{{margin:0;background:#0f141c;color:#eef3fa;font:15px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;padding:20px}}
.wrap{{max-width:520px;margin:0 auto}}
h1{{font-size:21px;margin:0 0 6px}}
.sub{{color:#8fa1b8;font-size:13px;margin-bottom:18px}}
.card{{background:#18212e;border-radius:16px;padding:16px;margin-bottom:14px}}
label{{display:block;font-weight:600;margin-bottom:6px;font-size:14px}}
input,textarea{{width:100%;box-sizing:border-box;background:#0f1520;color:#fff;border:1px solid #2b394d;border-radius:10px;padding:10px 12px;font-size:14px}}
textarea{{min-height:76px;resize:vertical}}
.tip{{color:#8fa1b8;font-size:12px;margin-top:5px}}
button{{width:100%;background:#34b6ff;color:#08121b;border:0;border-radius:12px;padding:13px;font-size:16px;font-weight:700;cursor:pointer}}
.ok{{background:#153829;border:1px solid #2e8b57;color:#a8f5c7;border-radius:12px;padding:12px 14px;margin-bottom:14px;font-weight:600}}
</style>
</head>
<body>
<div class="wrap">
<h1>LibreTV 掌机配置助手</h1>
<div class="sub">仅在当前局域网内生效，提交后立即同步到掌机。</div>
{banner}
<form method="post" action="/save">
  <div class="card">
    <label>百度网盘 Cookie</label>
    <textarea name="baidu_cookie" placeholder="{baidu_hint}"></textarea>
    <div class="tip">也可直接在掌机「百度网盘」页面使用手机百度网盘 App 扫码登录。</div>
  </div>
  <div class="card">
    <label>夸克网盘 Cookie</label>
    <textarea name="quark_cookie" placeholder="{quark_hint}"></textarea>
    <div class="tip">也可直接在掌机「夸克网盘」页面使用手机夸克 App 扫码登录。</div>
  </div>
  <div class="card">
    <label>LibreTV v2 服务地址（可选）</label>
    <input type="url" name="server" value="{server_val}" placeholder="例如 http://192.168.31.10:8080">
  </div>
  <div class="card">
    <label>点播源清单 JSON 链接（可选，免部署服务端）</label>
    <input type="url" name="manifest" value="{manifest_val}" placeholder="例如 https://.../sources.json">
    <div class="tip">兼容标准 LibreTV / MacCMS JSON 格式，填完即可点击首页封面直接聚合搜片。</div>
  </div>
  <button type="submit">保存到掌机</button>
</form>
</div>
</body>
</html>"#,
        server_val = escape_attr(server),
        manifest_val = escape_attr(manifest),
    )
}
