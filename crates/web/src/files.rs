//! The prebuilt site, held in memory. Requests only ever look names up in a map, never on disk.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use axum::body::{Body, Bytes};
use axum::http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, ETAG,
    IF_NONE_MATCH, LOCATION, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;

use crate::secrets;

const MAX_SITE: u64 = 32 * 1024 * 1024;
const REVALIDATE: &str = "no-cache";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

#[derive(Default)]
pub struct Files(HashMap<String, File>);

struct File {
    content_type: &'static str,
    cache: &'static str,
    hash: String,
    plain: Bytes,
    br: Option<Bytes>,
    gzip: Option<Bytes>,
}

enum Found<'a> {
    File(&'a File),
    /// A folder asked for without its final slash.
    Folder(String),
    Missing,
}

impl Files {
    pub fn load(root: &Path) -> Result<Self> {
        let mut raw = HashMap::new();
        let mut left = MAX_SITE;
        read_folder(root, "", &mut raw, &mut left)
            .with_context(|| format!("reading the site in {}", root.display()))?;
        Ok(Self::from_raw(raw))
    }

    fn from_raw(mut raw: HashMap<String, Bytes>) -> Self {
        let names: Vec<String> = raw.keys().cloned().collect();
        let mut encoded = HashMap::new();
        for name in names {
            let base = name.strip_suffix(".br").or(name.strip_suffix(".gz"));
            if base.is_some_and(|base| raw.contains_key(base))
                && let Some((name, bytes)) = raw.remove_entry(&name)
            {
                encoded.insert(name, bytes);
            }
        }
        let files = raw.into_iter().map(|(name, plain)| {
            // A copy that isn't smaller would only waste egress.
            let mut smaller = |suffix: &str| {
                encoded
                    .remove(&format!("{name}{suffix}"))
                    .filter(|bytes: &Bytes| bytes.len() < plain.len())
            };
            let file = File {
                content_type: content_type(&name),
                cache: if has_content_hash(&name) {
                    IMMUTABLE
                } else {
                    REVALIDATE
                },
                hash: secrets::hex(&secrets::hash_bytes(&plain)[..12]),
                br: smaller(".br"),
                gzip: smaller(".gz"),
                plain,
            };
            (name, file)
        });
        Self(files.collect())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn find(&self, path: &str) -> Found<'_> {
        let Some(name) = percent_decode(path).and_then(|p| Some(p.strip_prefix('/')?.to_owned()))
        else {
            return Found::Missing;
        };
        if name.is_empty() || name.ends_with('/') {
            return match self.0.get(&format!("{name}index.html")) {
                Some(file) => Found::File(file),
                None => Found::Missing,
            };
        }
        if let Some(file) = self
            .0
            .get(&name)
            .or_else(|| self.0.get(&format!("{name}.html")))
        {
            return Found::File(file);
        }
        // Only plain names, so the value is safe in a `Location` header.
        if is_plain_path(&name) && self.0.contains_key(&format!("{name}/index.html")) {
            return Found::Folder(format!("/{name}/"));
        }
        Found::Missing
    }

    /// The path itself if it is a page of this site. Anything else could send people elsewhere.
    pub fn page<'a>(&self, path: &'a str) -> Option<&'a str> {
        if !path.strip_prefix('/').is_some_and(is_plain_path) {
            return None;
        }
        match self.find(path) {
            Found::File(file) if file.content_type.starts_with("text/html") => Some(path),
            Found::Folder(_) => Some(path),
            Found::File(_) | Found::Missing => None,
        }
    }

    pub fn respond(&self, method: &Method, path: &str, headers: &HeaderMap) -> Response {
        match self.find(path) {
            Found::File(file) => file.respond(StatusCode::OK, method, headers),
            Found::Folder(location) => {
                let mut response = Response::new(Body::empty());
                *response.status_mut() = StatusCode::MOVED_PERMANENTLY;
                if let Ok(location) = HeaderValue::from_str(&location) {
                    response.headers_mut().insert(LOCATION, location);
                }
                let cache = HeaderValue::from_static(REVALIDATE);
                response.headers_mut().insert(CACHE_CONTROL, cache);
                response
            }
            Found::Missing => match self.0.get("404.html") {
                Some(file) => file.respond(StatusCode::NOT_FOUND, method, headers),
                None => {
                    let mut response = Response::new(Body::from("Not found\n"));
                    *response.status_mut() = StatusCode::NOT_FOUND;
                    let kind = HeaderValue::from_static("text/plain; charset=utf-8");
                    response.headers_mut().insert(CONTENT_TYPE, kind);
                    response
                }
            },
        }
    }
}

