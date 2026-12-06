use std::io::Read;
use std::net::{IpAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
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
}

impl Companion {
    pub fn start(
        current_server: String,
        current_manifest: String,
        has_baidu: bool,
        has_quark: bool,
        english: bool,
        log_path: PathBuf,
    ) -> Option<Self> {
        let server = Server::http("0.0.0.0:18329")
            .or_else(|_| Server::http("0.0.0.0:0"))
            .ok()?;
        let port = server.server_addr().to_ip()?.port();
        let host = local_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned());
        let mut raw_token = [0u8; 8];
        getrandom::fill(&mut raw_token).ok()?;
        let token: String = raw_token.iter().map(|byte| format!("{byte:02x}")).collect();
        let base_path = format!("/s/{token}");
        let url = format!("http://{host}:{port}{base_path}");
        let qr_png = crate::qr::encode(&url)?.to_png(220, 4)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let (sender, updates) = mpsc::channel();
        let _worker = thread::Builder::new()
            .name("libretv-companion".into())
            .spawn(move || {
                serve(
                    server,
                    stop_worker,
                    sender,
                    base_path,
                    english,
                    current_server,
                    current_manifest,
                    has_baidu,
                    has_quark,
                    log_path,
                )
            })
            .ok()?;
        Some(Self {
            url,
            qr_png,
            stop,
            updates,
        })
    }

    pub fn poll(&self) -> Option<ConfigUpdate> {
        self.updates.try_recv().ok()
    }
}

