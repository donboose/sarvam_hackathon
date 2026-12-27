//! Serves the Dobara site from memory, with GitHub login and a queue of test reruns.
//!
//! Settings come from environment variables. With none set, it serves `dist/` read-only.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `DOBARA_WEB_LISTEN` | `127.0.0.1:8080` | Address to listen on. HTTPS is the proxy's job. |
//! | `DOBARA_WEB_DIST` | `dist` | The built site, with `.br` and `.gz` copies beside each file. |
//! | `DOBARA_WEB_RESULTS` | `results/latest.json` | Results. Only tests listed here can be rerun. |
//! | `DOBARA_WEB_DATABASE` | `dobara-web.sqlite` | SQLite file. Its folder must be writable. |
//! | `DOBARA_WEB_ORIGIN` | none | Public address, such as `https://dobara.example`. Needed for login. |
//! | `DOBARA_WEB_GITHUB_CLIENT_ID` | none | GitHub OAuth app, with callback `<origin>/auth/callback`. |
//! | `DOBARA_WEB_GITHUB_CLIENT_SECRET` | none | Its secret. Without both, there is no login. |
//! | `DOBARA_WEB_WORKER_TOKEN_SHA256` | none | SHA-256 of the worker's token, in hex. Without it, no reruns. |
//! | `DOBARA_WEB_TRUSTED_PROXIES` | none | Addresses or networks, separated by commas, whose `X-Forwarded-For` is believed. |
//! | `DOBARA_WEB_EGRESS_INTERFACE` | none | Network interface to count, such as `eth0`. Without it, egress is not limited. |
//! | `DOBARA_WEB_EGRESS_LIMIT_BYTES` | `1000000000` | Egress allowed per calendar month (UTC). |
//! | `DOBARA_WEB_MIRROR_URL` | none | `https` address of a copy to link to when egress runs out. |
//!
//! Make a worker token with `openssl rand -hex 32`, and its hash with
//! `printf %s "$TOKEN" | sha256sum`.
//!
//! Behind Caddy on the same machine, set `DOBARA_WEB_TRUSTED_PROXIES=127.0.0.1`, plus
//! Cloudflare's networks when it is in front, or all visitors share one rate limit.
//!
//! `SIGHUP` loads the site and results again. `SIGTERM` stops after open requests finish.

use anyhow::{Context, Result};
use dobara_web::config::Config;
use dobara_web::server::{App, serve};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

/// Two threads, to match the server's two CPUs.
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    if config.listen.ip().is_loopback() && config.trusted_proxies.is_empty() {
        eprintln!("no trusted proxies: behind a proxy, all visitors would share one rate limit");
    }
    if config.egress_interface.is_none() {
        eprintln!("no egress interface: egress is not limited");
    }
    let listener = TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("listening on {}", config.listen))?;
    let app = App::new(config).await?;
    eprintln!("serving on http://{}", listener.local_addr()?);

    let mut reload = signal(SignalKind::hangup())?;
    let reloader = app.clone();
    tokio::spawn(async move {
        while reload.recv().await.is_some() {
            let app = reloader.clone();
            match tokio::task::spawn_blocking(move || app.reload()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("reload failed, keeping the old site: {error:#}"),
                Err(error) => eprintln!("reload failed, keeping the old site: {error}"),
            }
        }
    });

    let mut terminate = signal(SignalKind::terminate())?;
    serve(app, listener, async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    })
    .await;
    Ok(())
}
