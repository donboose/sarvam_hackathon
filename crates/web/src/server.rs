use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tower::ServiceExt;

use crate::access::{self, Peer, client_ip, network_of};
use crate::catalog::Catalog;
use crate::config::Config;
use crate::egress::{self, Meter};
use crate::files::Files;
use crate::limiter::Limiter;
use crate::machines::Egress;
use crate::reject::Reject;
use crate::store::{Store, StoreResult};
use crate::{accounts, api, auth, jobs};

const MAX_CONNECTIONS: usize = 512;
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECTION_LIFETIME: Duration = Duration::from_secs(300);
const CLOSING_TIME: Duration = Duration::from_secs(5);
const METER_EVERY: Duration = Duration::from_secs(5);
const SAVE_METER_EVERY: Duration = Duration::from_secs(60);
const SAVE_METER_BYTES: u64 = 256 * 1024;
const CLEAN_UP_EVERY: Duration = Duration::from_secs(60);

/// Each address may download this much at once, and as much again each day. Without it, one
/// visitor could use the whole month's egress. Mobile networks put many people behind one
/// address, so it allows well over 1,000 first visits.
const BYTES_PER_DAY: u32 = 30_000_000;
/// Roughly what the status line and headers add.
const HEADER_BYTES: u64 = 700;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; \
                   connect-src 'self'; manifest-src 'self'; form-action 'self'; \
                   base-uri 'none'; frame-ancestors 'none'";

pub struct App {
    pub config: Config,
    pub store: Store,
    pub limits: Limits,
    pub http: Option<reqwest::Client>,
    pub github_slots: Semaphore,
    pub closed_page: ClosedPage,
    /// Seconds added to the system clock, so tests can move time.
    pub clock_offset: AtomicI64,
    site: RwLock<Arc<Site>>,
    egress: RwLock<Egress>,
}

pub struct Site {
    pub files: Files,
    pub catalog: Catalog,
}

pub struct Limits {
    pub addresses: Limiter<IpAddr>,
    pub bytes: Limiter<IpAddr>,
    pub logins: Limiter<IpAddr>,
    pub users: Limiter<i64>,
}

impl App {
    pub async fn new(config: Config) -> Result<Arc<Self>> {
        let store = Store::open(&config.database)?;
        let now = system_time();
        let egress = store.run(move |tx| egress::saved_state(tx, now)).await?;
        Ok(Arc::new(Self {
            site: RwLock::new(Arc::new(Site::load(&config)?)),
            egress: RwLock::new(egress),
            http: config.github.as_ref().map(auth::client).transpose()?,
            github_slots: Semaphore::new(8),
            closed_page: ClosedPage::new(config.mirror_url.as_deref()),
            limits: Limits {
                addresses: Limiter::new(8192, 300, 5.0),
                bytes: Limiter::new(8192, BYTES_PER_DAY, f64::from(BYTES_PER_DAY) / 86_400.0),
                logins: Limiter::new(4096, 20, 0.2),
                users: Limiter::new(2048, 60, 1.0),
            },
            clock_offset: AtomicI64::new(0),
            store,
            config,
        }))
    }

    pub fn now(&self) -> i64 {
        system_time() + self.clock_offset.load(Ordering::Relaxed)
    }

    pub fn egress(&self) -> Egress {
        *self.egress.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_egress(&self, state: Egress) {
        *self.egress.write().unwrap_or_else(PoisonError::into_inner) = state;
    }

    pub fn site(&self) -> Arc<Site> {
        self.site
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Reads the files again and swaps them in together. On an error the old ones stay.
    pub fn reload(&self) -> Result<()> {
        let site = Arc::new(Site::load(&self.config)?);
        *self.site.write().unwrap_or_else(PoisonError::into_inner) = site;
        Ok(())
    }

    pub fn takes_reruns(&self) -> bool {
        let open = match self.egress() {
            Egress::Normal | Egress::Saving => true,
            Egress::Essential | Egress::Closed => false,
        };
        open && self.config.github.is_some()
            && self.config.worker_token_sha256.is_some()
            && !self.site().catalog.is_empty()
    }
}

impl Site {
    fn load(config: &Config) -> Result<Self> {
        let site = Self {
            files: Files::load(&config.dist)?,
            catalog: Catalog::load(&config.results)?,
        };
        let (files, tests) = (site.files.len(), site.catalog.len());
        eprintln!("loaded {files} files and {tests} tests that can be rerun");
        Ok(site)
    }
}

fn system_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_secs() as i64)
}

