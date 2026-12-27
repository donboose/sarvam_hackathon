//! Signing in with GitHub, and signing out.
//!
//! The login cookie doubles as the PKCE verifier. The database keeps only its hash, which is the
//! PKCE challenge, so a login can be finished only by the browser that started it.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use axum::body::Body;
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;
use url::form_urlencoded;

use crate::access::{Allowed, LOGIN_COOKIE, SESSION_COOKIE, SignedInWrite, SigningIn, cookie};
use crate::accounts::{self, LOGIN_SECONDS, Returned, SESSION_SECONDS, User};
use crate::config::Github;
use crate::reject::Reject;
use crate::secrets;
use crate::server::App;

const MAX_GITHUB_ANSWER: usize = 64 * 1024;

pub async fn login(app: Arc<App>, request: Allowed<SigningIn>) -> Result<Response, Reject> {
    let github = app.config.github.as_ref().ok_or(Reject::LoginUnavailable)?;
    let (state, verifier) = (secrets::random_token(), secrets::random_token());
    let challenge = secrets::hash(&verifier);
    let site = app.site();
    let next = query(&request, "next")
        .and_then(|next| Some(site.files.page(&next)?.to_owned()))
        .unwrap_or_else(|| "/".into());
    let (now, id) = (app.now(), secrets::hash(&state));
    app.store
        .run(move |tx| accounts::start_login(tx, now, &id, &challenge, &next))
        .await?;

    let mut url = Url::parse(&format!("{}/login/oauth/authorize", github.web))
        .map_err(|_| Reject::Internal)?;
    url.query_pairs_mut()
        .append_pair("client_id", &github.client_id)
        .append_pair("redirect_uri", &redirect_uri(&app))
        .append_pair("state", &state)
        .append_pair("code_challenge", &BASE64_URL_SAFE_NO_PAD.encode(challenge))
        .append_pair("code_challenge_method", "S256");
    redirect(
        url.as_str(),
        &[set_cookie(LOGIN_COOKIE, &verifier, LOGIN_SECONDS)],
    )
}

pub async fn callback(app: Arc<App>, request: Allowed<SigningIn>) -> Result<Response, Reject> {
    let (Some(github), Some(http)) = (&app.config.github, &app.http) else {
        return Err(Reject::LoginUnavailable);
    };
    let forget = set_cookie(LOGIN_COOKIE, "", 0);
    let failed = |why: &str| redirect(&format!("/?login={why}"), std::slice::from_ref(&forget));
    let Some(state) = query(&request, "state").filter(|state| state.len() == 64) else {
        return failed("failed");
    };
    let headers = &request.parts().headers;
    let verifier = cookie(headers, LOGIN_COOKIE);
    let challenge = verifier.map(secrets::hash);
    let (now, id) = (app.now(), secrets::hash(&state));
    let returned = app
        .store
        .run(move |tx| accounts::return_login(tx, now, &id, challenge.as_ref()))
        .await?;
    let next = match returned {
        Returned::Continue { next } => next,
        Returned::Expired => return failed("expired"),
        Returned::Refused => return failed("failed"),
    };

    let user = match (query(&request, "code"), verifier) {
        (Some(code), Some(verifier)) => match app.github_slots.try_acquire() {
            Ok(_slot) => ask_github(http, github, &redirect_uri(&app), &code, verifier).await,
            Err(_) => Err(anyhow::anyhow!("too many logins at once")),
        },
        (_, _) => Err(anyhow::anyhow!("no code")),
    };
    let user = match user {
        Ok(user) => user,
        Err(error) => {
            app.store
                .run(move |tx| accounts::fail_login(tx, &id))
                .await?;
            let cancelled = query(&request, "error").as_deref() == Some("access_denied");
            if !cancelled {
                eprintln!("login failed: {error}");
            }
            return failed(if cancelled { "cancelled" } else { "failed" });
        }
    };

    let session = secrets::random_token();
    let (now, new) = (app.now(), secrets::hash(&session));
    let previous = cookie(headers, SESSION_COOKIE).map(secrets::hash);
    app.store
        .run(move |tx| accounts::finish_login(tx, now, &id, &user, &new, previous.as_ref()))
        .await?;
    redirect(
        &next,
        &[
            set_cookie(SESSION_COOKIE, &session, SESSION_SECONDS),
            forget.clone(),
        ],
    )
}

