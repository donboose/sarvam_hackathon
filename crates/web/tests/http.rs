//! Runs the real server on a local port, with a pretend GitHub beside it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use dobara_web::config::{Config, Github, Network};
use dobara_web::egress::Meter;
use dobara_web::machines::Egress;
use dobara_web::secrets;
use dobara_web::server::{App, serve, watch_egress};
use reqwest::{Method, Response};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

const ORIGIN: &str = "https://dobara.example";
const WORKER: &str = "worker-token";
const SESSION: &str = "__Host-session";
const LOGIN: &str = "__Host-login";

/// Codes GitHub has given out: which user, and the PKCE challenge they belong to.
#[derive(Default)]
struct Hub {
    codes: Mutex<HashMap<String, (i64, String)>>,
    seen: Mutex<Vec<HashMap<String, String>>>,
}

async fn hub_token(
    State(hub): State<Arc<Hub>>,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, String) {
    hub.seen.lock().unwrap().push(form.clone());
    match form["code"].as_str() {
        "huge" => return (StatusCode::OK, " ".repeat(1_000_000)),
        "junk" => return (StatusCode::OK, "<html>".into()),
        "down" => return (StatusCode::BAD_GATEWAY, String::new()),
        _ => {}
    }
    let Some((user, challenge)) = hub.codes.lock().unwrap().remove(&form["code"]) else {
        let error = json!({"error": "bad_verification_code"});
        return (StatusCode::OK, error.to_string());
    };
    let verifier = secrets::hash(&form["code_verifier"]);
    let good = BASE64_URL_SAFE_NO_PAD.encode(verifier) == challenge
        && form["client_secret"] == "secret"
        && form["redirect_uri"] == format!("{ORIGIN}/auth/callback");
    let answer = if good {
        json!({"access_token": format!("token-{user}"), "scope": "", "token_type": "bearer"})
    } else {
        json!({"error": "incorrect_client_credentials"})
    };
    (StatusCode::OK, answer.to_string())
}

async fn hub_user(headers: HeaderMap) -> Json<Value> {
    let token = headers["authorization"].to_str().unwrap();
    let id: i64 = token
        .strip_prefix("Bearer token-")
        .unwrap()
        .parse()
        .unwrap();
    let login = if id == 666 {
        "<script>".into()
    } else {
        format!("user-{id}")
    };
    Json(json!({"id": id, "login": login, "email": "private@example.com"}))
}

struct Site {
    address: SocketAddr,
    app: Arc<App>,
    hub: Arc<Hub>,
    http: reqwest::Client,
    folder: PathBuf,
}

struct User {
    session: String,
    csrf: String,
}

impl Site {
    async fn start() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(change: impl FnOnce(&mut Config)) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder =
            std::env::temp_dir().join(format!("dobara-web-{}-{count}", std::process::id()));
        std::fs::create_dir_all(folder.join("dist/r/livekit")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
        write("dist/index.html", "<h1>the plain home page</h1>");
        write("dist/index.html.br", "brotli");
        write("dist/index.html.gz", "gzip");
        write("dist/app.3fa91c02.js", "let a;");
        write("dist/r/livekit/odia.html", "odia");
        write("dist/.secret", "hidden");
        write("private.txt", "outside the site");
        std::os::unix::fs::symlink(folder.join("private.txt"), folder.join("dist/link.txt"))
            .unwrap();
        let row = |check: &str| {
            json!({"integration": "livekit", "check": check, "variant": null,
                   "target": "release", "state": "broken"})
        };
        let rows: Vec<_> = ["a", "b", "c", "d", "e", "f"].map(row).into();
        write("latest.json", &json!({"results": rows}).to_string());

        let hub = Arc::new(Hub::default());
        let hub_routes = Router::new()
            .route("/login/oauth/access_token", post(hub_token))
            .route("/user", get(hub_user))
            .with_state(hub.clone());
        let hub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_url = format!("http://{}", hub_listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(hub_listener, hub_routes).await });