#[derive(Clone)]
pub struct ClosedPage(String);

impl ClosedPage {
    fn new(mirror: Option<&str>) -> Self {
        let link = mirror.map_or(String::new(), |url| {
            let url = url
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;");
            format!("<p><a href=\"{url}\">Open the copy of this site</a>")
        });
        Self(format!(
            "<!doctype html><html lang=en><meta charset=utf-8>\
             <meta name=viewport content=\"width=device-width\"><title>Dobara</title>\
             <h1>Dobara is resting</h1>\
             <p>This server has used its data for the month.{link}"
        ))
    }
}

impl IntoResponse for ClosedPage {
    fn into_response(self) -> Response {
        let headers = [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (RETRY_AFTER, "86400"),
        ];
        (StatusCode::SERVICE_UNAVAILABLE, headers, self.0).into_response()
    }
}

fn router(app: Arc<App>) -> Router {
    use access::{any, get, post};
    Router::new()
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/logout", post(auth::logout))
        .route("/api/me", get(api::me))
        .route("/api/reruns", get(api::mine).merge(post(api::ask)))
        .route("/api/reruns/{id}", get(api::one))
        .route("/api/worker/lease", post(api::lease))
        .route("/api/worker/results", post(api::results))
        .fallback(any(api::files))
        .with_state(app)
}

async fn answer(app: Arc<App>, router: Router, peer: SocketAddr, mut request: Request) -> Response {
    let started = Instant::now();
    request.extensions_mut().insert(Peer(peer));
    let name = log_name(request.uri().path());
    let method = request.method().clone();
    let ip = client_ip(peer.ip(), request.headers(), &app.config.trusted_proxies);

    let mut response = match tokio::time::timeout(REQUEST_TIMEOUT, router.oneshot(request)).await {
        Ok(Ok(response)) => response,
        Ok(Err(never)) => match never {},
        Err(_) => Reject::Busy.into_response(),
    };
    add_headers(&app, &mut response);
    let sent = response.body().size_hint().lower() + HEADER_BYTES;
    app.limits
        .bytes
        .charge(network_of(ip), sent, Instant::now());
    let status = response.status();
    if name != "file" || status.is_server_error() {
        let ms = started.elapsed().as_millis();
        eprintln!(
            "{:.8} {name} {} {ms}ms {}",
            method.as_str(),
            status.as_u16(),
            short_ip(ip)
        );
    }
    response
}

fn add_headers(app: &App, response: &mut Response) {
    let headers = response.headers_mut();
    let mut set = |name: &'static str, value: &'static str| {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    };
    set("content-security-policy", CSP);
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "same-origin");
    set("cross-origin-opener-policy", "same-origin");
    set("cross-origin-resource-policy", "same-origin");
    set(
        "permissions-policy",
        "camera=(), geolocation=(), microphone=()",
    );
    if app.config.origin.starts_with("https:") {
        set("strict-transport-security", "max-age=31536000");
    }
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
}

/// Never the raw path or query, which can hold login codes or whatever a visitor typed.
fn log_name(path: &str) -> &'static str {
    const KNOWN: [&str; 7] = [
        "/auth/login",
        "/auth/callback",
        "/auth/logout",
        "/api/me",
        "/api/reruns",
        "/api/worker/lease",
        "/api/worker/results",
    ];
    if let Some(name) = KNOWN.iter().find(|name| **name == path) {
        name
    } else if path.starts_with("/api/reruns/") {
        "/api/reruns/{id}"
    } else {
        "file"
    }
}

/// Enough to spot a noisy network, not a person.
fn short_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        IpAddr::V6(v6) => {
            let [a, b, c, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}::/48")
        }
    }
}

