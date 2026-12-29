//! Reads the patches that agents write, and applies them without running anything.

use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const PATIENCE: Duration = Duration::from_secs(40);
const MAX_FILES: usize = 40;
/// Copies that a package manager made. They are not part of any project's own code.
const INSTALLED: [&str; 3] = ["node_modules", "site-packages", ".venv"];

/// What a patch does to one file.
#[derive(Debug, Default, PartialEq)]
pub struct Section {
    text: String,
    /// The file as it is now, unless the patch makes a new one.
    pub old: Option<String>,
    /// The file afterwards, unless the patch deletes it.
    pub new: Option<String>,
    /// The file is a program.
    pub runs: bool,
    odd: Option<&'static str>,
}

/// One changed file. No content means that it is deleted.
#[derive(Debug, PartialEq)]
pub struct Change {
    pub path: String,
    pub mode: String,
    pub content: Option<Vec<u8>>,
}

pub struct Source {
    pub path: String,
    pub runs: bool,
    pub content: Vec<u8>,
}

/// Splits a patch by file. The line counts of each hunk are followed, so that changed lines which
/// look like headers are not taken for one.
pub fn sections(patch: &str) -> Vec<Section> {
    let mut all: Vec<Section> = Vec::new();
    let (mut old, mut new) = (0_usize, 0_usize);
    let mut hunks = false;
    for line in patch.lines() {
        if old > 0 || new > 0 {
            match line.as_bytes().first() {
                Some(b'-') => old = old.saturating_sub(1),
                Some(b'+') => new = new.saturating_sub(1),
                Some(b'\\') => {}
                _ => (old, new) = (old.saturating_sub(1), new.saturating_sub(1)),
            }
        } else {
            let git = line.starts_with("diff ");
            if git || all.is_empty() || (hunks && line.starts_with("--- ")) {
                all.push(Section::default());
                hunks = false;
            }
            let section = all.last_mut().expect("one was just added");
            if let Some(counts) = line.strip_prefix("@@ -") {
                hunks = true;
                let mut sides = counts.split(" +").map(|side| {
                    let side = side.split(' ').next().unwrap_or_default();
                    side.split_once(',')
                        .map_or(Ok(1), |(_, count)| count.parse())
                        .unwrap_or(0)
                });
                (old, new) = (sides.next().unwrap_or(0), sides.next().unwrap_or(0));
            } else {
                section.header(line);
            }
        }
        let section = all.last_mut().expect("a first line always adds one");
        section.text += line;
        section.text.push('\n');
    }
    all.retain(|section| section.old.is_some() || section.new.is_some() || section.odd.is_some());
    all
}