impl File {
    fn respond(&self, status: StatusCode, method: &Method, request: &HeaderMap) -> Response {
        let (body, encoding) = self.choose(request);
        let tag = match encoding {
            Some(encoding) => format!("\"{}-{encoding}\"", self.hash),
            None => format!("\"{}\"", self.hash),
        };
        let unchanged = status == StatusCode::OK && self.matches(request);
        let mut response = Response::new(if unchanged || method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(body.clone())
        });
        *response.status_mut() = if unchanged {
            StatusCode::NOT_MODIFIED
        } else {
            status
        };
        let headers = response.headers_mut();
        let cache = if status == StatusCode::OK {
            self.cache
        } else {
            REVALIDATE
        };
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
        if let Ok(tag) = HeaderValue::from_str(&tag) {
            headers.insert(ETAG, tag);
        }
        if self.br.is_some() || self.gzip.is_some() {
            headers.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        if !unchanged {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(self.content_type));
            headers.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
            if let Some(encoding) = encoding {
                headers.insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
            }
        }
        response
    }

    fn choose(&self, request: &HeaderMap) -> (&Bytes, Option<&'static str>) {
        match (&self.br, &self.gzip) {
            (Some(br), _) if accepts(request, "br") => (br, Some("br")),
            (_, Some(gzip)) if accepts(request, "gzip") => (gzip, Some("gzip")),
            (_, _) => (&self.plain, None),
        }
    }

    /// Any encoding of the same content counts: whichever one the browser has, it is current.
    fn matches(&self, request: &HeaderMap) -> bool {
        request
            .get_all(IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(|tag| tag.trim())
            .any(|tag| {
                let tag = tag.strip_prefix("W/").unwrap_or(tag).trim_matches('"');
                let hash = tag.split_once('-').map_or(tag, |(hash, _)| hash);
                tag == "*" || hash == self.hash
            })
    }
}

fn accepts(request: &HeaderMap, encoding: &str) -> bool {
    let mut any = false;
    for value in request.get_all(ACCEPT_ENCODING) {
        for item in value.to_str().unwrap_or_default().split(',') {
            let mut parts = item.split(';').map(str::trim);
            let name = parts.next().unwrap_or_default();
            let refused = parts
                .filter_map(|part| part.strip_prefix("q="))
                .any(|q| q.trim().parse::<f32>().is_ok_and(|q| q <= 0.0));
            if name.eq_ignore_ascii_case(encoding) {
                return !refused;
            }
            any |= name == "*" && !refused;
        }
    }
    any
}