impl Drop for Companion {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
    base_path: String,
    english: bool,
    mut current_server: String,
    mut current_manifest: String,
    mut has_baidu: bool,
    mut has_quark: bool,
    log_path: PathBuf,
) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(80)) else {
            continue;
        };
        handle(
            request,
            &sender,
            &base_path,
            english,
            &mut current_server,
            &mut current_manifest,
            &mut has_baidu,
            &mut has_quark,
            &log_path,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn handle(
    mut request: Request,
    sender: &Sender<ConfigUpdate>,
    base_path: &str,
    english: bool,
    current_server: &mut String,
    current_manifest: &mut String,
    has_baidu: &mut bool,
    has_quark: &mut bool,
    log_path: &Path,
) {
    let path = request.url().split('?').next().unwrap_or_default();
    let save_path = format!("{base_path}/save");
    let slash_path = format!("{base_path}/");
    let diag_log = crate::store::read_text_limited(log_path, 16 * 1024).unwrap_or_default();
    if request.method() == &Method::Post && path == save_path {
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
        let banner = if english {
            "Sent to handheld! Check the handheld screen for verification status."
        } else {
            "已发送到掌机！请在掌机屏幕查看验证结果。"
        };
        let html = render_page(
            base_path,
            &save_path,
            english,
            current_server,
            current_manifest,
            *has_baidu,
            *has_quark,
            Some(banner),
            &diag_log,
        );
        respond_html(request, html);
        return;
    }

    if request.method() != &Method::Get || (path != base_path && path != slash_path) {
        let _ = request.respond(Response::empty(404));
        return;
    }

    let html = render_page(
        base_path,
        &save_path,
        english,
        current_server,
        current_manifest,
        *has_baidu,
        *has_quark,
        None,
        &diag_log,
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

#[allow(clippy::too_many_arguments)]
fn render_page(
    base_path: &str,
    save_path: &str,
    english: bool,
    server: &str,
    manifest: &str,
    has_baidu: bool,
    has_quark: bool,
    saved_banner: Option<&str>,
    diag_log: &str,
) -> String {
    let banner = saved_banner
        .map(|text| format!(r#"<div class="ok">{text}</div>"#))
        .unwrap_or_default();
    let (diag_title, diag_refresh, diag_empty) = if english {
        (
            "Recent Playback Diagnostics (sanitized, no cookies)",
            "Refresh log",
            "No playback diagnostics recorded yet.",
        )
    } else {
        (
            "最近播放诊断日志（已脱敏，不含 Cookie）",
            "刷新日志",
            "暂无播放诊断记录。",
        )
    };
    let diag_body = if diag_log.trim().is_empty() {
        escape_attr(diag_empty)
    } else {
        escape_attr(diag_log.trim())
    };
    let (
        lang,
        title,
        subtitle,
        baidu_label,
        baidu_hint,
        baidu_tip,
        quark_label,
        quark_hint,
        quark_tip,
        server_label,
        server_placeholder,
        manifest_label,
        manifest_placeholder,
        manifest_tip,
        submit_label,
    ) = if english {
        (
            "en",
            "LibreTV Handheld Setup",
            "Local LAN only. Submit to sync with your handheld immediately.",
            "Baidu Netdisk Cookie",
            if has_baidu {
                "Connected (leave blank to keep, paste a new Cookie to replace)"
            } else {
                "Paste pan.baidu.com Cookie (including BDUSS and STOKEN)"
            },
            "Or scan QR code directly on the Baidu Netdisk tab.",
            "Quark Drive Cookie",
            if has_quark {
                "Connected (leave blank to keep, paste a new Cookie to replace)"
            } else {
                "Paste pan.quark.cn Cookie (including __pus / __kps / __uid)"
            },
            "Or scan QR code directly on the Quark Drive tab.",
            "LibreTV v2 Server URL (optional)",
            "e.g. http://192.168.31.10:8080",
            "VOD Source Manifest JSON URL (optional, serverless)",
            "e.g. https://.../sources.json",
            "Compatible with standard LibreTV / MacCMS JSON manifests.",
            "Send to Handheld",
        )
    } else {
        (
            "zh-CN",
            "LibreTV 掌机配置助手",
            "仅在当前局域网内生效，提交后立即同步到掌机。",
            "百度网盘 Cookie",
            if has_baidu {
                "当前已绑定（留空保持不变，粘贴新 Cookie 可覆盖）"
            } else {
                "粘贴浏览器 pan.baidu.com 的 Cookie（含 BDUSS 和 STOKEN）"
            },
            "也可直接在掌机「百度网盘」页面使用手机百度网盘 App 扫码登录。",
            "夸克网盘 Cookie",
            if has_quark {
                "当前已绑定（留空保持不变，粘贴新 Cookie 可覆盖）"
            } else {
                "粘贴浏览器 pan.quark.cn 的 Cookie（含 __pus / __kps / __uid）"
            },
            "也可直接在掌机「夸克网盘」页面使用手机夸克 App 扫码登录。",
            "LibreTV v2 服务地址（可选）",
            "例如 http://192.168.31.10:8080",
            "点播源清单 JSON 链接（可选，免部署服务端）",
            "例如 https://.../sources.json",
            "兼容标准 LibreTV / MacCMS JSON 格式，填完即可点击首页封面直接聚合搜片。",
            "保存到掌机",
        )
    };
    format!(
        r#"<!doctype html>
<html lang="{lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title>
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
.diag-head{{display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:8px}}
.diag-head a{{color:#63c5ff;font-size:13px;text-decoration:none;font-weight:600}}
pre.diag{{margin:0;background:#0b1018;color:#b8c7dc;border:1px solid #243144;border-radius:10px;padding:10px;font:12px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace;white-space:pre-wrap;word-break:break-word;max-height:240px;overflow:auto}}
</style>
</head>
<body>
<div class="wrap">
<h1>{title}</h1>
<div class="sub">{subtitle}</div>
{banner}
<form method="post" action="{save_action}">
  <div class="card">
    <label>{baidu_label}</label>
    <textarea name="baidu_cookie" placeholder="{baidu_hint}"></textarea>
    <div class="tip">{baidu_tip}</div>
  </div>
  <div class="card">
    <label>{quark_label}</label>
    <textarea name="quark_cookie" placeholder="{quark_hint}"></textarea>
    <div class="tip">{quark_tip}</div>
  </div>
  <div class="card">
    <label>{server_label}</label>
    <input type="url" name="server" value="{server_val}" placeholder="{server_placeholder}">
  </div>
  <div class="card">
    <label>{manifest_label}</label>
    <input type="url" name="manifest" value="{manifest_val}" placeholder="{manifest_placeholder}">
    <div class="tip">{manifest_tip}</div>
  </div>
  <button type="submit">{submit_label}</button>
</form>
<div class="card" style="margin-top:16px">
  <div class="diag-head">
    <label style="margin:0">{diag_title}</label>
    <a href="{refresh_href}">{diag_refresh}</a>
  </div>
  <pre class="diag">{diag_body}</pre>
</div>
</div>
</body>
</html>"#,
        refresh_href = escape_attr(base_path),
        save_action = escape_attr(save_path),
        server_val = escape_attr(server),
        manifest_val = escape_attr(manifest),
    )
}

#[cfg(test)]
mod tests {
    use super::render_page;

    #[test]
    fn renders_escaped_playback_diagnostics_on_companion_page() {
        let html = render_page(
            "/s/deadbeef",
            "/s/deadbeef/save",
            false,
            "",
            "",
            true,
            false,
            None,
            "[+1.234s] ready decoder=avdec_h264+avdec_aac <ok>",
        );
        assert!(html.contains("最近播放诊断日志"));
        assert!(html.contains("ready decoder=avdec_h264+avdec_aac &lt;ok&gt;"));
        assert!(html.contains(r#"href="/s/deadbeef""#));
    }
}