/// Serves until `stop` finishes, then lets open requests end.
pub async fn serve(app: Arc<App>, listener: TcpListener, stop: impl Future<Output = ()>) {
    let router = router(app.clone());
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let (closing, _) = watch::channel(false);
    let background = tokio::spawn(background(app.clone()));
    let mut stop = std::pin::pin!(stop);
    loop {
        // Waiting for a slot first leaves extra connections in the kernel's queue.
        let accepted = async {
            let slot = slots.clone().acquire_owned().await;
            (slot, listener.accept().await)
        };
        let (slot, accepted) = tokio::select! {
            () = &mut stop => break,
            pair = accepted => pair,
        };
        match accepted {
            Ok((stream, peer)) => {
                let connection = connection(
                    app.clone(),
                    router.clone(),
                    stream,
                    peer,
                    closing.subscribe(),
                );
                tokio::spawn(async move {
                    connection.await;
                    drop(slot);
                });
            }
            Err(error) => {
                eprintln!("accept failed: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    background.abort();
    let _ = closing.send(true);
    let all = slots.acquire_many(MAX_CONNECTIONS as u32);
    let _ = tokio::time::timeout(CLOSING_TIME, all).await;
}

async fn connection(
    app: Arc<App>,
    router: Router,
    stream: TcpStream,
    peer: SocketAddr,
    mut closing: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let service = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
        let (app, router) = (app.clone(), router.clone());
        async move { Ok::<_, Infallible>(answer(app, router, peer, request.map(Body::new)).await) }
    });
    let mut connection = std::pin::pin!(
        http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_TIMEOUT)
            .max_buf_size(16 * 1024)
            .max_headers(64)
            .serve_connection(TokioIo::new(stream), service)
    );
    tokio::select! {
        _ = connection.as_mut() => return,
        _ = tokio::time::sleep(CONNECTION_LIFETIME) => {}
        _ = closing.changed() => {}
    }
    connection.as_mut().graceful_shutdown();
    let _ = tokio::time::timeout(CLOSING_TIME, connection).await;
}

async fn background(app: Arc<App>) {
    let meter = app.config.egress_interface.as_deref();
    let meter = meter.map(Meter::for_interface);
    tokio::join!(watch_egress(&app, meter), clean_up(&app));
}

/// Reads the counter often but saves it only when it moved enough, or once a minute.
pub async fn watch_egress(app: &App, meter: Option<Meter>) {
    let Some(meter) = meter else {
        return;
    };
    let mut saved: Option<(u64, Instant)> = None;
    let mut ticks = tokio::time::interval(METER_EVERY);
    loop {
        ticks.tick().await;
        let reading = match meter.read() {
            Ok(reading) => reading,
            Err(error) => {
                eprintln!("cannot read the egress counter: {error}");
                continue;
            }
        };
        let recent = saved.is_some_and(|(counter, at)| {
            reading.counter.abs_diff(counter) < SAVE_METER_BYTES && at.elapsed() < SAVE_METER_EVERY
        });
        if recent {
            continue;
        }
        let (now, limit, counter) = (app.now(), app.config.egress_limit, reading.counter);
        let result: StoreResult<_> = app
            .store
            .run(move |tx| egress::record(tx, now, &reading, limit))
            .await;
        match result {
            Ok((state, used)) => {
                saved = Some((counter, Instant::now()));
                if state != app.egress() {
                    eprintln!("egress is now {}: {used} of {limit} bytes", state.as_str());
                    app.set_egress(state);
                }
            }
            Err(error) => eprintln!("cannot save egress: {error}"),
        }
    }
}

async fn clean_up(app: &App) {
    let mut ticks = tokio::time::interval(CLEAN_UP_EVERY);
    loop {
        ticks.tick().await;
        let now = app.now();
        let result: StoreResult<()> = app
            .store
            .run(move |tx| {
                jobs::clean_up(tx, now)?;
                accounts::clean_up(tx, now)
            })
            .await;
        if let Err(error) = result {
            eprintln!("clean-up failed: {error}");
        }
    }
}
