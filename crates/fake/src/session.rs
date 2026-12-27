use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What goes wrong during a run. An empty scenario behaves like a healthy Sarvam.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Scenario {
    pub drop: Option<Drop>,
    pub error: Option<Failure>,
    /// "language" adds a low language score to transcripts; anything else sends no score.
    pub confidence: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Drop {
    pub socket: String,
    /// Time after the first audio or text message.
    pub after_ms: Option<u64>,
    /// Drop once this many transcripts have been sent on the connection.
    pub after_finals: Option<u32>,
    /// Close code to send. Without one, the connection is cut with no close message.
    pub code: Option<u16>,
    #[serde(default)]
    pub reason: String,
    #[serde(default = "once")]
    pub times: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub on: String,
    pub message: String,
}

fn once() -> u32 {
    1
}

#[derive(Default)]
pub struct Sessions {
    next: AtomicU64,
    all: Mutex<HashMap<String, Arc<Session>>>,
}

impl Sessions {
    pub fn create(&self, scenario: Scenario) -> String {
        let id = format!("run{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let session = Session {
            drops_left: Mutex::new(scenario.drop.as_ref().map_or(0, |drop| drop.times)),
            scenario,
            start: Instant::now(),
            events: Mutex::default(),
            spoken: AtomicU64::new(0),
        };
        self.all
            .lock()
            .unwrap()
            .insert(id.clone(), Arc::new(session));
        id
    }

    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.all.lock().unwrap().get(id).cloned()
    }

    pub fn remove(&self, id: &str) {
        self.all.lock().unwrap().remove(id);
    }
}

pub struct Session {
    pub scenario: Scenario,
    start: Instant,
    events: Mutex<Vec<Value>>,
    drops_left: Mutex<u32>,
    spoken: AtomicU64,
}

impl Session {
    pub fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn log(&self, kind: &str, on: &str, detail: Value) {
        self.events.lock().unwrap().push(json!({
            "ms": self.elapsed_ms(), "kind": kind, "on": on, "detail": detail,
        }));
    }

    /// Logs an audio message, merging it with the one before to keep the log short.
    pub fn log_audio(&self, on: &str, connection: u64, bytes: usize) {
        let mut events = self.events.lock().unwrap();
        if let Some(last) = events.last_mut()
            && last["kind"] == "audio"
            && last["detail"]["connection"] == connection
        {
            let detail = &mut last["detail"];
            detail["bytes"] = json!(detail["bytes"].as_u64().unwrap_or(0) + bytes as u64);
            detail["messages"] = json!(detail["messages"].as_u64().unwrap_or(0) + 1);
            return;
        }
        events.push(json!({
            "ms": self.elapsed_ms(), "kind": "audio", "on": on,
            "detail": {"connection": connection, "bytes": bytes, "messages": 1},
        }));
    }

    pub fn error_for(&self, on: &str) -> Option<&str> {
        let error = self.scenario.error.as_ref()?;
        (error.on == on).then_some(error.message.as_str())
    }

    /// The drop planned for this socket, if any are left.
    pub fn planned_drop(&self, on: &str) -> Option<&Drop> {
        let drop = self.scenario.drop.as_ref()?;
        (drop.socket == on && *self.drops_left.lock().unwrap() > 0).then_some(drop)
    }

    pub fn use_drop(&self) {
        let mut left = self.drops_left.lock().unwrap();
        *left = left.saturating_sub(1);
    }

    /// Numbers each spoken text, so its audio can be told apart from the others.
    pub fn next_spoken(&self) -> u64 {
        self.spoken.fetch_add(1, Ordering::Relaxed) + 1
    }
}
