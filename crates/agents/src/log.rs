//! Everything that happens in a run, in order. The dashboard, the recording and replays all read this.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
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

    /// Opens a finished recording to add to it. The clock carries on from where it stopped.
    pub fn open(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let lines: Vec<Arc<str>> = text.lines().map(Into::into).collect();
        let last: Value = serde_json::from_str(lines.last().context("the recording is empty")?)?;
        let passed = Duration::from_millis(last["ms"].as_u64().unwrap_or_default());
        let mut file = File::options().append(true).open(path)?;
        if !text.ends_with('\n') {
            writeln!(file)?;
        }
        Ok(Self {
            start: Instant::now()
                .checked_sub(passed)
                .context("the clock is wrong")?,
            count: watch::Sender::new(lines.len()),
            lines: Mutex::new((lines, file)),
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
