//! What changes when the page is on the internet instead of on the person's own computer.
//!
//! Everybody can look at the results and the recorded investigations. Only people with the access
//! code can ask the agents, listen and speak, and only until the budget is used up.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::http::{HeaderMap, header};
use dobara_web::secrets;
use serde_json::Value;

const COOKIE: &str = "__Host-dobara";
/// Below this, a new round could not do anything useful.
const TOO_LITTLE: f64 = 3.0;

pub struct Public {
    /// Like `dobara.example.com`.
    pub host: String,
    /// Who each code was given to, and what a browser with that code sends back. The second is made
    /// from the code, but does not reveal it.
    passes: Vec<(String, String)>,
    total: f64,
    /// What speaking and listening has cost, kept across restarts.
    voice: Mutex<f64>,
    file: PathBuf,
}

impl Public {
    /// `codes` is one access code, or several with the name of the people who got them, like
    /// `team:first-code,judges:second-code`.
    pub fn new(host: String, codes: &str, total: f64, out: &Path) -> Self {
        let file = out.join("voice-rupees");
        let old = std::fs::read_to_string(&file).ok();
        Self {
            host,
            passes: named(codes)
                .map(|(name, code)| (name.to_owned(), pass(code)))
                .collect(),
            total,
            voice: Mutex::new(old.and_then(|old| old.trim().parse().ok()).unwrap_or(0.0)),
            file,
        }
    }

    /// Whose code this is, and the cookie for them.
    pub fn enter(&self, code: &str) -> Option<(&str, String)> {
        let pass = pass(code.trim());
        let cookie =
            format!("{COOKIE}={pass}; Path=/; Max-Age=2592000; Secure; HttpOnly; SameSite=Strict");
        Some((self.whose(&pass)?, cookie))
    }

    fn whose(&self, sent: &str) -> Option<&str> {
        let same = |pass: &str| secrets::same(sent.as_bytes(), pass.as_bytes());
        let (name, _) = self.passes.iter().find(|(_, pass)| same(pass))?;
        Some(name)
    }

    /// Whose code the browser has.
    pub fn who(&self, headers: &HeaderMap) -> Option<&str> {
        let cookies = headers.get_all(header::COOKIE).iter();
        let cookies = cookies.filter_map(|value| value.to_str().ok());
        let mut cookies = cookies.flat_map(|value| value.split(';'));
        cookies.find_map(|cookie| {
            let (name, sent) = cookie.trim().split_once('=')?;
            (name == COOKIE).then(|| self.whose(sent))?
        })
    }

    /// What is left for new work. Runs are counted from their recordings, so a restart forgets nothing.
    pub fn left(&self, out: &Path) -> Option<f64> {
        let mut spent = *self.voice.lock().unwrap();
        for entry in std::fs::read_dir(out).ok()?.flatten() {
            if entry.path().extension().is_some_and(|end| end == "jsonl") {
                spent += cost(&std::fs::read_to_string(entry.path()).ok()?);
            }
        }
        Some(self.total - spent).filter(|left| *left >= TOO_LITTLE)
    }

    pub fn spend_on_voice(&self, rupees: f64) {
        let mut voice = self.voice.lock().unwrap();
        *voice += rupees;
        if let Err(error) = std::fs::write(&self.file, voice.to_string()) {
            eprintln!("could not note down the cost of speech: {error}");
        }
    }
}

/// The access codes with the names of their owners.
pub fn named(codes: &str) -> impl Iterator<Item = (&str, &str)> {
    codes.split(',').map(|one| {
        one.trim()
            .split_once(':')
            .unwrap_or(("visitor", one.trim()))
    })
}

fn pass(code: &str) -> String {
    secrets::hex(&secrets::hash(&format!("dobara pass {code}")))
}

/// The money in a recording: the total at its last end, and whatever was spent after that.
fn cost(recording: &str) -> f64 {
    let mut sum = 0.0;
    for line in recording.lines() {
        if line.contains(r#""type":"cost""#) || line.contains(r#""type":"end""#) {
            let event: Value = serde_json::from_str(line).unwrap_or_default();
            let rupees = event["rupees"].as_f64();
            sum = if event["type"] == "end" {
                rupees.unwrap_or(sum)
            } else {
                sum + rupees.unwrap_or(0.0)
            };
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_code_opens() {
        let folder = std::env::temp_dir().join(format!("dobara-{}", crate::managed::new_id()));
        std::fs::create_dir(&folder).unwrap();
        let public = Public::new("x.example".into(), "right", 10.0, &folder);
        assert!(public.enter("wrong").is_none() && public.enter("").is_none());
        let (_, cookie) = public.enter(" right ").unwrap();
        let mut headers = HeaderMap::new();
        assert_eq!(public.who(&headers), None);
        headers.insert(
            header::COOKIE,
            format!("a=b; {}", cookie.split(';').next().unwrap())
                .parse()
                .unwrap(),
        );
        assert_eq!(public.who(&headers), Some("visitor"));
        headers.insert(header::COOKIE, format!("{COOKIE}=right").parse().unwrap());
        assert_eq!(public.who(&headers), None);

        assert_eq!(public.left(&folder), Some(10.0));
        let run = "{\"type\":\"cost\",\"rupees\":9}\n{\"type\":\"end\",\"rupees\":2.5}\n{\"type\":\"cost\",\"rupees\":1.5}\n";
        std::fs::write(folder.join("a.jsonl"), run).unwrap();
        assert_eq!(public.left(&folder), Some(6.0));
        public.spend_on_voice(4.0);
        assert_eq!(public.left(&folder), None);
        // Also after a restart.
        assert_eq!(
            Public::new("x".into(), "right", 10.0, &folder).left(&folder),
            None
        );
        std::fs::remove_dir_all(folder).unwrap();
    }
}