impl Section {
    fn header(&mut self, line: &str) {
        let name = |text: &str| Some(text.trim_end_matches('\t').to_owned());
        if let Some(names) = line.strip_prefix("diff --git a/") {
            // Enough for changes without any lines, like a new mode. The lines below know better.
            if let Some((old, new)) = names.split_once(" b/").filter(|(old, new)| old == new) {
                (self.old, self.new) = (name(old), name(new));
            }
        } else if let Some(path) = ["--- a/", "rename from ", "copy from "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
        {
            self.old = name(path);
        } else if let Some(path) = ["+++ b/", "rename to ", "copy to "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
        {
            self.new = name(path);
        } else if line.starts_with("new file mode ") || line == "--- /dev/null" {
            self.old = None;
        } else if line.starts_with("deleted file mode ") || line == "+++ /dev/null" {
            self.new = None;
        } else if line.starts_with("index ") || line.starts_with("old mode ") {
            self.runs = line.ends_with(" 100755");
        } else if line.starts_with("GIT binary patch") || line.starts_with("Binary files") {
            self.odd = Some("The patch has a file that is not text. Do that by hand.");
        } else if line.starts_with("--- ") || line.starts_with("+++ ") {
            self.odd = Some("The patch has a file name that Dobara cannot handle.");
        }
        if line.ends_with(" 120000") || line.ends_with(" 160000") {
            self.odd = Some("The patch changes a link. Do that by hand.");
        }
        if line.starts_with("diff ") && line.contains('"') {
            self.odd = Some("The patch has a file name that Dobara cannot handle.");
        }
    }

    fn paths(&self) -> impl Iterator<Item = &String> {
        self.old.iter().chain(&self.new)
    }
}

/// Leaves out what the agent changed in installed copies to try its fix.
pub fn source_only(patch: &str) -> String {
    let installed = |path: &String| path.split('/').any(|part| INSTALLED.contains(&part));
    let own = sections(patch).into_iter();
    let own = own.filter(|section| !section.paths().any(installed));
    own.map(|section| section.text).collect()
}

/// Refuses anything that is not a plain change to plain files.
pub fn check(sections: &[Section]) -> Result<()> {
    if sections.is_empty() || sections.len() > MAX_FILES {
        bail!(
            "The patch changes none of the project's own files, or too many for one pull request."
        );
    }
    for section in sections {
        if let Some(odd) = section.odd {
            bail!("{odd}");
        }
        for path in section.paths() {
            if path
                .split('/')
                .any(|part| matches!(part, "" | "." | ".." | ".git"))
            {
                bail!("The patch reaches outside the project.");
            }
            // The workflows of a project run with its secrets.
            if path.starts_with(".github/workflows/") {
                bail!("The patch changes the project's GitHub workflows. Do that by hand.");
            }
        }
    }
    Ok(())
}

/// Runs a program with text as its input.
pub async fn finish(mut command: Command, input: &[u8]) -> Result<Output> {
    command
        .env_remove("SARVAM_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .context("no way to write to the program")?;
    let work = async {
        // A program that does not read its input closes it early, and that is fine.
        let _ = stdin.write_all(input).await;
        drop(stdin);
        child.wait_with_output().await
    };
    Ok(tokio::time::timeout(PATIENCE, work)
        .await
        .context("GitHub took too long to answer")??)
}

/// Applies a patch to the given files, in a folder of its own.
pub async fn apply(files: &[Source], patch: &str) -> Result<Vec<Change>> {
    let folder = std::env::temp_dir().join(format!("dobara-pull-{}", crate::managed::new_id()));
    std::fs::create_dir(&folder)?;
    let changes = apply_in(&folder, files, patch).await;
    std::fs::remove_dir_all(&folder)?;
    changes
}

async fn apply_in(folder: &Path, files: &[Source], patch: &str) -> Result<Vec<Change>> {
    for file in files {
        let place = folder.join(&file.path);
        std::fs::create_dir_all(place.parent().context("a file without a folder")?)?;
        std::fs::write(&place, &file.content)?;
        #[cfg(unix)]
        if file.runs {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    let git = |args: &[&str], input: &str| {
        let mut command = Command::new("git");
        // The person's own settings could change line endings or run hooks.
        command
            .args(args)
            .current_dir(folder)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR");
        let input = input.to_owned();
        async move { finish(command, input.as_bytes()).await }
    };
    git(&["init", "-q"], "").await?;
    git(&["add", "-A", "-f"], "").await?;
    let before = git(&["write-tree"], "").await?;
    let before = String::from_utf8(before.stdout)?;
    if !git(&["apply", "-"], patch).await?.status.success() {
        bail!(
            "The project has changed since the fix was tested, so the patch does not fit any more."
        );
    }
    git(&["add", "-A", "-f"], "").await?;
    let args = [
        "diff-index",
        "--cached",
        "--no-renames",
        "-z",
        before.trim(),
    ];
    let list = String::from_utf8(git(&args, "").await?.stdout)?;
    let mut parts = list.split_terminator('\0');
    let mut changes = Vec::new();
    while let (Some(about), Some(path)) = (parts.next(), parts.next()) {
        let about: Vec<_> = about.trim_start_matches(':').split(' ').collect();
        let gone = about.last() == Some(&"D");
        let mode = about
            .get(usize::from(!gone))
            .context("git said something odd")?;
        // What git made of the patch counts, whatever it looked like before.
        if !mode.starts_with("100") || path.starts_with(".github/workflows/") {
            bail!("The patch changes a link or a workflow. Do that by hand.");
        }
        let content = (!gone)
            .then(|| std::fs::read(folder.join(path)))
            .transpose()?;
        changes.push(Change {
            path: path.to_owned(),
            mode: (*mode).to_owned(),
            content,
        });
    }
    if changes.is_empty() {
        bail!("The project already has this change.");
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "diff --git a/src/a b.ts b/src/a b.ts\nindex 1..2 100755\n--- a/src/a b.ts\n+++ b/src/a b.ts\n@@ -1,2 +1 @@\n--- a/../x\n-b\n+c\n";

    #[test]
    fn changed_lines_are_not_taken_for_headers() {
        let all = sections(OWN);
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[0].old.as_deref(), all[0].runs),
            (Some("src/a b.ts"), true)
        );
        assert!(check(&all).is_ok());
    }

    #[test]
    fn installed_copies_are_left_out() {
        let extra = "--- a/node_modules/x/a.js\n+++ b/node_modules/x/a.js\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(source_only(&format!("{OWN}{extra}")), OWN);
        assert_eq!(source_only(&format!("{extra}{OWN}")), OWN);
        assert_eq!(source_only(extra), "");
        assert!(check(&[]).is_err());
    }

    #[test]
    fn odd_patches_are_refused() {
        for (name, extra) in [
            (".github/workflows/ci.yml", ""),
            ("../up", ""),
            (".git/config", ""),
            ("link", "index 1..2 120000\n"),
            ("module", "index 1..2 160000\n"),
            ("picture", "Binary files differ\n"),
        ] {
            let patch = format!("{OWN}--- a/{name}\n+++ b/{name}\n{extra}@@ -1 +1 @@\n-a\n+b\n");
            assert!(check(&sections(&patch)).is_err(), "{name}");
        }
    }
}
