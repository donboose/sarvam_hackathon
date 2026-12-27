use std::path::Path;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::store;

const CODE: [&str; 6] = [".py", ".ts", ".js", ".json", ".yaml", ".yml"];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Integration {
    pub id: String,
    pub repo: String,
    /// The commit `rank` reads.
    pub commit: String,
    /// Word that pull requests and issues must mention. Empty means take them all.
    pub search: String,
    /// Path prefixes of the source files that talk to Sarvam.
    pub source: Vec<String>,
}

impl Integration {
    pub fn is_source(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.source
            .iter()
            .any(|prefix| path.starts_with(prefix.as_str()))
            && CODE.iter().any(|extension| name.ends_with(extension))
            && name != "version.py"
    }

    pub fn is_sarvam(&self, path: &str) -> bool {
        self.is_source(path) || path.to_lowercase().contains("sarvam")
    }

    pub fn blob_url(&self, commit: &str, path: &str) -> String {
        format!("https://github.com/{}/blob/{commit}/{path}", self.repo)
    }
}

pub fn load(path: &Path) -> anyhow::Result<Vec<Integration>> {
    let list: Vec<Integration> =
        store::read(path)?.with_context(|| format!("no {}", path.display()))?;
    for integration in &list {
        let commit = &integration.commit;
        if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{}: commit must be a full SHA", integration.id);
        }
        if integration.repo.split('/').count() != 2 {
            bail!("{}: repo must look like owner/name", integration.id);
        }
    }
    Ok(list)
}