        let mut config = Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            dist: folder.join("dist"),
            results: folder.join("latest.json"),
            database: folder.join("web.sqlite"),
            origin: ORIGIN.into(),
            github: Some(Github {
                client_id: "client".into(),
                client_secret: "secret".into(),
                web: hub_url.clone(),
                api: hub_url,
            }),
            worker_token_sha256: Some(secrets::hash(WORKER)),
            trusted_proxies: vec![Network::parse("127.0.0.1").unwrap()],
            egress_interface: None,
            egress_limit: 1_000_000_000,
            mirror_url: Some("https://mirror.example/?a=1&b=\"2".into()),
        };
        change(&mut config);
        let listener = TcpListener::bind(config.listen).await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = App::new(config).await.unwrap();
        tokio::spawn(serve(app.clone(), listener, std::future::pending()));
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            address,
            app,
            hub,
            http,
            folder,
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: impl Into<reqwest::Body>,
    ) -> Response {
        let mut request = self
            .http
            .request(method, format!("http://{}{path}", self.address))
            .body(body);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.send().await.unwrap()
    }

    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        self.send(Method::GET, path, headers, "").await
    }

    /// Starts a login. Gives the state, the browser's cookie, and a code from GitHub.
    async fn start_login(&self, user: i64, next: &str) -> (String, String, String) {
        let response = self.get(&format!("/auth/login?next={next}"), &[]).await;
        assert_eq!(response.status(), 303);
        let to = Url::parse(header(&response, "location")).unwrap();
        let query: HashMap<_, _> = to.query_pairs().into_owned().collect();
        assert_eq!(query["code_challenge_method"], "S256");
        assert!(!query.contains_key("scope"));
        let code = format!("code-{user}-{}", secrets::random_id());
        let challenge = query["code_challenge"].clone();
        let mut codes = self.hub.codes.lock().unwrap();
        codes.insert(code.clone(), (user, challenge));
        (query["state"].clone(), new_cookie(&response, LOGIN), code)
    }

    async fn callback(&self, state: &str, code: &str, cookies: &str) -> Response {
        let path = format!("/auth/callback?code={code}&state={state}");
        self.get(&path, &[("cookie", cookies)]).await
    }

    async fn sign_in(&self, id: i64) -> User {
        let (state, browser, code) = self.start_login(id, "/").await;
        let cookies = format!("{LOGIN}={browser}");
        let response = self.callback(&state, &code, &cookies).await;
        assert_eq!(header(&response, "location"), "/");
        let session = new_cookie(&response, SESSION);
        let me = self.me(&session).await;
        assert_eq!(me["user"]["name"], format!("user-{id}"));
        User {
            csrf: me["csrf"].as_str().unwrap().into(),
            session,
        }
    }

    async fn me(&self, session: &str) -> Value {
        let cookies = format!("{SESSION}={session}");
        json_of(self.get("/api/me", &[("cookie", &cookies)]).await).await
    }

    async fn ask(&self, user: &User, check: &str) -> (u16, Value) {
        let cookies = format!("{SESSION}={}", user.session);
        let headers = [
            ("cookie", cookies.as_str()),
            ("origin", ORIGIN),
            ("x-csrf-token", &user.csrf),
            ("content-type", "application/json"),
        ];
        let body = json!({"integration": "livekit", "check": check, "target": "release"});
        let response = self
            .send(Method::POST, "/api/reruns", &headers, body.to_string())
            .await;
        (response.status().as_u16(), json_of(response).await)
    }

    async fn worker(&self, path: &str, body: Value) -> (u16, Value) {
        let bearer = format!("Bearer {WORKER}");
        let headers = [
            ("authorization", bearer.as_str()),
            ("content-type", "application/json"),
        ];
        let path = format!("/api/worker/{path}");
        let response = self
            .send(Method::POST, &path, &headers, body.to_string())
            .await;
        (response.status().as_u16(), json_of(response).await)
    }

    fn pass(&self, seconds: i64) {
        self.app.clock_offset.fetch_add(seconds, Ordering::Relaxed);
    }

    /// Sends bytes exactly as given and reads until the server closes.
    async fn raw(&self, bytes: &[u8]) -> String {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(bytes).await.unwrap();
        let mut answer = Vec::new();
        let read = stream.read_to_end(&mut answer);
        let _ = tokio::time::timeout(Duration::from_secs(3), read).await;
        String::from_utf8_lossy(&answer).into_owned()
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn header<'a>(response: &'a Response, name: &str) -> &'a str {
    let value = response.headers().get(name);
    value.map_or("", |value| value.to_str().unwrap())
}

