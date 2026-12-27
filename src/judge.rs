//! Decides each result from what the app saw and what the fake Sarvam server recorded.

use dobara_fake::{Drop, Failure, Scenario};
use serde_json::{Value, json};

use crate::results::State;

/// Sent as Sarvam's error, so it can be recognised in whatever the app is shown.
pub const ERROR_TEXT: &str = "Dobara test error: your request was refused";
const LANGUAGE_SCORE: f64 = 0.42;
/// Audio already on its way when someone interrupts.
const IN_FLIGHT_MS: u64 = 200;

pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub question: &'static str,
    pub why: &'static str,
    /// Whether the behaviour it relies on was recorded from Sarvam or only documented.
    pub basis: &'static str,
}

pub const CHECKS: [Check; 8] = [
    Check {
        id: "reconnect",
        title: "Reconnects",
        question: "Does it carry on after the connection drops?",
        why: "Sarvam closes long sessions, and networks fail. Without a new connection, the rest of the call is lost.",
        basis: "docs",
    },
    Check {
        id: "errors",
        title: "Shows errors",
        question: "Does the app see Sarvam's error message?",
        why: "Sarvam explains what is wrong with a request. If that text is lost, the developer has to guess.",
        basis: "recorded",
    },
    Check {
        id: "defaults",
        title: "Works by default",
        question: "Does it work if you don't choose a model?",
        why: "Sarvam retires old models. A default that still names one fails on the first request.",
        basis: "recorded",
    },
    Check {
        id: "models",
        title: "Current chat models",
        question: "Can it use Sarvam's current chat models?",
        why: "Each model has its own address and reasoning settings. Out-of-date rules make requests fail.",
        basis: "recorded",
    },
    Check {
        id: "odia",
        title: "Odia",
        question: "Does Odia work on every API?",
        why: "Some Sarvam APIs call Odia od-IN and others or-IN. Sending the wrong one is refused.",
        basis: "recorded",
    },
    Check {
        id: "keyterms",
        title: "Key terms",
        question: "Can you list names and terms to listen for?",
        why: "Key terms help Sarvam recognise names, places and products.",
        basis: "recorded",
    },
    Check {
        id: "interruption",
        title: "Interruptions",
        question: "Does it stop talking when interrupted?",
        why: "Old audio that keeps playing talks over the person who interrupted.",
        basis: "docs",
    },
    Check {
        id: "confidence",
        title: "Honest confidence",
        question: "Is the confidence score a real one?",
        why: "Sarvam sends no confidence score for transcripts, so any number shown comes from somewhere else.",
        basis: "recorded",
    },
];

pub struct Run<'a> {
    pub check: &'a str,
    pub variant: Option<&'a str>,
    /// A thin client, which should report a dropped connection rather than hide it.
    pub client_library: bool,
    /// Its voice session is what reconnects, and is tested separately.
    pub session_reconnects: bool,
    /// Sarvam's test error appears in the integration's log.
    pub logged: bool,
    /// What the app saw, in the adapter's event format.
    pub app: &'a [Value],
    /// What the fake server recorded.
    pub sarvam: &'a [Value],
}

#[derive(Debug, PartialEq)]
pub struct Verdict {
    pub state: State,
    pub summary: String,
}

fn verdict(state: State, summary: impl Into<String>) -> Verdict {
    Verdict {
        state,
        summary: summary.into(),
    }
}

/// `realtime-session` tests the realtime socket through a whole voice session.
fn socket(variant: Option<&str>) -> &str {
    let variant = variant.unwrap_or("legacy");
    variant.strip_suffix("-session").unwrap_or(variant)
}

pub fn scenario(check: &str, variant: Option<&str>) -> Scenario {
    let mut scenario = Scenario::default();
    match check {
        "reconnect" => {
            let speaking = socket(variant) == "tts";
            scenario.drop = Some(Drop {
                socket: socket(variant).to_owned(),
                after_ms: speaking.then_some(300),
                after_finals: (!speaking).then_some(1),
                code: Some(1011),
                reason: "Internal server error".to_owned(),
                times: 1,
            });
        }
        "errors" => {
            scenario.error = Some(Failure {
                on: socket(variant).to_owned(),
                message: ERROR_TEXT.to_owned(),
            });
        }
        "confidence" => scenario.confidence = Some("language".to_owned()),
        _ => {}
    }
    scenario
}

pub fn language(check: &str) -> &'static str {
    match check {
        "confidence" => "auto",
        "odia" => "od-IN",
        _ => "hi-IN",
    }
}

fn events<'a>(app: &'a [Value], name: &'a str) -> impl Iterator<Item = &'a Value> {
    app.iter().filter(move |event| event["event"] == name)
}