pub async fn logout(app: Arc<App>, request: Allowed<SignedInWrite>) -> Result<Response, Reject> {
    let id = secrets::hash(&request.who().session);
    app.store.run(move |tx| accounts::sign_out(tx, &id)).await?;
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    add_cookies(&mut response, &[set_cookie(SESSION_COOKIE, "", 0)])?;
    Ok(response)
}

pub fn client(github: &Github) -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("dobara")
        .https_only(github.web.starts_with("https:"))
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(5))
        .build()?)
}

/// Exchanges the code for a token, reads who it belongs to, and drops the token.
async fn ask_github(
    http: &reqwest::Client,
    github: &Github,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> anyhow::Result<User> {
    #[derive(Deserialize)]
    struct Token {
        access_token: String,
    }
    #[derive(Deserialize)]
    struct Profile {
        id: i64,
        login: String,
    }
    let form = form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &github.client_id)
        .append_pair("client_secret", &github.client_secret)
        .append_pair("code", code)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_verifier", verifier)
        .finish();
    let request = http
        .post(format!("{}/login/oauth/access_token", github.web))
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form);
    let token: Token = answer(request).await.context("getting a token")?;

    let mut bearer = HeaderValue::try_from(format!("Bearer {}", token.access_token))?;
    bearer.set_sensitive(true);
    let request = http
        .get(format!("{}/user", github.api))
        .header(ACCEPT, "application/vnd.github+json")
        .header(AUTHORIZATION, bearer);
    let profile: Profile = answer(request).await.context("reading the user")?;
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_');
    ensure!(
        profile.id > 0
            && (1..=64).contains(&profile.login.len())
            && profile.login.bytes().all(plain),
        "unexpected user"
    );
    Ok(User {
        id: profile.id,
        name: profile.login,
    })
}

/// Errors never include the answer, which may hold a token.
async fn answer<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> anyhow::Result<T> {
    let mut response = request.send().await.map_err(reqwest::Error::without_url)?;
    ensure!(response.status().is_success(), "HTTP {}", response.status());
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            body.len() + chunk.len() <= MAX_GITHUB_ANSWER,
            "answer too large"
        );
        body.extend_from_slice(&chunk);
    }
    match serde_json::from_slice(&body) {
        Ok(value) => Ok(value),
        Err(_) => bail!("unexpected answer"),
    }
}

fn redirect_uri(app: &App) -> String {
    format!("{}/auth/callback", app.config.origin)
}

fn query(request: &Allowed<SigningIn>, name: &str) -> Option<String> {
    let query = request.parts().uri.query()?;
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty() && value.len() <= 512)
}

fn set_cookie(name: &str, value: &str, seconds: i64) -> String {
    format!("{name}={value}; Path=/; Max-Age={seconds}; Secure; HttpOnly; SameSite=Lax")
}

fn add_cookies(response: &mut Response, cookies: &[String]) -> Result<(), Reject> {
    for cookie in cookies {
        let value = HeaderValue::from_str(cookie).map_err(|_| Reject::Internal)?;
        response.headers_mut().append(SET_COOKIE, value);
    }
    Ok(())
}

fn redirect(to: &str, cookies: &[String]) -> Result<Response, Reject> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    let location = HeaderValue::from_str(to).map_err(|_| Reject::Internal)?;
    response.headers_mut().insert(LOCATION, location);
    add_cookies(&mut response, cookies)?;
    Ok(response)
}
