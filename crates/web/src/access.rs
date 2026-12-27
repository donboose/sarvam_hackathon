//! The path every request takes: received, checked, identified, allowed, handled.
//!
//! Each step consumes the one before, and only this module can build an [`Allowed`]. Routes are
//! registered through [`get`], [`post`] and [`any`], whose handlers take an `Allowed`, so a
//! handler that skips a check does not compile.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_LENGTH, COOKIE, ORIGIN};
use axum::http::{HeaderMap, request::Parts};
use axum::response::{IntoResponse, Response};
use axum::routing::{self, MethodRouter};

use crate::accounts::{self, User};
use crate::config::Network;
use crate::machines::Egress;
use crate::reject::Reject;
use crate::secrets;
use crate::server::App;

pub const SESSION_COOKIE: &str = "__Host-session";
pub const LOGIN_COOKIE: &str = "__Host-login";
pub const CSRF_HEADER: &str = "x-csrf-token";

/// The other end of the TCP connection, set by the server for each connection.
#[derive(Clone, Copy)]
pub struct Peer(pub SocketAddr);

/// Who may use a route, and how that is proved.
pub trait Policy: Send + 'static {
    type Who: Send;
    /// 0 means the body is never read.
    const MAX_BODY: usize = 0;
    const WORKS_WHEN_CLOSED: bool = false;

    fn identify(app: &App, head: &Head) -> impl Future<Output = Result<Self::Who, Reject>> + Send;

    fn permit(_app: &App, _headers: &HeaderMap, _who: &Self::Who) -> Result<(), Reject> {
        Ok(())
    }
}

struct Checked {
    head: Head,
    body: axum::body::Body,
}

/// What a policy may look at.
pub struct Head {
    parts: Parts,
    ip: IpAddr,
}

struct Identified<P: Policy> {
    checked: Checked,
    who: P::Who,
}

pub struct Allowed<P: Policy> {
    parts: Parts,
    body: Bytes,
    who: P::Who,
}

impl<P: Policy> Allowed<P> {
    pub fn who(&self) -> &P::Who {
        &self.who
    }

    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

fn check(app: &App, request: Request, max_body: usize) -> Result<Checked, Reject> {
    let (parts, body) = request.into_parts();
    let Some(Peer(peer)) = parts.extensions.get::<Peer>().copied() else {
        return Err(Reject::Internal);
    };
    let ip = client_ip(peer.ip(), &parts.headers, &app.config.trusted_proxies);
    app.limits
        .addresses
        .take(network_of(ip), Instant::now())
        .map_err(Reject::SlowDown)?;
    app.limits
        .bytes
        .check(network_of(ip), Instant::now())
        .map_err(Reject::SlowDown)?;
    let declared = parts.headers.get(CONTENT_LENGTH);
    let declared = declared.and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if max_body > 0 && declared.is_some_and(|length| length > max_body as u64) {
        return Err(Reject::TooLarge);
    }
    Ok(Checked {
        head: Head { parts, ip },
        body,
    })
}

impl Checked {
    async fn identify<P: Policy>(self, app: &App) -> Result<Identified<P>, Reject> {
        if app.egress() == Egress::Closed && !P::WORKS_WHEN_CLOSED {
            return Err(Reject::Closed);
        }
        let who = P::identify(app, &self.head).await?;
        Ok(Identified { checked: self, who })
    }
}

impl<P: Policy> Identified<P> {
    async fn allow(self, app: &App) -> Result<Allowed<P>, Reject> {
        let Checked { head, body } = self.checked;
        let parts = head.parts;
        P::permit(app, &parts.headers, &self.who)?;
        let body = if P::MAX_BODY == 0 {
            Bytes::new()
        } else {
            axum::body::to_bytes(body, P::MAX_BODY)
                .await
                .map_err(|_| Reject::TooLarge)?
        };
        Ok(Allowed {
            parts,
            body,
            who: self.who,
        })
    }
}

async fn admit<P: Policy>(app: &App, request: Request) -> Result<Allowed<P>, Reject> {
    check(app, request, P::MAX_BODY)?
        .identify::<P>(app)
        .await?
        .allow(app)
        .await
}

type Routes = MethodRouter<Arc<App>>;

macro_rules! guarded {
    ($name:ident) => {
        pub fn $name<P, F, R>(handler: F) -> Routes
        where
            P: Policy,
            F: Fn(Arc<App>, Allowed<P>) -> R + Clone + Send + Sync + 'static,
            R: Future<Output = Result<Response, Reject>> + Send + 'static,
        {
            routing::$name(
                move |State(app): State<Arc<App>>, request: Request| async move {
                    let api = request.uri().path().starts_with("/api/");
                    let result = match admit::<P>(&app, request).await {
                        Ok(allowed) => handler(app.clone(), allowed).await,
                        Err(reject) => Err(reject),
                    };
                    match result {
                        Ok(response) => response,
                        Err(Reject::Closed) if !api => app.closed_page.clone().into_response(),
                        Err(reject) => reject.into_response(),
                    }
                },
            )
        }
    };
}

guarded!(get);
guarded!(post);
guarded!(any);

/// Anyone, for public files.
pub struct Public;

impl Policy for Public {
    type Who = ();

