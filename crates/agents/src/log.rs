//! Everything that happens in a run, in order. The dashboard, the recording and replays all read this.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::watch;

pub struct Log {
    start: Instant,
    lines: Mutex<(Vec<Arc<str>>, File)>,
    count: watch::Sender<usize>,
}

impl Log {
    pub fn create(path: &Path) -> Result<Self> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        Ok(Self {
            start: Instant::now(),
            lines: Mutex::new((Vec::new(), File::create(path)?)),
            count: watch::Sender::new(0),
        })
    }

    pub fn add(&self, kind: &str, detail: Value) {
        let mut line = json!({"ms": self.start.elapsed().as_millis() as u64, "type": kind});
        if let (Some(line), Value::Object(detail)) = (line.as_object_mut(), detail) {
            line.extend(detail);
        }
        let line = line.to_string();
        let mut lines = self.lines.lock().unwrap();
        if let Err(error) = writeln!(lines.1, "{line}") {
            eprintln!("could not write the recording: {error}");
        }
        lines.0.push(line.into());
        self.count.send_replace(lines.0.len());
    }

    pub fn from(&self, start: usize) -> Vec<Arc<str>> {
        let lines = self.lines.lock().unwrap();
        lines.0.get(start..).unwrap_or_default().to_vec()
    }

    pub fn get(&self, at: usize) -> Option<Arc<str>> {
        self.lines.lock().unwrap().0.get(at).cloned()
    }

    /// Lets watchers see that the run is over.
    pub fn wake(&self) {
        self.count.send_modify(|_| {});
    }

    pub fn watch(&self) -> watch::Receiver<usize> {
        self.count.subscribe()
    }
}