fn read_folder(
    folder: &Path,
    prefix: &str,
    out: &mut HashMap<String, Bytes>,
    left: &mut u64,
) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        let path = format!("{prefix}{name}");
        if kind.is_dir() {
            read_folder(&entry.path(), &format!("{path}/"), out, left)?;
        } else if kind.is_file() {
            let size = entry.metadata()?.len();
            ensure!(size <= *left, "the site is larger than {MAX_SITE} bytes");
            *left -= size;
            out.insert(path, std::fs::read(entry.path())?.into());
        }
    }
    Ok(())
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map_or("", |(_, extension)| extension) {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// `app.3fa91c02.js` or `app-3fa91c02.js`, but never a page.
fn has_content_hash(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name);
    let Some((stem, extension)) = file.rsplit_once('.') else {
        return false;
    };
    let hash = stem.rsplit_once(['.', '-']).map_or("", |(_, hash)| hash);
    extension != "html"
        && hash.len() >= 8
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_plain_path(path: &str) -> bool {
    !path.starts_with('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
}

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let pair = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            if !secrets::is_hex(pair) {
                return None;
            }
            out.push(u8::from_str_radix(pair, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Files {
        let raw = [
            ("index.html", "<h1>home, long enough</h1>"),
            ("index.html.br", "br"),
            ("index.html.gz", "gzip"),
            ("app.3fa91c02.js", "js"),
            ("app.3fa91c02.js.br", "larger than js"),
            ("r/livekit/index.html", "livekit"),
            ("r/livekit/odia.html", "odia"),
            ("alone.br", "not a copy of anything"),
        ];
        let raw = raw.map(|(name, body)| (name.to_owned(), Bytes::from(body)));
        Files::from_raw(raw.into_iter().collect())
    }

    fn get(path: &str, headers: &[(&'static str, &str)]) -> Response {
        let headers = headers
            .iter()
            .map(|(name, value)| (name.parse().unwrap(), HeaderValue::from_str(value).unwrap()))
            .collect();
        site().respond(&Method::GET, path, &headers)
    }

    fn header(response: &Response, name: &str) -> String {
        let value = response.headers().get(name);
        value.map_or("", |v| v.to_str().unwrap()).to_owned()
    }

    #[test]
    fn chooses_an_encoding() {
        for (accept, want) in [
            ("", ""),
            ("identity", ""),
            ("gzip", "gzip"),
            ("gzip, deflate, br, zstd", "br"),
            ("br;q=0, gzip", "gzip"),
            ("br;q=0.0, *", "gzip"),
            ("*", "br"),
            ("*;q=0", ""),
            ("BR", "br"),
        ] {
            let response = get("/", &[("accept-encoding", accept)]);
            assert_eq!(header(&response, "content-encoding"), want, "{accept}");
            assert_eq!(header(&response, "vary"), "Accept-Encoding");
        }
        let larger = get("/app.3fa91c02.js", &[("accept-encoding", "br")]);
        assert_eq!(header(&larger, "content-encoding"), "");
        assert_eq!(header(&larger, "content-length"), "2");
    }

    #[test]
    fn revalidates() {
        let tag = header(&get("/", &[("accept-encoding", "br")]), "etag");
        assert!(tag.ends_with("-br\""));
        for sent in [
            tag.clone(),
            format!("W/{tag}"),
            format!("\"x\", {tag}"),
            "*".into(),
        ] {
            let response = get("/", &[("if-none-match", &sent)]);
            assert_eq!(response.status(), 304, "{sent}");
            assert_eq!(header(&response, "content-length"), "");
        }
        assert_eq!(get("/", &[("if-none-match", "\"old\"")]).status(), 200);
        assert_eq!(header(&get("/", &[]), "cache-control"), "no-cache");
        assert!(header(&get("/app.3fa91c02.js", &[]), "cache-control").contains("immutable"));
    }

    #[test]
    fn finds_only_what_was_loaded() {
        for (path, status) in [
            ("/", 200),
            ("/index.html", 200),
            ("/%69ndex.html", 200),
            ("/r/livekit/", 200),
            ("/r/livekit/odia", 200),
            ("/r/livekit", 301),
            ("/r/livekit/odia/", 404),
            ("/index.html.br", 404),
            ("/alone.br", 200),
            ("//index.html", 404),
            ("//", 404),
            ("/../Cargo.toml", 404),
            ("/r/../index.html", 404),
            ("/%2e%2e/%2e%2e/etc/passwd", 404),
            ("/..%2f..%2fetc%2fpasswd", 404),
            ("/%00", 404),
            ("/%", 404),
            ("/%+1", 404),
            ("/%ff", 404),
            ("*", 404),
        ] {
            assert_eq!(get(path, &[]).status(), status, "{path}");
        }
        assert_eq!(header(&get("/r/livekit", &[]), "location"), "/r/livekit/");
    }

    #[test]
    fn pages_to_return_to() {
        let site = site();
        for good in ["/", "/r/livekit", "/r/livekit/", "/r/livekit/odia"] {
            assert_eq!(site.page(good), Some(good));
        }
        for bad in [
            "",
            "//",
            "//evil.example",
            "/\\evil.example",
            "https://evil.example/",
            "/%69ndex.html",
            "/missing",
            "/app.3fa91c02.js",
            "/r/livekit\r\nSet-Cookie: a=b",
        ] {
            assert_eq!(site.page(bad), None, "{bad}");
        }
    }

    #[test]
    fn hashed_names() {
        for (name, want) in [
            ("a/app.3fa91c02.js", true),
            ("app-3fa91c02ff.css", true),
            ("app.js", false),
            ("jquery.min.js", false),
            ("app.3FA91C02.js", false),
            ("page.3fa91c02.html", false),
            ("3fa91c02.js", false),
        ] {
            assert_eq!(has_content_hash(name), want, "{name}");
        }
    }
}