    async fn identify(_: &App, _: &Head) -> Result<(), Reject> {
        Ok(())
    }
}

/// Anyone, but slowly: for starting and finishing a login.
pub struct SigningIn;

impl Policy for SigningIn {
    type Who = ();

    async fn identify(app: &App, head: &Head) -> Result<(), Reject> {
        app.limits
            .logins
            .take(network_of(head.ip), Instant::now())
            .map_err(Reject::SlowDown)
    }
}

pub struct Member {
    pub user: User,
    /// The raw session token from the cookie.
    pub session: String,
}

/// Anyone, along with who they are if signed in.
pub struct Visitor;

impl Policy for Visitor {
    type Who = Option<Member>;

    async fn identify(app: &App, head: &Head) -> Result<Self::Who, Reject> {
        let Some(session) = cookie(&head.parts.headers, SESSION_COOKIE) else {
            return Ok(None);
        };
        let session = session.to_owned();
        let (now, id) = (app.now(), secrets::hash(&session));
        let user = app
            .store
            .run(move |tx| accounts::session_user(tx, now, &id))
            .await?;
        Ok(user.map(|user| Member { user, session }))
    }
}

/// A signed-in person reading their own data.
pub struct SignedIn;

impl Policy for SignedIn {
    type Who = Member;

    async fn identify(app: &App, head: &Head) -> Result<Member, Reject> {
        let member = Visitor::identify(app, head).await?;
        let member = member.ok_or(Reject::SignIn)?;
        app.limits
            .users
            .take(member.user.id, Instant::now())
            .map_err(Reject::SlowDown)?;
        Ok(member)
    }
}

/// A signed-in person changing something, from our own pages.
pub struct SignedInWrite;

impl Policy for SignedInWrite {
    type Who = Member;
    const MAX_BODY: usize = 16 * 1024;

    async fn identify(app: &App, head: &Head) -> Result<Member, Reject> {
        SignedIn::identify(app, head).await
    }

    fn permit(app: &App, headers: &HeaderMap, who: &Member) -> Result<(), Reject> {
        let one = |name: &str| {
            let mut values = headers.get_all(name).iter();
            let value = values.next()?.as_bytes();
            values.next().is_none().then_some(value)
        };
        let origin = one(ORIGIN.as_str()).is_some_and(|o| o == app.config.origin.as_bytes());
        let expected = secrets::csrf_token(&who.session);
        let token = one(CSRF_HEADER).is_some_and(|t| secrets::same(t, expected.as_bytes()));
        if origin && token {
            Ok(())
        } else {
            Err(Reject::Forbidden)
        }
    }
}

/// The machine that runs the tests.
pub struct Worker;

impl Policy for Worker {
    type Who = ();
    const MAX_BODY: usize = 256 * 1024;
    /// So a finished run is not lost.
    const WORKS_WHEN_CLOSED: bool = true;