fn new_cookie(response: &Response, name: &str) -> String {
    let cookies = response.headers().get_all("set-cookie").iter();
    let cookie = cookies
        .map(|value| value.to_str().unwrap())
        .find(|value| value.starts_with(name))
        .unwrap();
    for part in ["Path=/", "Secure", "HttpOnly", "SameSite=Lax"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert!(!cookie.contains("Domain"));
    let value = cookie.split(['=', ';']).nth(1).unwrap();
    value.to_owned()
}

async fn json_of(response: Response) -> Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

#[tokio::test]
async fn serves_files_with_security_headers() {
    let site = Site::start().await;
    let home = site.get("/", &[("accept-encoding", "gzip, br")]).await;
    assert_eq!(home.status(), 200);
    assert_eq!(header(&home, "content-encoding"), "br");
    assert_eq!(header(&home, "content-length"), "6");
    let csp = header(&home, "content-security-policy");
    assert!(csp.starts_with("default-src 'none'") && !csp.contains("unsafe"));
    assert_eq!(header(&home, "x-content-type-options"), "nosniff");
    assert_eq!(
        header(&home, "strict-transport-security"),
        "max-age=31536000"
    );

    let tag = header(&home, "etag").to_owned();
    let again = site.get("/", &[("if-none-match", &tag)]).await;
    assert_eq!(again.status(), 304);
    assert!(!header(&again, "content-security-policy").is_empty());
    assert_eq!(again.bytes().await.unwrap().len(), 0);

    let head = site.send(Method::HEAD, "/", &[], "").await;
    assert_eq!(header(&head, "content-length"), "28");
    let script = site.get("/app.3fa91c02.js", &[]).await;
    assert!(header(&script, "cache-control").contains("immutable"));
    assert_eq!(site.send(Method::POST, "/", &[], "").await.status(), 405);
    assert_eq!(
        site.send(Method::GET, "/api/me", &[], "").await.status(),
        200
    );
    assert_eq!(
        site.send(Method::PUT, "/api/me", &[], "").await.status(),
        405
    );
}

#[tokio::test]
async fn nothing_outside_the_site_is_served() {
    let site = Site::start().await;
    for path in [
        "/../private.txt",
        "/r/../../private.txt",
        "/%2e%2e/private.txt",
        "/..%2fprivate.txt",
        "/..\\private.txt",
        "/.secret",
        "/link.txt",
        "//etc/passwd",
        "/index.html.br",
        "/index.html%00",
        "/api/../private.txt",
        "/api/unknown",
    ] {
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let answer = site.raw(request.as_bytes()).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
        assert!(!answer.contains("hidden") && !answer.contains("outside"));
    }
}

#[tokio::test]
async fn survives_malformed_requests() {
    let site = Site::start().await;
    let long = format!("GET /{} HTTP/1.1\r\nHost: x\r\n\r\n", "a".repeat(40_000));
    let many = format!("GET / HTTP/1.1\r\n{}\r\n", "A: b\r\n".repeat(100));
    let smuggle = "POST /api/reruns HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\
                   Transfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET /api/me HTTP/1.1\r\n\r\n";
    for bytes in [
        &b"\x00\x01\x02\r\n\r\n"[..],
        b"GET\r\n\r\n",
        b"GET / HTTP/9.9\r\n\r\n",
        b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
        b"GET / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        b"GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
        long.as_bytes(),
        many.as_bytes(),
    ] {
        let answer = site.raw(bytes).await;
        assert!(!answer.starts_with("HTTP/1.1 2"), "{answer}");
    }
    let answer = site.raw(smuggle.as_bytes()).await;
    assert_eq!(answer.matches("HTTP/1.1").count(), 1, "{answer}");
    assert_eq!(site.get("/", &[]).await.status(), 200);
}

#[tokio::test]
async fn signs_in_and_out() {
    let site = Site::start().await;
    let nobody = json_of(site.get("/api/me", &[]).await).await;
    assert_eq!(
        nobody,
        json!({"login": true, "reruns": true, "mode": "normal", "user": null})
    );

    let (state, browser, code) = site.start_login(7, "/r/livekit/odia").await;
    let cookies = format!("{LOGIN}={browser}");
    let response = site.callback(&state, &code, &cookies).await;
    assert_eq!(header(&response, "location"), "/r/livekit/odia");
    assert_eq!(
        new_cookie(&response, LOGIN),
        "",
        "the login cookie is removed"
    );
    let session = new_cookie(&response, SESSION);
    let me = site.me(&session).await;
    assert_eq!(me["user"], json!({"name": "user-7", "left": 5}));

    let database = std::fs::read(site.folder.join("web.sqlite")).unwrap();
    let log = std::fs::read(site.folder.join("web.sqlite-wal")).unwrap();
    let stored = String::from_utf8_lossy(&[database, log].concat()).into_owned();
    assert!(stored.contains("user-7"));
    for secret in [session.as_str(), &state, &browser, "token-7", "private@"] {
        assert!(!stored.contains(secret), "{secret} was stored");
    }

    let cookies = format!("{SESSION}={session}");
    let headers = [
        ("cookie", cookies.as_str()),
        ("origin", ORIGIN),
        ("x-csrf-token", me["csrf"].as_str().unwrap()),
    ];
    let out = site.send(Method::POST, "/auth/logout", &headers, "").await;
    assert_eq!(out.status(), 204);
    assert_eq!(new_cookie(&out, SESSION), "");
    assert_eq!(site.me(&session).await["user"], Value::Null);
    let again = site.send(Method::POST, "/auth/logout", &headers, "").await;
    assert_eq!(again.status(), 401);
}

#[tokio::test]
async fn refuses_replayed_stolen_and_expired_logins() {
    let site = Site::start().await;
    let (state, browser, code) = site.start_login(1, "/").await;
    let cookies = format!("{LOGIN}={browser}");
    let first = site.callback(&state, &code, &cookies).await;
    assert_eq!(header(&first, "location"), "/");
    let replay = site.callback(&state, &code, &cookies).await;
    assert_eq!(header(&replay, "location"), "/?login=failed");
    assert_eq!(
        site.hub.seen.lock().unwrap().len(),
        1,
        "GitHub is not asked twice"
    );

    // An attacker sends a victim their own callback link, or steals a victim's.
    let (state, _, code) = site.start_login(1, "/").await;
    let (_, other_browser, _) = site.start_login(2, "/").await;
    for cookies in ["", &format!("{LOGIN}={other_browser}")] {
        let response = site.callback(&state, &code, cookies).await;
        assert_eq!(header(&response, "location"), "/?login=failed");
        let cookies = response.headers().get_all("set-cookie");
        assert!(
            !cookies
                .iter()
                .any(|c| c.to_str().unwrap().starts_with(SESSION))
        );
    }

    let (state, browser, code) = site.start_login(1, "/").await;
    site.pass(600);
    let cookies = format!("{LOGIN}={browser}");
    let late = site.callback(&state, &code, &cookies).await;
    assert_eq!(header(&late, "location"), "/?login=expired");

    for path in ["", "?state=x", "?code=a", "?state=%ff&code=%00"] {
        let response = site.get(&format!("/auth/callback{path}"), &[]).await;
        assert_eq!(header(&response, "location"), "/?login=failed");
    }
    assert_eq!(site.hub.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn handles_a_misbehaving_github() {
    let site = Site::start().await;
    for code in ["huge", "junk", "down", "unknown"] {
        let (state, browser, _) = site.start_login(1, "/").await;
        let cookies = format!("{LOGIN}={browser}");
        let response = site.callback(&state, code, &cookies).await;
        assert_eq!(header(&response, "location"), "/?login=failed", "{code}");
    }
    let (state, browser, code) = site.start_login(666, "/").await;
    let cookies = format!("{LOGIN}={browser}");
    let response = site.callback(&state, &code, &cookies).await;
    assert_eq!(header(&response, "location"), "/?login=failed", "bad name");

    let (state, browser, _) = site.start_login(1, "/").await;
    let cookies = format!("{LOGIN}={browser}");
    let path = format!("/auth/callback?error=access_denied&state={state}");
    let response = site.get(&path, &[("cookie", &cookies)]).await;
    assert_eq!(header(&response, "location"), "/?login=cancelled");
}

#[tokio::test]
async fn never_redirects_to_another_site() {
    let site = Site::start().await;
    for next in [
        "//evil.example",
        "https://evil.example",
        "/%5Cevil.example",
        "/%0d%0aSet-Cookie:a=b",
        "/missing",
    ] {
        let (state, browser, code) = site.start_login(1, next).await;
        let cookies = format!("{LOGIN}={browser}");
        let response = site.callback(&state, &code, &cookies).await;
        assert_eq!(header(&response, "location"), "/", "{next}");
    }
}

#[tokio::test]
async fn sessions_expire_and_change_at_login() {
    let site = Site::start().await;
    let user = site.sign_in(1).await;
    let (state, browser, code) = site.start_login(1, "/").await;
    let cookies = format!("{LOGIN}={browser}; {SESSION}={}", user.session);
    let response = site.callback(&state, &code, &cookies).await;
    let newer = new_cookie(&response, SESSION);
    assert_ne!(newer, user.session);
    assert_eq!(site.me(&user.session).await["user"], Value::Null);
    site.pass(7 * 86_400 - 60);
    assert_eq!(site.me(&newer).await["user"]["name"], "user-1");
    site.pass(120);
    assert_eq!(site.me(&newer).await["user"], Value::Null);
}

#[tokio::test]
async fn refuses_forged_requests() {
    let site = Site::start().await;
    let (user, other) = (site.sign_in(1).await, site.sign_in(2).await);
    let cookies = format!("{SESSION}={}", user.session);
    let body = json!({"integration": "livekit", "check": "a", "target": "release"}).to_string();
    let json = ("content-type", "application/json");
    let cookie = ("cookie", cookies.as_str());
    let origin = ("origin", ORIGIN);
    let token = ("x-csrf-token", user.csrf.as_str());
    for (headers, status) in [
        (vec![json, origin, token], 401),
        (vec![json, cookie, token], 403),
        (vec![json, cookie, origin], 403),
        (vec![json, cookie, token, ("origin", "null")], 403),
        (
            vec![json, cookie, token, ("origin", "https://evil.example")],
            403,
        ),
        (
            vec![
                json,
                cookie,
                token,
                ("origin", "https://dobara.example.evil.example"),
            ],
            403,
        ),
        (
            vec![json, cookie, token, ("origin", "http://dobara.example")],
            403,
        ),
        (
            vec![
                json,
                cookie,
                token,
                origin,
                ("origin", "https://evil.example"),
            ],
            403,
        ),
        (vec![json, cookie, origin, ("x-csrf-token", "")], 403),
        (
            vec![json, cookie, origin, ("x-csrf-token", &other.csrf)],
            403,
        ),
        (vec![cookie, origin, token], 415),
        (
            vec![cookie, origin, token, ("content-type", "text/plain")],
            415,
        ),
        (vec![json, cookie, origin, token], 201),
    ] {
        let response = site
            .send(Method::POST, "/api/reruns", &headers, body.clone())
            .await;
        assert_eq!(response.status(), status, "{headers:?}");
    }
    let forged = site.send(Method::POST, "/auth/logout", &[cookie], "").await;
    assert_eq!(forged.status(), 403);
    assert_eq!(site.me(&user.session).await["user"]["name"], "user-1");
}

#[tokio::test]
async fn accepts_only_known_tests() {
    let site = Site::start().await;
    let user = site.sign_in(1).await;
    let cookies = format!("{SESSION}={}", user.session);
    let headers = [
        ("cookie", cookies.as_str()),
        ("origin", ORIGIN),
        ("x-csrf-token", &user.csrf),
        ("content-type", "application/json; charset=utf-8"),
    ];
    let test = |integration: &str, extra: &str| {
        format!(r#"{{"integration":{integration},"check":"a","target":"release"{extra}}}"#)
    };
    for (body, status) in [
        (String::new(), 400),
        ("{".into(), 400),
        ("[".repeat(10_000), 400),
        ("\u{0}".into(), 400),
        (test("5", ""), 400),
        (
            test(r#""livekit""#, r#","url":"https://evil.example""#),
            400,
        ),
        (test(r#""livekit""#, r#","check":"b""#), 400),
        (test(r#""../../etc""#, ""), 422),
        (test(r#""livekit' OR 1=1 --""#, ""), 422),
        (test(r#""livekit""#, r#","variant":"x""#), 422),
        ("a".repeat(16 * 1024 + 1), 413),
        (test(r#""livekit""#, r#","variant":null"#), 201),
    ] {
        let response = site
            .send(Method::POST, "/api/reruns", &headers, body.clone())
            .await;
        assert_eq!(response.status(), status, "{:.80}", body);
    }

    let endless = format!(
        "POST /api/reruns HTTP/1.1\r\nHost: x\r\nCookie: {cookies}\r\nOrigin: {ORIGIN}\r\n\
         X-CSRF-Token: {}\r\nContent-Type: application/json\r\n\
         Transfer-Encoding: chunked\r\n\r\n4000\r\n{}\r\n4000\r\n",
        user.csrf,
        "a".repeat(0x4000)
    );
    let answer = site.raw(format!("{endless}aaaa").as_bytes()).await;
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
}

#[tokio::test]
async fn a_rerun_from_request_to_published() {
    let site = Site::start().await;
    let (one, two) = (site.sign_in(1).await, site.sign_in(2).await);
    let (status, job) = site.ask(&one, "a").await;
    assert_eq!((status, &job["status"]), (201, &json!("queued")));
    let id = job["id"].as_str().unwrap().to_owned();
    let path = format!("/api/reruns/{id}");
    let read = async |user: &User| {
        let cookies = format!("{SESSION}={}", user.session);
        let response = site.get(&path, &[("cookie", &cookies)]).await;
        (response.status().as_u16(), json_of(response).await)
    };
    assert_eq!(read(&one).await.1, job);
    assert_eq!(site.get(&path, &[]).await.status(), 401);
    let (status, hidden) = read(&two).await;
    assert_eq!((status, &hidden["error"]), (404, &json!("not_found")));

    let (status, error) = site.ask(&one, "b").await;
    assert_eq!((status, &error["job"]), (409, &json!(id)));
    assert_eq!(site.ask(&two, "a").await.0, 200, "joins the same job");
    assert_eq!(read(&two).await.0, 200, "and may now see it");

    let lease = site.worker("lease", json!({})).await.1["job"].clone();
    assert_eq!((&lease["id"], &lease["attempt"]), (&json!(id), &json!(1)));
    assert_eq!(site.worker("lease", json!({})).await.1["job"], Value::Null);
    let report = async |status: &str, result: Option<Value>| {
        let mut body = json!({"job": id, "lease": lease["lease"], "status": status});
        if let Some(result) = result {
            body["result"] = result;
        }
        let (code, answer) = site.worker("results", body).await;
        (code, answer["status"].as_str().unwrap_or("").to_owned())
    };
    let entry = json!({
        "integration": "livekit", "check": "a", "variant": null, "target": "release",
        "state": "broken", "summary": "<b>text</b>", "basis": "recorded", "runs": 3,
        "upstream": [], "timeline": [{"ms": 5, "who": "sarvam", "text": "closes", "kind": "bad"}],
    });
    assert_eq!(report("published", None).await, (409, "leased".into()));
    assert_eq!(report("running", None).await, (200, "running".into()));
    assert_eq!(report("done", None).await.0, 400);
    assert_eq!(report("done", Some(json!({"state": "works"}))).await.0, 422);
    assert_eq!(
        report("done", Some(entry.clone())).await,
        (200, "reported".into())
    );
    let done = read(&one).await.1;
    assert_eq!(
        (&done["result"], &done["poll_after"]),
        (&entry, &Value::Null)
    );
    assert_eq!(report("done", Some(entry)).await, (409, "reported".into()));
    assert_eq!(report("published", None).await, (200, "published".into()));

    let cookies = format!("{SESSION}={}", one.session);
    let mine = json_of(site.get("/api/reruns", &[("cookie", &cookies)]).await).await;
    assert_eq!(mine["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(mine["jobs"][0]["status"], "published");
    assert!(mine["jobs"][0].get("result").is_none());
    assert_eq!(site.me(&one.session).await["user"]["left"], 4);
}

#[tokio::test]
async fn lost_leases_go_to_the_next_worker() {
    let site = Site::start().await;
    let user = site.sign_in(1).await;
    site.ask(&user, "a").await;
    let first = site.worker("lease", json!({})).await.1["job"].clone();
    site.pass(301);
    let second = site.worker("lease", json!({})).await.1["job"].clone();
    assert_eq!(
        (&second["id"], &second["attempt"]),
        (&first["id"], &json!(2))
    );
    let late = json!({"job": first["id"], "lease": first["lease"], "status": "running"});
    let (status, error) = site.worker("results", late).await;
    assert_eq!((status, &error["error"]), (409, &json!("lease_lost")));
}

#[tokio::test]
async fn worker_routes_need_the_token() {
    let site = Site::start().await;
    let hash = secrets::hex(&secrets::hash(WORKER));
    for value in [
        "",
        "Bearer ",
        "Bearer wrong",
        "worker-token",
        &format!("Basic {WORKER}"),
        &format!("Bearer {hash}"),
    ] {
        let headers = [("authorization", value)];
        let lease = site
            .send(Method::POST, "/api/worker/lease", &headers, "")
            .await;
        assert_eq!(lease.status(), 401, "{value}");
    }
    let user = site.sign_in(1).await;
    let cookies = format!("{SESSION}={}", user.session);
    let headers = [("cookie", cookies.as_str())];
    let lease = site
        .send(Method::POST, "/api/worker/lease", &headers, "")
        .await;
    assert_eq!(lease.status(), 401, "a signed-in user is not a worker");
    let huge = json!({"job": "a".repeat(300_000)});
    assert_eq!(site.worker("results", huge).await.0, 413);
}

#[tokio::test]
async fn reads_only_without_login() {
    let site = Site::with(|config| {
        config.github = None;
        config.worker_token_sha256 = None;
    })
    .await;
    assert_eq!(site.get("/", &[]).await.status(), 200);
    let me = json_of(site.get("/api/me", &[]).await).await;
    assert_eq!(
        (&me["login"], &me["reruns"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(site.get("/auth/login", &[]).await.status(), 503);
    assert_eq!(site.get("/auth/callback", &[]).await.status(), 503);
    let ask = site.send(Method::POST, "/api/reruns", &[], "{}").await;
    assert_eq!(ask.status(), 401);
    assert_eq!(site.worker("lease", json!({})).await.0, 404);
}

#[tokio::test]
async fn limits_each_address_and_ignores_forged_ones() {
    let site = Site::start().await;
    let login = async |site: &Site, forwarded: &str| {
        let headers = [("x-forwarded-for", forwarded)];
        site.get("/auth/login", &headers).await.status().as_u16()
    };
    for _ in 0..20 {
        assert_eq!(login(&site, "203.0.113.1").await, 303);
    }
    let headers = [("x-forwarded-for", "203.0.113.1")];
    let refused = site.get("/auth/login", &headers).await;
    assert_eq!(refused.status(), 429);
    assert!(!header(&refused, "retry-after").is_empty());
    assert_eq!(login(&site, "9.9.9.9, 203.0.113.1").await, 429, "forged");
    assert_eq!(login(&site, "203.0.113.2").await, 303);

    let direct = Site::with(|config| config.trusted_proxies.clear()).await;
    for n in 0..20 {
        assert_eq!(login(&direct, &format!("203.0.113.{n}")).await, 303);
    }
    assert_eq!(login(&direct, "203.0.113.99").await, 429);
}

#[tokio::test]
async fn one_address_cannot_use_up_the_egress() {
    let site = Site::start().await;
    let heavy = "203.0.113.1".parse().unwrap();
    let headers = [("x-forwarded-for", "203.0.113.1")];
    assert_eq!(site.get("/", &headers).await.status(), 200);
    site.app
        .limits
        .bytes
        .charge(heavy, 30_000_000, std::time::Instant::now());
    let refused = site.get("/", &headers).await;
    assert_eq!(refused.status(), 429);
    assert!(!header(&refused, "retry-after").is_empty());
    let other = [("x-forwarded-for", "203.0.113.2")];
    assert_eq!(site.get("/", &other).await.status(), 200);
}

#[tokio::test]
async fn egress_closes_the_site_in_steps() {
    let site = Site::with(|config| config.egress_limit = 1000).await;
    let (user, other) = (site.sign_in(1).await, site.sign_in(2).await);
    let (counter, boot) = (site.folder.join("tx"), site.folder.join("boot"));
    std::fs::write(&boot, "one").unwrap();
    let sent = async |bytes: u64| {
        std::fs::write(&counter, bytes.to_string()).unwrap();
        let meter = Meter {
            counter: counter.clone(),
            boot: boot.clone(),
        };
        // The first reading happens at once; the next would come seconds later.
        let watching = watch_egress(&site.app, Some(meter));
        let _ = tokio::time::timeout(Duration::from_millis(300), watching).await;
    };
    sent(0).await;
    assert_eq!(site.app.egress(), Egress::Normal);
    sent(700).await;
    let me = site.me(&user.session).await;
    assert_eq!(
        (&me["mode"], &me["reruns"]),
        (&json!("saving"), &json!(true))
    );
    let (status, job) = site.ask(&user, "a").await;
    assert_eq!((status, &job["poll_after"]), (201, &json!(60)));

    sent(850).await;
    assert_eq!(site.ask(&other, "b").await.0, 503);
    assert_eq!(site.get("/", &[]).await.status(), 200);
    let lease = site.worker("lease", json!({})).await.1["job"].clone();
    assert_eq!(lease["id"], job["id"]);

    sent(950).await;
    let page = site.get("/", &[]).await;
    assert_eq!(page.status(), 503);
    let page = String::from_utf8(page.bytes().await.unwrap().to_vec()).unwrap();
    assert!(page.contains("href=\"https://mirror.example/?a=1&amp;b=&quot;2\""));
    assert!(page.len() < 500);
    let me = site.get("/api/me", &[]).await;
    assert_eq!(json_of(me).await["error"], "closed");
    let running = json!({"job": lease["id"], "lease": lease["lease"], "status": "running"});
    assert_eq!(
        site.worker("results", running).await.0,
        200,
        "a run is not lost"
    );

    site.pass(32 * 86_400);
    sent(951).await;
    assert_eq!(
        site.get("/", &[]).await.status(),
        200,
        "a new month opens it"
    );
}

#[tokio::test]
async fn reloads_or_keeps_the_old_site() {
    let site = Site::start().await;
    std::fs::write(site.folder.join("dist/new.html"), "new").unwrap();
    assert_eq!(site.get("/new", &[]).await.status(), 404);
    site.app.reload().unwrap();
    assert_eq!(site.get("/new", &[]).await.status(), 200);
    std::fs::write(site.folder.join("latest.json"), "{").unwrap();
    assert!(site.app.reload().is_err());
    assert_eq!(site.get("/new", &[]).await.status(), 200);
}

#[tokio::test]
async fn slow_clients_are_dropped() {
    let site = Site::start().await;
    let mut idle = TcpStream::connect(site.address).await.unwrap();
    idle.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
    let mut kept = TcpStream::connect(site.address).await.unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
    kept.write_all(request).await.unwrap();
    for stream in [&mut idle, &mut kept] {
        let mut answer = Vec::new();
        let closed = stream.read_to_end(&mut answer);
        let closed = tokio::time::timeout(Duration::from_secs(20), closed).await;
        assert!(closed.is_ok(), "still open");
    }
}

#[tokio::test]
async fn data_survives_a_restart() {
    let site = Site::start().await;
    let user = site.sign_in(1).await;
    let (_, job) = site.ask(&user, "a").await;
    let database = site.folder.join("web.sqlite");
    let after = Site::with(|config| config.database = database).await;
    assert_eq!(after.me(&user.session).await["user"]["left"], 4);
    let lease = after.worker("lease", json!({})).await.1["job"].clone();
    assert_eq!(lease["id"], job["id"]);
}
