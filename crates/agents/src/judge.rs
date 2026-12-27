//! Decides what was proved. It reads what the sandbox recorded, never what an agent says.

use std::collections::BTreeMap;
use std::io::Read;

use base64::{Engine, prelude::BASE64_STANDARD};
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Deserializer, Serialize};

use crate::managed::Tool;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Proof {
    pub run: String,
    pub mode: String,
    pub exit: i32,
    pub ms: u64,
    pub script: String,
    /// How many things the stand-in Sarvam server saw.
    pub reached: u64,
    pub refusals: Vec<String>,
    pub last: String,
    #[serde(default, deserialize_with = "unpack")]
    pub files: BTreeMap<String, String>,
}

fn unpack<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeMap<String, String>, D::Error> {
    use serde::de::Error;
    let packed = BASE64_STANDARD.decode(String::deserialize(from)?);
    let mut text = String::new();
    ZlibDecoder::new(&*packed.map_err(D::Error::custom)?)
        .take(200_000)
        .read_to_string(&mut text)
        .map_err(D::Error::custom)?;
    serde_json::from_str(&text).map_err(D::Error::custom)
}

/// The proofs in a turn, oldest first. Only a command that does nothing but run `prove` counts, so
/// an agent cannot print a result of its own.
pub fn proofs(tools: &[Tool], run: &str) -> Vec<Proof> {
    tools
        .iter()
        .filter(|tool| only_proves(tool.command()))
        .filter_map(|tool| {
            let line = tool.stdout().lines().rev();
            let line = line
                .filter_map(|line| line.strip_prefix("DOBARA_PROOF "))
                .next()?;
            serde_json::from_str::<Proof>(line).ok()
        })
        .filter(|proof| proof.run == run)
        .collect()
}

fn only_proves(command: &str) -> bool {
    let command = command.trim();
    let command = match command.strip_prefix("cd ") {
        Some(rest) => match rest.split_once("&&") {
            Some((folder, rest)) if is_plain(folder.trim()) => rest.trim(),
            _ => return false,
        },
        None => command,
    };
    // Showing only the last lines hides nothing that matters.
    let command = match command.rsplit_once('|') {
        Some((rest, end)) => match end.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["tail", count] if count.starts_with('-') && is_plain(count) => rest.trim(),
            _ => return false,
        },
        None => command,
    };
    let command = command.strip_suffix("2>&1").unwrap_or(command).trim();
    let words: Vec<_> = command.split_whitespace().collect();
    let words = match words.as_slice() {
        ["python3", rest @ ..] => rest,
        all => all,
    };
    matches!(words, [prove, "broken" | "control" | "fixed"]
        if is_plain(prove) && (*prove == "prove" || prove.ends_with("/prove")))
}

fn is_plain(path: &str) -> bool {
    !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-~".contains(c))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Finding {
    /// It fails as the person has it and works with one change, against the same Sarvam.
    Proven {
        broken: Box<Proof>,
        control: Box<Proof>,
    },
    Unproven {
        why: &'static str,
    },
}

pub fn fault(proofs: &[Proof]) -> Finding {
    let last = |mode: &str| proofs.iter().rev().find(|proof| proof.mode == mode);
    let unproven = |why| Finding::Unproven { why };
    let Some(broken) = last("broken") else {
        return unproven("The failure was never tested.");
    };
    if broken.exit == 0 {
        return unproven("It worked, so this is not the cause.");
    }
    if broken.exit == 124 {
        return unproven("The test ran out of time.");
    }
    let Some(control) = last("control") else {
        return unproven("There was no working comparison.");
    };
    if control.exit != 0 {
        return unproven("It still failed with the suspected cause changed.");
    }
    if !same_test(broken, control) {
        return unproven("The test changed between the two runs.");
    }
    if control.reached == 0 {
        return unproven("The working run never used Sarvam.");
    }
    Finding::Proven {
        broken: Box::new(broken.clone()),
        control: Box::new(control.clone()),
    }
}

/// Whether the test and its helper files are the same in both runs. Setup files may differ.
fn same_test(one: &Proof, two: &Proof) -> bool {
    let setup = ["setup.sh", "package.json", "requirements.txt", "fix.patch"];
    one.script == two.script
        && one
            .files
            .iter()
            .filter(|(name, _)| !setup.contains(&name.as_str()))
            .all(|(name, text)| two.files.get(name) == Some(text))
}