    async fn identify(app: &App, head: &Head) -> Result<(), Reject> {
        let expected = app.config.worker_token_sha256.ok_or(Reject::NotFound)?;
        let token = head.parts.headers.get(AUTHORIZATION);
        let token = token.and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
        match token {
            Some(token) if secrets::same(&secrets::hash(token), &expected) => Ok(()),
            Some(_) | None => Err(Reject::WorkerToken),
        }
    }
}

/// Our cookies are always 64 hex characters; anything else is ignored.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
        .filter(|value| value.len() == 64 && secrets::is_hex(value))
}

/// Walks `X-Forwarded-For` from the right, past proxies we trust. Whatever a visitor writes
/// into the header themselves ends up further left and is never reached.
pub fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[Network]) -> IpAddr {
    let is_trusted = |ip: IpAddr| trusted.iter().any(|network| network.contains(ip));
    let mut ip = peer.to_canonical();
    let values: Vec<_> = headers.get_all("x-forwarded-for").iter().collect();
    let hops = values
        .iter()
        .rev()
        .flat_map(|value| value.to_str().unwrap_or_default().rsplit(','));
    for hop in hops {
        if !is_trusted(ip) {
            break;
        }
        match hop.trim().parse::<IpAddr>() {
            Ok(next) => ip = next.to_canonical(),
            Err(_) => break,
        }
    }
    ip
}

/// One IPv6 customer usually has a whole /64.
pub fn network_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn forwarded_addresses_are_believed_only_from_trusted_proxies() {
        let trusted = [
            Network::parse("127.0.0.1").unwrap(),
            Network::parse("173.245.48.0/20").unwrap(),
        ];
        for (peer, forwarded, want) in [
            ("127.0.0.1", vec!["203.0.113.9"], "203.0.113.9"),
            ("::ffff:127.0.0.1", vec!["203.0.113.9"], "203.0.113.9"),
            ("198.51.100.1", vec!["203.0.113.9"], "198.51.100.1"),
            ("127.0.0.1", vec!["1.1.1.1, 203.0.113.9"], "203.0.113.9"),
            ("127.0.0.1", vec!["1.1.1.1", "203.0.113.9"], "203.0.113.9"),
            (
                "127.0.0.1",
                vec!["203.0.113.9, 173.245.48.7"],
                "203.0.113.9",
            ),
            ("127.0.0.1", vec!["203.0.113.9, junk"], "127.0.0.1"),
            ("127.0.0.1", vec![], "127.0.0.1"),
            ("127.0.0.1", vec!["2001:db8::1"], "2001:db8::1"),
        ] {
            let mut headers = HeaderMap::new();
            for value in &forwarded {
                headers.append("x-forwarded-for", value.parse().unwrap());
            }
            let got = client_ip(ip(peer), &headers, &trusted);
            assert_eq!(got, ip(want), "{peer} {forwarded:?}");
        }
    }

    #[test]
    fn ipv6_neighbours_share_a_limit() {
        let same = network_of(ip("2001:db8::1")) == network_of(ip("2001:db8::ffff:1"));
        assert!(same);
        assert_ne!(
            network_of(ip("2001:db8:0:1::1")),
            network_of(ip("2001:db8::1"))
        );
        assert_ne!(network_of(ip("10.0.0.1")), network_of(ip("10.0.0.2")));
    }

    #[test]
    fn reads_our_cookies_only() {
        let token = "a".repeat(64);
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            format!("a=b; {SESSION_COOKIE}={token}").parse().unwrap(),
        );
        assert_eq!(cookie(&headers, SESSION_COOKIE), Some(token.as_str()));
        assert_eq!(cookie(&headers, LOGIN_COOKIE), None);
        headers.insert(COOKIE, format!("{SESSION_COOKIE}=short").parse().unwrap());
        assert_eq!(cookie(&headers, SESSION_COOKIE), None);
    }
}
