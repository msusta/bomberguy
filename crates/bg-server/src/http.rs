//! HTTP: status page, client downloads from `dist_dir`, JSON API.
//!
//! Routes: `GET /`, `GET /download/<file>`, `GET /api/info`, `GET /api/scoreboard`.
//! Downloads only serve names that appear in a fresh listing of `dist_dir` (regular files
//! directly inside it), so no request path can escape the directory.

use crate::Published;
use crate::util::html_escape;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_PARALLEL_DOWNLOADS: usize = 8;

pub fn spawn(
    server: Server,
    dist_dir: Option<PathBuf>,
    published: Arc<Published>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("bg-http".into())
        .spawn(move || {
            let downloads = Arc::new(AtomicUsize::new(0));
            while !stop.load(Ordering::Relaxed) {
                match server.recv_timeout(crate::net::POLL * 5) {
                    Ok(Some(req)) => handle(req, dist_dir.as_deref(), &published, &downloads),
                    Ok(None) => {}
                    Err(e) => {
                        log::warn!("http: {e}");
                        std::thread::sleep(crate::net::POLL);
                    }
                }
            }
        })
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

fn text(status: u16, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(body)
        .with_status_code(status)
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
}

fn json<T: serde::Serialize>(v: &T) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    Response::from_string(body).with_header(header("Content-Type", "application/json"))
}

fn handle(req: Request, dist: Option<&Path>, published: &Published, downloads: &Arc<AtomicUsize>) {
    if *req.method() != Method::Get && *req.method() != Method::Head {
        let _ = req.respond(text(405, "method not allowed"));
        return;
    }
    let path = req.url().split(['?', '#']).next().unwrap_or("").to_string();
    log::debug!("http GET {path}");
    let resp = match path.as_str() {
        "/" | "/index.html" => Response::from_string(index_page(dist, published))
            .with_header(header("Content-Type", "text/html; charset=utf-8")),
        "/api/info" => json(&published.info()),
        "/api/scoreboard" => json(&published.scoreboard()),
        p if p.starts_with("/download/") => {
            serve_download(req, &p["/download/".len()..], dist, downloads);
            return;
        }
        _ => text(404, "not found"),
    };
    let _ = req.respond(resp);
}

/// Regular files directly in `dist`, sorted by name.
pub fn list_dist(dist: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dist) {
        for e in rd.flatten() {
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if let Ok(md) = std::fs::metadata(e.path())
                && md.is_file()
            {
                out.push((name, md.len()));
            }
        }
    }
    out.sort();
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn serve_download(req: Request, raw: &str, dist: Option<&Path>, downloads: &Arc<AtomicUsize>) {
    let Some(dist) = dist else {
        let _ = req.respond(text(404, "no downloads on this server"));
        return;
    };
    let Some(name) = percent_decode(raw) else {
        let _ = req.respond(text(400, "bad path"));
        return;
    };
    // Only exact names from the directory listing; never join untrusted paths otherwise.
    if name.contains(['/', '\\'])
        || name.contains("..")
        || !list_dist(dist).iter().any(|(n, _)| *n == name)
    {
        let _ = req.respond(text(404, "not found"));
        return;
    }
    if downloads.load(Ordering::Relaxed) >= MAX_PARALLEL_DOWNLOADS {
        let _ = req.respond(text(503, "too many downloads, retry shortly"));
        return;
    }
    let file = match std::fs::File::open(dist.join(&name)) {
        Ok(f) => f,
        Err(_) => {
            let _ = req.respond(text(404, "not found"));
            return;
        }
    };
    downloads.fetch_add(1, Ordering::Relaxed);
    let downloads = downloads.clone();
    let spawned = std::thread::Builder::new()
        .name("bg-http-dl".into())
        .spawn(move || {
            let resp = Response::from_file(file)
                .with_header(header("Content-Type", "application/octet-stream"))
                .with_header(header(
                    "Content-Disposition",
                    &format!("attachment; filename=\"{}\"", name.replace('"', "")),
                ));
            let _ = req.respond(resp);
            downloads.fetch_sub(1, Ordering::Relaxed);
        });
    if spawned.is_err() {
        log::warn!("http: could not spawn download thread");
    }
}

fn index_page(dist: Option<&Path>, published: &Published) -> String {
    let info = published.info();
    let mut s = String::new();
    let name = html_escape(&info.name);
    s.push_str(&format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{name}</title>\
         <style>body{{font-family:sans-serif;margin:2em}}table{{border-collapse:collapse}}\
         td,th{{border:1px solid #999;padding:4px 8px}}</style></head><body>\
         <h1>{name}</h1><p>Bomberguy server, build {} (protocol {}). Players: {}/{}{}.</p>",
        html_escape(&info.build),
        info.protocol,
        info.players,
        info.max_players,
        if info.in_match {
            ", match in progress"
        } else {
            ""
        }
    ));
    s.push_str("<h2>Download the game</h2>");
    let files = dist.map(list_dist).unwrap_or_default();
    if files.is_empty() {
        s.push_str("<p>No client downloads available.</p>");
    } else {
        s.push_str("<ul>");
        for (f, size) in files {
            s.push_str(&format!(
                "<li><a href=\"/download/{}\">{}</a> ({:.1} MB)</li>",
                percent_encode(&f),
                html_escape(&f),
                size as f64 / 1_048_576.0
            ));
        }
        s.push_str("</ul>");
    }
    s.push_str("<h2>Scoreboard</h2><table><tr><th>#</th><th>Name</th><th>Matches</th>\
                <th>Match wins</th><th>Round wins</th><th>Kills</th><th>Deaths</th><th>Suicides</th></tr>");
    for (i, e) in published.scoreboard().iter().enumerate() {
        s.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            i + 1,
            html_escape(&e.name),
            e.matches,
            e.match_wins,
            e.round_wins,
            e.kills,
            e.deaths,
            e.suicides
        ));
    }
    s.push_str("</table></body></html>");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent() {
        assert_eq!(percent_decode("a%20b").as_deref(), Some("a b"));
        assert_eq!(percent_decode("%2e%2e%2f").as_deref(), Some("../"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%2"), None);
        assert_eq!(percent_encode("a b/c"), "a%20b%2Fc");
    }
}
