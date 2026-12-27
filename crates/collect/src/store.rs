use std::{fs, io::ErrorKind, path::Path};

use anyhow::Context;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn read<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("{} is not valid", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Writes through a temporary file, so an interrupted run never leaves half a file.
pub fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let folder = path.parent().context("path has no folder")?;
    fs::create_dir_all(folder)?;
    let partial = path.with_extension("partial");
    fs::write(&partial, bytes)?;
    fs::rename(&partial, path).with_context(|| format!("could not write {}", path.display()))
}

/// Saves a JSON object with one array item per line, which stays small and gives readable diffs.
pub fn write_rows(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    let Value::Object(fields) = serde_json::to_value(value)? else {
        anyhow::bail!("expected a JSON object");
    };
    let mut text = String::from("{\n");
    for (index, (key, field)) in fields.iter().enumerate() {
        let comma = if index + 1 < fields.len() { "," } else { "" };
        match field {
            Value::Array(items) if !items.is_empty() => {
                let rows: Vec<String> = items.iter().map(Value::to_string).collect();
                text += &format!(
                    "{}: [\n{}\n]{comma}\n",
                    Value::from(key.as_str()),
                    rows.join(",\n")
                );
            }
            other => text += &format!("{}: {other}{comma}\n", Value::from(key.as_str())),
        }
    }
    text += "}\n";
    write(path, text.as_bytes())
}

pub fn hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn now() -> String {
    jiff::Timestamp::now().strftime("%FT%TZ").to_string()
}

pub fn clip(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