fn ms(event: &Value) -> u64 {
    event["ms"].as_u64().unwrap_or(0)
}

fn first_error(app: &[Value]) -> String {
    let message = events(app, "error").find_map(|event| event["message"].as_str());
    let text = message.unwrap_or("nothing was returned and no error was shown");
    let short: String = text.chars().take(200).collect();
    if short.len() < text.len() {
        short + "…"
    } else {
        short
    }
}

impl Run<'_> {
    pub fn judge(&self) -> Verdict {
        if let Some(event) = events(self.app, "unsupported").next() {
            let reason = event["reason"].as_str().unwrap_or("Not offered.");
            let state = match self.check {
                "keyterms" => State::Missing,
                _ => State::Na,
            };
            return verdict(state, reason);
        }
        if events(self.app, "done").next().is_none() {
            return verdict(State::Untested, "The test did not finish.");
        }
        match self.check {
            "reconnect" => self.reconnect(),
            "errors" => self.errors(),
            "defaults" => self.defaults(),
            "models" => self.models(),
            "odia" => self.odia(),
            "keyterms" => self.keyterms(),
            "interruption" => self.interruption(),
            "confidence" => self.confidence(),
            other => verdict(State::Untested, format!("Unknown check {other}.")),
        }
    }

    fn requests(&self) -> impl Iterator<Item = &Value> {
        self.sarvam
            .iter()
            .filter(|event| event["kind"] == "request" || event["kind"] == "open")
    }

    fn reconnect(&self) -> Verdict {
        let drop = self
            .sarvam
            .iter()
            .find(|event| event["kind"] == "close" && event["detail"]["by"] == "sarvam");
        let Some(drop) = drop.map(ms) else {
            return verdict(State::Untested, "The connection was never dropped.");
        };
        let reopened = self
            .sarvam
            .iter()
            .any(|event| event["kind"] == "open" && ms(event) >= drop);
        let speaking = socket(self.variant) == "tts";
        let heard = if speaking {
            events(self.app, "audio").any(|event| ms(event) > drop + IN_FLIGHT_MS)
        } else {
            events(self.app, "transcript")
                .any(|event| ms(event) > drop + 1000 && event["final"] != false)
        };
        let told = self.app.iter().any(|event| {
            ms(event) + 100 >= drop && (event["event"] == "error" || event["event"] == "closed")
        });
        if reopened && heard {
            verdict(
                State::Works,
                if speaking {
                    "Opens a new connection for the next reply."
                } else {
                    "Opened a new connection and kept transcribing."
                },
            )
        } else if reopened {
            verdict(
                State::Broken,
                "Opened a new connection, but nothing more was heard.",
            )
        } else if self.client_library && told {
            verdict(
                State::Works,
                "Reports the drop, so your app can open a new connection.",
            )
        } else if self.session_reconnects && told {
            verdict(
                State::Differs,
                "Used alone, a stream ends with a clear error. The voice session is what reconnects.",
            )
        } else if told {
            verdict(
                State::Broken,
                "Did not reconnect. The app saw the connection end, and later speech was lost.",
            )
        } else {
            verdict(
                State::Broken,
                "Did not reconnect and told the app nothing. Later speech was lost.",
            )
        }
    }

    fn errors(&self) -> Verdict {
        // Never blame an integration for an error Sarvam didn't send.
        let sent = self.sarvam.iter().any(|event| {
            let kind = &event["kind"];
            (kind == "sent" || kind == "refused") && event.to_string().contains(ERROR_TEXT)
        });
        if !sent {
            return verdict(State::Untested, "The planned error was never sent.");
        }
        let shown = events(self.app, "error")
            .filter_map(|event| event["message"].as_str())
            .any(|message| message.contains(ERROR_TEXT));
        if shown {
            verdict(State::Works, "The app sees Sarvam's message.")
        } else if events(self.app, "error").next().is_some() {
            let shown = first_error(self.app);
            verdict(
                State::Broken,
                format!("Sarvam's message is lost. The app sees: {shown}"),
            )
        } else if self.logged {
            verdict(
                State::Differs,
                "Writes Sarvam's message to the log, but doesn't pass it to the app's code.",
            )
        } else {
            verdict(State::Broken, "The app is told nothing about the error.")
        }
    }

    fn model_sent(&self) -> Option<String> {
        self.requests().find_map(|event| {
            let detail = &event["detail"];
            ["query", "form", "body"]
                .iter()
                .find_map(|part| detail[part]["model"].as_str())
                .map(str::to_owned)
        })
    }

    fn answered(&self) -> bool {
        self.app.iter().any(|event| match event["event"].as_str() {
            Some("transcript" | "reply") => event["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty()),
            Some("audio") => event["bytes"].as_u64().unwrap_or(0) > 0,
            _ => false,
        })
    }

    fn defaults(&self) -> Verdict {
        if self.requests().next().is_none() {
            return verdict(
                State::Untested,
                format!(
                    "No request was sent. The app sees: {}",
                    first_error(self.app)
                ),
            );
        }
        let model = match self.model_sent() {
            Some(model) => format!("The default model is {model}."),
            None => "It leaves the choice of model to Sarvam.".to_owned(),
        };
        if self.answered() {
            verdict(State::Works, model)
        } else {
            verdict(
                State::Broken,
                format!("{model} The app sees: {}", first_error(self.app)),
            )
        }
    }

    fn models(&self) -> Verdict {
        let Some(model) = self.variant else {
            return verdict(State::Untested, "No model was named.");
        };
        let sent = self.requests().any(|event| {
            event["detail"]["body"]["model"]
                .as_str()
                .is_some_and(|sent| sent == model)
        });
        if self.answered() && sent {
            verdict(State::Works, "Accepted, and Sarvam answered.")
        } else if sent {
            verdict(
                State::Broken,
                format!(
                    "Sarvam refuses the request. The app sees: {}",
                    first_error(self.app)
                ),
            )
        } else {
            verdict(
                State::Missing,
                format!(
                    "Refused before it reached Sarvam: {}",
                    first_error(self.app)
                ),
            )
        }
    }

    fn odia(&self) -> Verdict {
        let accepted = if socket(self.variant) == "realtime" {
            "or-IN"
        } else {
            "od-IN"
        };
        let sent = self
            .sarvam
            .iter()
            .find_map(|event| {
                let detail = &event["detail"];
                [
                    &detail["query"],
                    &detail["form"],
                    &detail["body"],
                    &detail["message"]["data"],
                ]
                .into_iter()
                .find_map(|part| {
                    ["language-code", "language_code", "target_language_code"]
                        .iter()
                        .find_map(|name| part[name].as_str())
                })
            })
            .map(str::to_owned);
        match sent {
            Some(code) if code == accepted && self.answered() => verdict(
                State::Works,
                format!("Sends {accepted}, which this API accepts."),
            ),
            Some(code) if code == accepted => verdict(
                State::Untested,
                format!(
                    "Sent {accepted}, but nothing came back: {}",
                    first_error(self.app)
                ),
            ),
            Some(code) => verdict(
                State::Broken,
                format!("Sends {code}, but this API only accepts {accepted}."),
            ),
            None if self.answered() => verdict(
                State::Na,
                "It doesn't let you choose a language. Sarvam detects it.",
            ),
            None => verdict(
                State::Broken,
                format!(
                    "Odia never reached Sarvam. The app sees: {}",
                    first_error(self.app)
                ),
            ),
        }
    }

    fn keyterms(&self) -> Verdict {
        let sent = self.requests().find_map(|event| {
            let detail = &event["detail"];
            ["query", "form"]
                .iter()
                .map(|part| &detail[part]["keyterms"])
                .find(|terms| !terms.is_null())
        });
        let Some(sent) = sent else {
            return verdict(State::Missing, "The terms never reach Sarvam.");
        };
        let terms = sent
            .as_str()
            .and_then(|text| serde_json::from_str::<Vec<String>>(text).ok());
        match terms {
            Some(terms) if terms == ["Vikas", "Sarvam"] => {
                verdict(State::Works, "The terms reach Sarvam in the right format.")
            }
            _ => verdict(
                State::Broken,
                format!("Sarvam refuses the format it sends: {sent}"),
            ),
        }
    }

    fn interruption(&self) -> Verdict {
        let Some(at) = events(self.app, "interrupted").next().map(ms) else {
            return verdict(State::Untested, "The interruption never happened.");
        };
        let peak = |event: &Value| event["peak"].as_u64().unwrap_or(0);
        let Some(old) = events(self.app, "audio")
            .find(|event| ms(event) <= at && peak(event) > 0)
            .map(peak)
        else {
            return verdict(
                State::Untested,
                "Nothing was playing when it was interrupted.",
            );
        };
        let late: Vec<_> = events(self.app, "audio")
            .filter(|event| ms(event) > at + IN_FLIGHT_MS && peak(event) == old)
            .collect();
        match late.last() {
            Some(last) => verdict(
                State::Broken,
                format!(
                    "Old audio still reached the app {} ms after the interruption.",
                    ms(last) - at
                ),
            ),
            None => verdict(State::Works, "No old audio after the interruption."),
        }
    }

    fn confidence(&self) -> Verdict {
        let Some(event) = events(self.app, "transcript").find(|event| event["final"] != false)
        else {
            return verdict(
                State::Untested,
                format!("No transcript arrived: {}", first_error(self.app)),
            );
        };
        match event["confidence"].as_f64() {
            None => verdict(
                State::Works,
                "Shows no confidence score, so nothing is made up.",
            ),
            Some(score) if (score - LANGUAGE_SCORE).abs() < 0.001 => verdict(
                State::Differs,
                "Shows Sarvam's language score as transcript confidence. The language score says how sure Sarvam is of the language, not the words.",
            ),
            Some(score) => verdict(
                State::Differs,
                format!("Reports {score:.1}, although Sarvam sends no confidence score."),
            ),
        }
    }
}