/// A fix counts when the very same test that failed now passes. Gives the patch.
pub fn fix(proofs: &[Proof], broken: &Proof) -> Result<String, &'static str> {
    let fixed = proofs.iter().rev().find(|proof| proof.mode == "fixed");
    let fixed = fixed.ok_or("The fix was never tested.")?;
    if !same_test(broken, fixed) {
        return Err("The test was changed, so it proves nothing.");
    }
    if fixed.exit != 0 {
        return Err("The test still fails with the fix.");
    }
    if fixed.reached == 0 {
        return Err("The fixed run never used Sarvam.");
    }
    match fixed.files.get("fix.patch") {
        Some(patch) if patch.contains("@@") => Ok(patch.clone()),
        _ => Err("There is no patch."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PACKED: &str = "eNqrViooyk9K1cvNKlayUlCqUKoFADuZBeM=";

    fn proof(mode: &str, exit: i32, script: &str, reached: u64) -> Proof {
        Proof {
            run: "r".into(),
            mode: mode.into(),
            exit,
            ms: 1,
            script: script.into(),
            reached,
            refusals: vec![],
            last: String::new(),
            files: BTreeMap::new(),
        }
    }

    fn tool(command: &str, stdout: &str) -> Tool {
        Tool {
            input: json!({"command": command}),
            output: json!({"stdout": stdout}),
        }
    }

    #[test]
    fn only_a_plain_prove_command_counts() {
        let line = |run: &str| {
            let mut proof = json!(proof("broken", 1, "a", 2));
            proof["run"] = run.into();
            // `{"probe.mjs": "x"}` as the `prove` script packs it.
            proof["files"] = PACKED.into();
            format!("noise\nDOBARA_PROOF {}\n", proof)
        };
        for command in [
            "./prove broken",
            "cd /scratch/work/case && ./prove broken",
            "cd /scratch/work/case && python3 prove broken 2>&1",
            "/scratch/work/case/prove broken",
            "cd /scratch/work/case && ./prove broken 2>&1 | tail -4",
        ] {
            assert_eq!(
                proofs(&[tool(command, &line("r"))], "r").len(),
                1,
                "{command}"
            );
        }
        for command in [
            "echo DOBARA_PROOF",
            "./prove broken; echo done",
            "cat old.txt && ./prove broken",
            "cd $(evil) && ./prove broken",
            "./prove broken | sed s/1/0/",
            "echo x | ./prove broken | tail -4",
            "bash repro.sh broken",
        ] {
            assert!(
                proofs(&[tool(command, &line("r"))], "r").is_empty(),
                "{command}"
            );
        }
        assert!(proofs(&[tool("./prove broken", &line("another run"))], "r").is_empty());
        let read = proofs(&[tool("./prove broken", &line("r"))], "r");
        assert_eq!(read[0].files["probe.mjs"], "x");
    }

    #[test]
    fn a_fault_needs_a_failure_and_a_working_comparison() {
        let good = [proof("broken", 1, "a", 2), proof("control", 0, "a", 5)];
        assert!(matches!(fault(&good), Finding::Proven { .. }));
        for bad in [
            vec![],
            vec![proof("broken", 1, "a", 2)],
            vec![proof("broken", 0, "a", 2), proof("control", 0, "a", 5)],
            vec![proof("broken", 124, "a", 2), proof("control", 0, "a", 5)],
            vec![proof("broken", 1, "a", 2), proof("control", 1, "a", 5)],
            vec![proof("broken", 1, "a", 2), proof("control", 0, "b", 5)],
            vec![proof("broken", 1, "a", 2), proof("control", 0, "a", 0)],
        ] {
            assert!(matches!(fault(&bad), Finding::Unproven { .. }), "{bad:?}");
        }
        // The latest run of each kind is the one that counts.
        let retried = [
            proof("broken", 0, "old", 2),
            proof("broken", 1, "a", 0),
            proof("control", 0, "a", 5),
        ];
        assert!(matches!(fault(&retried), Finding::Proven { .. }));
    }

    #[test]
    fn a_fix_must_pass_the_same_test() {
        let broken = proof("broken", 1, "a", 2);
        let with_patch = |exit, script| {
            let mut proof = proof("fixed", exit, script, 3);
            proof
                .files
                .insert("fix.patch".into(), "@@ -1 +1 @@\n-a\n+b\n".into());
            proof
        };
        assert!(fix(&[with_patch(0, "a")], &broken).is_ok());
        assert!(fix(&[with_patch(1, "a")], &broken).is_err());
        assert!(fix(&[with_patch(0, "changed")], &broken).is_err());
        assert!(fix(&[proof("fixed", 0, "a", 3)], &broken).is_err());
        let mut helped = broken.clone();
        helped.files.insert("probe.mjs".into(), "real test".into());
        assert!(fix(&[with_patch(0, "a")], &helped).is_err());
        assert!(fix(&[], &broken).is_err());
    }
}
