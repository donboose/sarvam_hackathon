//! What each agent gets in its sandbox: the stand-in Sarvam server, and any files from earlier.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use flate2::{Compression, write::GzEncoder};

use crate::managed::File;

const PROVE: &[u8] = include_bytes!("../kit/prove");
const USE: &[u8] = include_bytes!("../kit/USE.txt");
const HINDI: &[u8] = include_bytes!("../../../fixtures/audio/hi.wav");

pub struct Kit {
    server: Vec<u8>,
}

impl Kit {
    pub fn load(server: &Path) -> Result<Self> {
        let server = std::fs::read(server).with_context(|| {
            format!(
                "{} is missing. Start with scripts/agents.sh",
                server.display()
            )
        })?;
        Ok(Self { server })
    }

    /// `case.tar.gz`, which unpacks to `case/`.
    pub fn pack(&self, run: &str, files: &BTreeMap<String, String>) -> Result<File> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        let mut add = |name: &str, bytes: &[u8], mode: u32| -> Result<()> {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            tar.append_data(&mut header, format!("case/{name}"), bytes)?;
            Ok(())
        };
        for (name, text) in files {
            // Names come from a sandbox, so nothing that could leave the folder.
            if !name.contains('/') && !name.starts_with('.') {
                add(name, text.as_bytes(), 0o755)?;
            }
        }
        add("prove", PROVE, 0o755)?;
        add("USE.txt", USE, 0o644)?;
        add("hi.wav", HINDI, 0o644)?;
        add("dobara-fake", &self.server, 0o755)?;
        add("run-id", run.as_bytes(), 0o644)?;
        Ok(File {
            name: "case.tar.gz".into(),
            mime: "application/gzip",
            bytes: tar.into_inner()?.finish()?,
        })
    }
}