/// Describes checks for the report.
pub fn described() -> Vec<Value> {
    CHECKS
        .iter()
        .map(|check| {
            json!({
                "id": check.id, "title": check.title, "question": check.question, "why": check.why,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judge(check: &str, variant: Option<&str>, app: &[Value], sarvam: &[Value]) -> Verdict {
        let run = Run {
            check,
            variant,
            client_library: false,
            session_reconnects: false,
            logged: false,
            app,
            sarvam,
        };
        run.judge()
    }

    fn done() -> Value {
        json!({"ms": 9000, "event": "done"})
    }

    fn dropped() -> [Value; 2] {
        [
            json!({"ms": 10, "kind": "open", "on": "legacy", "detail": {"query": {}}}),
            json!({"ms": 3000, "kind": "close", "on": "legacy", "detail": {"by": "sarvam"}}),
        ]
    }

    #[test]
    fn unfinished_runs_are_never_red_or_green() {
        let verdict = judge("reconnect", None, &[], &dropped());
        assert_eq!(verdict.state, State::Untested);
    }

    #[test]
    fn reconnecting_needs_a_connection_and_a_later_transcript() {
        let [open, close] = dropped();
        let again = json!({"ms": 3500, "kind": "open", "on": "legacy", "detail": {"query": {}}});
        let text = json!({"ms": 6000, "event": "transcript", "text": "hi", "final": true});
        let sarvam = [open, close, again];
        let works = judge("reconnect", None, &[text.clone(), done()], &sarvam);
        assert_eq!(works.state, State::Works);
        let silent = judge("reconnect", None, &[done()], &sarvam);
        assert_eq!(silent.state, State::Broken);
        let lost = judge("reconnect", None, &[done()], &sarvam[..2]);
        assert_eq!(lost.state, State::Broken);
        let never = judge("reconnect", None, &[text, done()], &sarvam[..1]);
        assert_eq!(never.state, State::Untested);
    }

    #[test]
    fn errors_must_carry_the_text_sarvam_sent() {
        let sarvam =
            [json!({"kind": "sent", "detail": {"message": {"data": {"message": ERROR_TEXT}}}})];
        let shown = json!({"event": "error", "message": format!("failed: {ERROR_TEXT}")});
        let vague = json!({"event": "error", "message": "connection closed"});
        let state = |event| judge("errors", None, &[event, done()], &sarvam).state;
        assert_eq!(state(shown.clone()), State::Works);
        assert_eq!(state(vague), State::Broken);
        let never = judge("errors", None, &[shown, done()], &[]);
        assert_eq!(never.state, State::Untested);
    }

    #[test]
    fn odia_code_depends_on_the_api() {
        let sent =
            |code: &str| [json!({"kind": "open", "detail": {"query": {"language_code": code}}})];
        let app = [json!({"event": "transcript", "text": "x"}), done()];
        let state = |variant, code| judge("odia", Some(variant), &app, &sent(code)).state;
        assert_eq!(state("realtime", "or-IN"), State::Works);
        assert_eq!(state("realtime", "od-IN"), State::Broken);
        assert_eq!(state("legacy", "od-IN"), State::Works);
        assert_eq!(state("legacy", "or-IN"), State::Broken);
    }

    #[test]
    fn audio_already_on_its_way_is_forgiven() {
        let audio = |ms, peak| json!({"ms": ms, "event": "audio", "bytes": 10, "peak": peak});
        let cut = json!({"ms": 1000, "event": "interrupted"});
        let state = |late| {
            let app = [audio(500, 1000), cut.clone(), audio(late, 1000), done()];
            judge("interruption", None, &app, &[]).state
        };
        assert_eq!(state(1100), State::Works);
        assert_eq!(state(1500), State::Broken);
    }
}
