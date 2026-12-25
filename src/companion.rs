use crate::api::Source;
use crate::app_name;
use crate::catalog::{self, SourceProbeResult};
use crate::network;
use serde::Serialize;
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

const MAX_FORM_BODY: u64 = 128 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ConfigUpdate {
    pub videos: Option<VideoImport>,
    pub server: Option<String>,
    pub source_manifest: Option<String>,
    pub custom_sources: Option<Vec<Source>>,
    pub baidu_cookie: Option<String>,
    pub quark_cookie: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VideoImport {
    pub entries: Vec<network::Input>,
    pub reply: Sender<Result<usize, &'static str>>,
}

#[derive(Serialize)]
struct ProbeSourcesResponse {
    total: usize,
    passed: usize,
    results: Vec<SourceProbeResult>,
}

#[derive(Serialize)]
struct SaveSourcesResponse {
    saved: usize,
    text: String,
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
        current_custom_sources: Vec<Source>,
        has_baidu: bool,
        has_quark: bool,
        english: bool,
        log_path: PathBuf,
    ) -> Option<Self> {
        Self::start_on(
            None,
            current_server,
            current_manifest,
            current_custom_sources,
            has_baidu,
            has_quark,
            english,
            log_path,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_on(
        bind_override: Option<&str>,
        current_server: String,
        current_manifest: String,
        current_custom_sources: Vec<Source>,
        has_baidu: bool,
        has_quark: bool,
        english: bool,
        log_path: PathBuf,
    ) -> Option<Self> {
        let server = match bind_override {
            Some(addr) => Server::http(addr).ok()?,
            None => Server::http("0.0.0.0:18329")
                .or_else(|_| Server::http("0.0.0.0:0"))
                .ok()?,
        };
        let port = server.server_addr().to_ip()?.port();
        let host = if bind_override.is_some() {
            "127.0.0.1".to_owned()
        } else {
            local_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned())
        };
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
                    current_custom_sources,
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

pub(crate) fn local_ipv4() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("223.5.5.5:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() => Some(ip.to_string()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    server: Server,
    stop: Arc<AtomicBool>,
    sender: Sender<ConfigUpdate>,
    base_path: String,
    english: bool,
    mut current_server: String,
    mut current_manifest: String,
    mut current_custom_sources: Vec<Source>,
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
            &mut current_custom_sources,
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
    current_custom_sources: &mut Vec<Source>,
    has_baidu: &mut bool,
    has_quark: &mut bool,
    log_path: &Path,
) {
    let path = request
        .url()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();
    let save_path = format!("{base_path}/save");
    let test_sources_path = format!("{base_path}/test-sources");
    let save_sources_path = format!("{base_path}/save-sources");
    let slash_path = format!("{base_path}/");

    if request.method() == &Method::Post && path == format!("{base_path}/videos") {
        handle_videos(request, sender, english);
        return;
    }

    if request.method() == &Method::Post && path == test_sources_path {
        let Some(raw) = read_request_body(&mut request) else {
            let _ = request
                .respond(Response::from_string("Payload too large").with_status_code(413));
            return;
        };
        let raw_sources = extract_custom_sources_payload(&request, &raw);
        let parsed = catalog::parse_custom_sources_input(&raw_sources);
        let results = catalog::probe_direct_sources(&parsed, english);
        let passed = results.iter().filter(|item| item.ok).count();
        let payload = ProbeSourcesResponse {
            total: results.len(),
            passed,
            results,
        };
        respond_json(request, &payload);
        return;
    }

    if request.method() == &Method::Post && path == save_sources_path {
        let Some(raw) = read_request_body(&mut request) else {
            let _ = request
                .respond(Response::from_string("Payload too large").with_status_code(413));
            return;
        };
        let raw_sources = extract_custom_sources_payload(&request, &raw);
        let sources = catalog::parse_custom_sources_input(&raw_sources);
        *current_custom_sources = sources.clone();
        let _ = sender.send(ConfigUpdate {
            videos: None,
            server: None,
            source_manifest: None,
            custom_sources: Some(sources.clone()),
            baidu_cookie: None,
            quark_cookie: None,
        });
        let payload = SaveSourcesResponse {
            saved: sources.len(),
            text: catalog::format_custom_sources_text(&sources),
        };
        respond_json(request, &payload);
        return;
    }

    if request.method() == &Method::Post && path == save_path {
        let Some(raw) = read_request_body(&mut request) else {
            let _ = request
                .respond(Response::from_string("Payload too large").with_status_code(413));
            return;
        };
        let mut server = None;
        let mut manifest = None;
        let mut custom_sources = None;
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
                "custom_sources" => {
                    let parsed = catalog::parse_custom_sources_input(&value);
                    *current_custom_sources = parsed.clone();
                    custom_sources = Some(parsed);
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
            videos: None,
            server,
            source_manifest: manifest,
            custom_sources,
            baidu_cookie,
            quark_cookie,
        });
        let banner = if english {
            "Sent to handheld! Check the handheld screen for verification status."
        } else {
            "已发送到掌机！请在掌机屏幕查看验证结果。"
        };
        let diag_log = crate::store::read_text_limited(log_path, 16 * 1024).unwrap_or_default();
        let html = render_page(
            base_path,
            &save_path,
            &test_sources_path,
            &save_sources_path,
            english,
            current_server,
            current_manifest,
            current_custom_sources,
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

    let diag_log = crate::store::read_text_limited(log_path, 16 * 1024).unwrap_or_default();
    let html = render_page(
        base_path,
        &save_path,
        &test_sources_path,
        &save_sources_path,
        english,
        current_server,
        current_manifest,
        current_custom_sources,
        *has_baidu,
        *has_quark,
        None,
        &diag_log,
    );
    respond_html(request, html);
}

fn handle_videos(mut request: Request, sender: &Sender<ConfigUpdate>, english: bool) {
    let Some(raw) = read_request_body(&mut request) else {
        let _ = request.respond(Response::empty(413));
        return;
    };
    let query = form_urlencoded::parse(&raw).collect::<std::collections::HashMap<_, _>>();
    let Some(raw) = query.get("videos") else {
        let _ = request.respond(Response::empty(400));
        return;
    };
    let entries = match network::parse(raw) {
        Ok(entries) => entries,
        Err(row) => {
            let error = if english { format!("Check line {row}. Limit 64 HTTP(S) links.") }
                else { format!("请检查第 {row} 行，最多 64 条 HTTP(S) 地址。") };
            respond_json(request, &serde_json::json!({"error": error}));
            return;
        }
    };
    match query.get("action").map(|action| action.as_ref()) {
        Some("test") => {
            let mut results = Vec::new();
            for chunk in entries.chunks(4) {
                thread::scope(|scope| {
                    let workers: Vec<_> = chunk.iter().map(|entry| {
                        scope.spawn(|| network::probe(&entry.url))
                    }).collect();
                    for worker in workers {
                        results.push(worker.join().unwrap_or(None));
                    }
                });
            }
            respond_json(request, &serde_json::json!({"results":results}));
        }
        Some("save") => {
            let (reply, ack) = mpsc::channel();
            let update = ConfigUpdate { videos: Some(VideoImport { entries, reply }), ..Default::default() };
            let _ = sender.send(update);
            match ack.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(count)) => respond_json(request, &serde_json::json!({"saved":count})),
                Ok(Err(error)) => respond_json(request, &serde_json::json!({"error":error})),
                Err(_) => { let _ = request.respond(Response::empty(503)); }
            }
        }
        _ => { let _ = request.respond(Response::empty(400)); }
    }
}

fn read_request_body(request: &mut Request) -> Option<Vec<u8>> {
    let mut raw = Vec::new();
    let _ = request
        .as_reader()
        .take(MAX_FORM_BODY + 1)
        .read_to_end(&mut raw);
    if raw.len() as u64 > MAX_FORM_BODY {
        None
    } else {
        Some(raw)
    }
}

fn extract_custom_sources_payload(request: &Request, raw: &[u8]) -> String {
    let is_plain_text = request.headers().iter().any(|header| {
        header.field.equiv("Content-Type")
            && header
                .value
                .as_str()
                .to_ascii_lowercase()
                .starts_with("text/plain")
    });
    if is_plain_text {
        return String::from_utf8_lossy(raw).into_owned();
    }
    for (key, value) in form_urlencoded::parse(raw) {
        if key == "custom_sources" {
            return value.into_owned();
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn respond_html(request: Request, html: String) {
    let response = Response::from_string(html).with_header(
        Header::from_bytes("Content-Type", "text/html; charset=utf-8").expect("valid header"),
    );
    let _ = request.respond(response);
}

fn respond_json(request: Request, payload: &impl Serialize) {
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    let response = Response::from_string(body).with_header(
        Header::from_bytes("Content-Type", "application/json; charset=utf-8")
            .expect("valid header"),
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
    test_sources_path: &str,
    save_sources_path: &str,
    english: bool,
    server: &str,
    manifest: &str,
    custom_sources: &[Source],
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
    let custom_sources_text = escape_attr(&catalog::format_custom_sources_text(custom_sources));
    let custom_count = custom_sources.len();
    let (
        custom_title,
        custom_count_suffix,
        custom_placeholder,
        custom_tip,
        btn_test_label,
        btn_save_label,
        btn_clear_label,
        js_i18n,
    ) = if english {
        (
            "Custom VOD Sources (Batch Paste + One-Click Test)",
            format!("{custom_count} saved"),
            "One per line: Name,https://host/api.php/provide/vod\nor bare domain / LibreTV JSON / TVBox JSON",
            "Paste your own MacCMS/LibreTV/TVBox source list, test reachability & stream format locally on the handheld, and save working sources to auto-load their catalog & categories on Home (max 32).",
            "Test Sources",
            "Save Checked",
            "Clear",
            r#"{"empty":"Paste at least one source URL or JSON first.","testing":"Testing sources concurrently on the handheld (about 2-6s)...","testFail":"Source test request failed. Check Wi-Fi connection.","noParsed":"No valid HTTP/domain sources were recognized.","summary":"Done: {passed} / {total} passed. Working sources are checked below.","noneChecked":"Check at least one source to save, or click Clear.","saving":"Saving to handheld...","saved":"Saved {saved} sources! Return to Home to browse by category and play.","cleared":"Cleared local custom sources on handheld.","saveFail":"Failed to save sources. Check Wi-Fi connection.","selectOk":"Select Passing","selectNone":"Unselect All","okTag":"OK","failTag":"FAIL","savedBadge":"{count} saved"}"#,
        )
    } else {
        (
            "自定义点播源（批量粘贴 + 一键测源）",
            format!("已存 {custom_count} 条"),
            "每行一条：名称,https://域名/api.php/provide/vod\n也支持直接粘贴域名、名称+空格+链接、LibreTV JSON 或 TVBox JSON",
            "把你的 MacCMS / LibreTV / TVBox 点播源批量粘贴到这里，先点击「一键检测可用源」并发测速并校验 m3u8/mp4 可播链接，保存后首页将自动加载片库与多分类，并支持全局聚合搜片（最多 32 条）。",
            "一键检测可用源",
            "保存勾选的可用源",
            "清空",
            r#"{"empty":"请先粘贴至少一条点播源链接或 JSON。","testing":"正在掌机本地并发测源并校验可播流（约 2–6 秒）…","testFail":"测源请求失败，请检查手机与掌机是否仍在同一 Wi-Fi。","noParsed":"未识别到有效的点播源链接或域名，请检查粘贴格式。","summary":"检测完成：{passed} / {total} 个可用（已自动勾选可用源并按延迟排序）。","noneChecked":"请至少勾选 1 个可用源，或直接点「清空」。","saving":"正在同步保存到掌机…","saved":"已保存 {saved} 个点播源！返回掌机首页即可直接按分类浏览并点播。","cleared":"已清空掌机本地自定义点播源。","saveFail":"保存失败，请检查局域网连接。","selectOk":"全选可用","selectNone":"取消全选","okTag":"可用","failTag":"不可用","savedBadge":"已存 {count} 条"}"#,
        )
    };
    let test_path_js = serde_json::to_string(test_sources_path).unwrap_or_else(|_| "\"\"".to_owned());
    let save_sources_path_js =
        serde_json::to_string(save_sources_path).unwrap_or_else(|_| "\"\"".to_owned());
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
            "Handheld Setup",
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
            "掌机配置助手",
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
    let title = format!("{} · {title}", app_name(english));
    let (video_title, video_help, video_test, video_save) = if english {
        ("Network videos · M3U8", "Paste one URL or name,URL per line. Add up to 64 links in Recent. Matching URLs keep favorites and progress. Testing checks playlists only.",
            "Test playlists", "Add to handheld")
    } else {
        ("网络视频 · M3U8", "每行一个地址，或填写「名称,地址」。最多保存 64 条，重复链接保留收藏和进度。在掌机「最近」中管理。检测仅检查清单。",
            "检测清单", "添加到掌机")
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
textarea.sources-box{{min-height:132px;font:13px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace}}
.tip{{color:#8fa1b8;font-size:12px;margin-top:5px}}
button{{width:100%;background:#34b6ff;color:#08121b;border:0;border-radius:12px;padding:13px;font-size:16px;font-weight:700;cursor:pointer}}
button:disabled{{opacity:.55;cursor:default}}
.btn-row{{display:flex;gap:8px;margin-top:10px;flex-wrap:wrap}}
.btn-row button{{width:auto;flex:1 1 120px;padding:10px 12px;font-size:14px;border-radius:10px}}
.btn-row button.secondary{{background:#223146;color:#e6f1ff;border:1px solid #354965}}
.btn-row button.ghost{{flex:0 0 auto;background:#1c2432;color:#b4c3d8;border:1px solid #2e3b50}}
.probe-status{{margin-top:10px;font-size:13px;border-radius:10px;padding:0;display:none}}
.probe-status.show{{display:block;padding:10px 12px}}
.probe-status.info{{background:#13263a;border:1px solid #285680;color:#bfe4ff}}
.probe-status.ok{{background:#153829;border:1px solid #2e8b57;color:#a8f5c7}}
.probe-status.err{{background:#3b1b22;border:1px solid #8a3444;color:#ffc1cc}}
.probe-tools{{display:flex;justify-content:flex-end;gap:12px;margin-top:10px;font-size:12px}}
.probe-tools a{{color:#63c5ff;text-decoration:none;font-weight:600;cursor:pointer}}
.probe-list{{margin-top:8px;display:flex;flex-direction:column;gap:8px}}
.probe-row{{display:flex;align-items:flex-start;gap:10px;background:#0f1520;border:1px solid #263447;border-radius:10px;padding:10px;margin:0;font-weight:400;cursor:pointer}}
.probe-row.ok{{border-color:#265f44}}
.probe-row.fail{{border-color:#4c2830;opacity:.82}}
.probe-row input[type=checkbox]{{width:18px;height:18px;margin:2px 0 0;flex:0 0 auto}}
.probe-meta{{min-width:0;flex:1}}
.probe-top{{display:flex;align-items:center;gap:6px;flex-wrap:wrap}}
.probe-name{{font-weight:700;font-size:14px;color:#eef3fa}}
.pill{{display:inline-block;padding:1px 7px;border-radius:999px;font-size:11px;font-weight:700}}
.pill.ok{{background:#174730;color:#9ef2c2}}
.pill.warn{{background:#463717;color:#ffe09c}}
.pill.fail{{background:#4b1f28;color:#ffb4c0}}
.pill.stream{{background:#183652;color:#8ad4ff}}
.probe-url{{color:#7e93ad;font-size:12px;word-break:break-all;margin-top:2px}}
.probe-msg{{color:#a9bbd0;font-size:12px;margin-top:3px}}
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
<div class="card">
  <label for="videos">{video_title}</label>
  <textarea id="videos" class="sources-box" placeholder="https://example.com/video.m3u8" spellcheck="false"></textarea>
  <div class="tip">{video_help}</div>
  <div class="btn-row">
    <button type="button" id="video-test" class="secondary">{video_test}</button>
    <button type="button" id="video-save">{video_save}</button>
  </div>
  <div id="video-status" class="probe-status" role="status" style="white-space:pre-line"></div>
</div>
<form method="post" action="{save_action}">
  <div class="card">
    <label for="custom_sources">{custom_title} · <span id="custom-count">{custom_count_suffix}</span></label>
    <textarea id="custom_sources" class="sources-box" name="custom_sources" placeholder="{custom_placeholder}">{custom_sources_text}</textarea>
    <div class="tip">{custom_tip}</div>
    <div class="btn-row">
      <button type="button" id="btn-test">{btn_test_label}</button>
      <button type="button" id="btn-save-sources" class="secondary">{btn_save_label}</button>
      <button type="button" id="btn-clear-sources" class="ghost">{btn_clear_label}</button>
    </div>
    <div id="probe-status" class="probe-status"></div>
    <div id="probe-tools" class="probe-tools" style="display:none"></div>
    <div id="probe-results" class="probe-list"></div>
  </div>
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
<script>
(function(){{
  const videos = document.getElementById("videos");
  const videoTest = document.getElementById("video-test");
  const videoSave = document.getElementById("video-save");
  const videoStatus = document.getElementById("video-status");
  const english = {english};
  async function sendVideos(action) {{
    if (!videos.value.trim()) {{ videos.focus(); return; }}
    videos.disabled = videoTest.disabled = videoSave.disabled = true;
    videoStatus.className = "probe-status show info";
    videoStatus.textContent = english ? "Working…" : "正在处理…";
    try {{
      const response = await fetch("{refresh_href}/videos", {{
        method: "POST", body: new URLSearchParams({{videos: videos.value, action}})
      }});
      if (!response.ok) throw new Error();
      const data = await response.json();
      if (data.error) {{
        videoStatus.className = "probe-status show err";
        videoStatus.textContent = data.error;
      }}
      else if (data.results) {{
        const lines = videos.value.split(/\r?\n/).filter(line => line.trim());
        videoStatus.textContent = data.results.map((count, index) => {{
          const state = count ? (english ? count + " stream(s)" : count + " 档") :
            (english ? "Unavailable" : "清单不可用");
          const name = /^https?:/i.test(lines[index].trim()) ? "" : lines[index].split(/[,，]/)[0];
          return (index + 1) + ". " + name + "  " + state;
        }}).join("\n");
      }} else {{
        videoStatus.className = "probe-status show ok";
        videoStatus.textContent = english ? "New or updated videos: " + data.saved :
          "已保存，新增或更新 " + data.saved + " 条";
        videos.value = "";
      }}
    }} catch {{
      videoStatus.className = "probe-status show err";
      videoStatus.textContent = english ? "Check the handheld and retry." : "请检查掌机连接后重试。";
    }} finally {{
      videos.disabled = videoTest.disabled = videoSave.disabled = false;
    }}
  }}
  videoTest.onclick = () => sendVideos("test");
  videoSave.onclick = () => sendVideos("save");
  const testPath = {test_path_js};
  const saveSourcesPath = {save_sources_path_js};
  const i18n = {js_i18n};
  const box = document.getElementById("custom_sources");
  const countEl = document.getElementById("custom-count");
  const btnTest = document.getElementById("btn-test");
  const btnSave = document.getElementById("btn-save-sources");
  const btnClear = document.getElementById("btn-clear-sources");
  const statusEl = document.getElementById("probe-status");
  const toolsEl = document.getElementById("probe-tools");
  const listEl = document.getElementById("probe-results");
  let lastResults = [];

  function setBusy(busy) {{
    btnTest.disabled = busy;
    btnSave.disabled = busy;
    btnClear.disabled = busy;
  }}

  function setStatus(kind, message) {{
    statusEl.className = "probe-status show " + kind;
    statusEl.textContent = message;
  }}

  function makePill(text, styleClass) {{
    const span = document.createElement("span");
    span.className = "pill " + styleClass;
    span.textContent = text;
    return span;
  }}

  function renderResults(results) {{
    lastResults = results;
    listEl.textContent = "";
    toolsEl.textContent = "";
    if (!results.length) {{
      toolsEl.style.display = "none";
      return;
    }}
    toolsEl.style.display = "flex";
    const selectOkLink = document.createElement("a");
    selectOkLink.textContent = i18n.selectOk;
    selectOkLink.onclick = function() {{
      listEl.querySelectorAll("input[type=checkbox]").forEach(function(inputEl, index) {{
        inputEl.checked = Boolean(lastResults[index] && lastResults[index].ok);
      }});
    }};
    const selectNoneLink = document.createElement("a");
    selectNoneLink.textContent = i18n.selectNone;
    selectNoneLink.onclick = function() {{
      listEl.querySelectorAll("input[type=checkbox]").forEach(function(inputEl) {{
        inputEl.checked = false;
      }});
    }};
    toolsEl.appendChild(selectOkLink);
    toolsEl.appendChild(selectNoneLink);

    results.forEach(function(item, index) {{
      const rowEl = document.createElement("label");
      rowEl.className = "probe-row " + (item.ok ? "ok" : "fail");
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = Boolean(item.ok);
      checkbox.dataset.index = String(index);

      const meta = document.createElement("div");
      meta.className = "probe-meta";

      const top = document.createElement("div");
      top.className = "probe-top";
      const nameEl = document.createElement("span");
      nameEl.className = "probe-name";
      nameEl.textContent = item.source.name || item.source.url;
      top.appendChild(nameEl);

      if (item.ok) {{
        const badgeStyle = item.stream_kind === "HTTP" ? "warn" : "ok";
        top.appendChild(makePill(i18n.okTag + " · " + item.latency_ms + "ms", badgeStyle));
        if (item.stream_kind) {{
          top.appendChild(makePill(item.stream_kind, "stream"));
        }}
      }} else {{
        top.appendChild(makePill(i18n.failTag, "fail"));
      }}

      const urlEl = document.createElement("div");
      urlEl.className = "probe-url";
      urlEl.textContent = item.source.url;

      const msgEl = document.createElement("div");
      msgEl.className = "probe-msg";
      msgEl.textContent = item.message;

      meta.appendChild(top);
      meta.appendChild(urlEl);
      meta.appendChild(msgEl);
      rowEl.appendChild(checkbox);
      rowEl.appendChild(meta);
      listEl.appendChild(rowEl);
    }});
  }}

  btnTest.onclick = async function() {{
    const rawText = box.value.trim();
    if (!rawText) {{
      setStatus("err", i18n.empty);
      return;
    }}
    setBusy(true);
    setStatus("info", i18n.testing);
    try {{
      const params = new URLSearchParams();
      params.set("custom_sources", rawText);
      const response = await fetch(testPath, {{
        method: "POST",
        headers: {{"Content-Type": "application/x-www-form-urlencoded;charset=UTF-8"}},
        body: params.toString()
      }});
      if (!response.ok) {{
        throw new Error("HTTP " + response.status);
      }}
      const data = await response.json();
      const results = Array.isArray(data.results) ? data.results : [];
      renderResults(results);
      if (!results.length) {{
        setStatus("err", i18n.noParsed);
      }} else {{
        const summary = i18n.summary
          .replace("{{passed}}", String(data.passed || 0))
          .replace("{{total}}", String(data.total || results.length));
        setStatus(data.passed > 0 ? "ok" : "err", summary);
      }}
    }} catch (_error) {{
      setStatus("err", i18n.testFail);
    }} finally {{
      setBusy(false);
    }}
  }};

  async function postSaveSources(rawText, isClear) {{
    setBusy(true);
    setStatus("info", i18n.saving);
    try {{
      const params = new URLSearchParams();
      params.set("custom_sources", rawText);
      const response = await fetch(saveSourcesPath, {{
        method: "POST",
        headers: {{"Content-Type": "application/x-www-form-urlencoded;charset=UTF-8"}},
        body: params.toString()
      }});
      if (!response.ok) {{
        throw new Error("HTTP " + response.status);
      }}
      const data = await response.json();
      box.value = data.text || "";
      if (countEl) {{
        countEl.textContent = i18n.savedBadge.replace("{{count}}", String(data.saved || 0));
      }}
      if (isClear || !data.saved) {{
        renderResults([]);
        setStatus("ok", i18n.cleared);
      }} else {{
        setStatus("ok", i18n.saved.replace("{{saved}}", String(data.saved)));
      }}
    }} catch (_error) {{
      setStatus("err", i18n.saveFail);
    }} finally {{
      setBusy(false);
    }}
  }}

  btnSave.onclick = function() {{
    if (lastResults.length > 0) {{
      const picked = [];
      listEl.querySelectorAll("input[type=checkbox]").forEach(function(inputEl, index) {{
        if (inputEl.checked && lastResults[index]) {{
          const src = lastResults[index].source;
          const cleanName = (src.name || "").replace(/[,\r\n]+/g, " ").trim();
          picked.push(cleanName ? cleanName + "," + src.url : src.url);
        }}
      }});
      if (!picked.length) {{
        setStatus("err", i18n.noneChecked);
        return;
      }}
      postSaveSources(picked.join("\n"), false);
      return;
    }}
    const rawText = box.value.trim();
    if (!rawText) {{
      setStatus("err", i18n.empty);
      return;
    }}
    postSaveSources(rawText, false);
  }};

  btnClear.onclick = function() {{
    postSaveSources("", true);
  }};
}})();
</script>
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
    use super::{render_page, Companion};
    use crate::api::Source;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tiny_http::{Header, Response, Server};

    #[test]
    fn renders_escaped_playback_diagnostics_on_companion_page() {
        let saved_sources = vec![Source {
            key: "demo".into(),
            name: "测试<源>".into(),
            url: "https://vod.example.test/api.php/provide/vod".into(),
            detail: None,
            is_adult: false,
        }];
        let html = render_page(
            "/s/deadbeef",
            "/s/deadbeef/save",
            "/s/deadbeef/test-sources",
            "/s/deadbeef/save-sources",
            false,
            "",
            "",
            &saved_sources,
            true,
            false,
            None,
            "[+1.234s] ready decoder=avdec_h264+avdec_aac <ok>",
        );
        assert!(html.contains("最近播放诊断日志"));
        assert!(html.contains("ready decoder=avdec_h264+avdec_aac &lt;ok&gt;"));
        assert!(html.contains(r#"href="/s/deadbeef""#));
        assert!(html.contains("自定义点播源（批量粘贴 + 一键测源）"));
        assert!(html.contains("测试&lt;源&gt;,https://vod.example.test/api.php/provide/vod"));
        assert!(html.contains("/s/deadbeef/test-sources"));
        assert!(html.contains("/s/deadbeef/save-sources"));
        assert!(html.contains("/s/deadbeef/videos"));
        assert!(html.contains("网络视频 · M3U8"));
        assert!(html.contains("probe-status show info"));
    }

    #[test]
    fn network_playlist_test_and_import_are_separate_from_catalog_sources() {
        let upstream = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", upstream.server_addr());
        let mock = std::thread::spawn(move || {
            for _ in 0..2 {
                let request = upstream.recv_timeout(Duration::from_secs(6)).unwrap().unwrap();
                let body = match request.url() {
                    "/video?sig=a%2Bb&key=2" => "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2\nhd.m3u8\n",
                    "/bad" => "<html>Not video</html>",
                    _ => panic!("unexpected URL"),
                };
                request.respond(Response::from_string(body)).unwrap();
            }
        });
        let companion = Companion::start_on(
            Some("127.0.0.1:0"), String::new(), String::new(), Vec::new(), false,
            false, true, PathBuf::from("/nonexistent-playback.log"),
        ).unwrap();
        let path = format!("{}/videos", companion.url);
        let url = format!("{base}/video?sig=a%2Bb&key=2");
        let batch = format!("Sample,{url}\n{base}/bad");
        let send = |action: &str, raw: &str| -> serde_json::Value {
            let response = crate::api::agent(Duration::from_secs(10)).post(&path)
                .send_form([("action", action), ("videos", raw)]).unwrap();
            serde_json::from_reader(response.into_body().into_reader()).unwrap()
        };
        assert_eq!(send("test", &batch)["results"], serde_json::json!([2, null]));
        mock.join().unwrap();
        assert!(send("save", "file:///secret")["error"].is_string());
        assert!(companion.poll().is_none());
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| send("save", &url));
            let update = companion.updates.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(update.custom_sources.is_none() && update.server.is_none());
            let import = update.videos.unwrap();
            assert_eq!(import.entries.len(), 1);
            assert_eq!(import.entries[0].url.as_str(), url);
            import.reply.send(Ok(1)).unwrap();
            assert_eq!(worker.join().unwrap()["saved"], 1);
        });
    }

    #[test]
    fn companion_tests_and_saves_custom_sources_over_http() {
        let mock_server = Server::http("127.0.0.1:0").expect("bind mock vod");
        let mock_port = mock_server.server_addr().to_ip().expect("mock ip").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let mock_handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                let Ok(Some(request)) = mock_server.recv_timeout(Duration::from_millis(40)) else {
                    continue;
                };
                let req_url = request.url().to_owned();
                let (status, body) = if req_url.starts_with("/good") {
                    (
                        200,
                        r#"{"list":[{"vod_id":7,"vod_name":"测试片","vod_play_url":"第1集$https://cdn.example.test/a.m3u8"}]}"#,
                    )
                } else {
                    (404, "not found")
                };
                let response = Response::from_string(body)
                    .with_status_code(status)
                    .with_header(
                        Header::from_bytes("Content-Type", "application/json").expect("header"),
                    );
                let _ = request.respond(response);
            }
        });

        let companion = Companion::start_on(
            Some("127.0.0.1:0"),
            String::new(),
            String::new(),
            Vec::new(),
            false,
            false,
            false,
            PathBuf::from("/nonexistent-playback.log"),
        )
        .expect("start companion");

        let http = crate::api::agent(Duration::from_secs(10));
        let good_url = format!("http://127.0.0.1:{mock_port}/good");
        let bad_url = format!("http://127.0.0.1:{mock_port}/bad");
        let batch = format!("可用演示源,{good_url}\n失效演示源,{bad_url}");

        let test_resp = http
            .post(&format!("{}/test-sources", companion.url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send_form([("custom_sources", batch.as_str())])
            .expect("post test-sources");
        assert_eq!(test_resp.status().as_u16(), 200);
        let test_json: serde_json::Value =
            serde_json::from_reader(test_resp.into_body().into_reader()).expect("parse probe json");
        assert_eq!(test_json["total"], 2);
        assert_eq!(test_json["passed"], 1);
        assert_eq!(test_json["results"][0]["ok"], true);
        assert_eq!(test_json["results"][0]["stream_kind"], "HLS");
        assert_eq!(test_json["results"][1]["ok"], false);

        let save_resp = http
            .post(&format!("{}/save-sources", companion.url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send_form([("custom_sources", format!("可用演示源,{good_url}").as_str())])
            .expect("post save-sources");
        assert_eq!(save_resp.status().as_u16(), 200);
        let save_json: serde_json::Value =
            serde_json::from_reader(save_resp.into_body().into_reader()).expect("parse save json");
        assert_eq!(save_json["saved"], 1);
        assert!(save_json["text"]
            .as_str()
            .unwrap_or_default()
            .contains(&good_url));

        let mut received = None;
        for _ in 0..20 {
            if let Some(update) = companion.poll() {
                received = Some(update);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let update = received.expect("companion emitted ConfigUpdate");
        let saved = update.custom_sources.expect("custom_sources present");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name, "可用演示源");
        assert_eq!(saved[0].url, good_url);

        drop(companion);
        stop.store(true, Ordering::Relaxed);
        let _ = mock_handle.join();
    }
}
