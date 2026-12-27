#!/usr/bin/env python3
"""Checks each integration for new versions, retests what changed and rebuilds the site.

    scripts/rerun.py            look, retest and rebuild
    scripts/rerun.py --check    only say what is new

Runs on this computer, makes no Sarvam calls and never commits or pushes. A new version runs
third-party code, so use a machine or container that holds no secrets.
"""

import json
import os
import subprocess
import sys
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Large repositories change all day. Only commits that touch these paths matter here.
PATHS = {
    "agno": "libs/agno/agno/models/sarvam",
    "bifrost": "core/providers/sarvam",
    "litellm": "litellm/llms/openai_like",
    "livekit": "livekit-plugins/livekit-plugins-sarvam",
    "livekit-js": "plugins/sarvam",
    "mastra": "voice/sarvam",
    "pipecat": "src/pipecat/services/sarvam",
}
# These releases are pinned by checksum as well, so a person has to update them.
BY_HAND = {"bifrost", "dify"}


def get(url):
    headers = {"user-agent": "dobara"}
    token = os.environ.get("GITHUB_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        headers["authorization"] = f"Bearer {token}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=30) as answer:
        return json.load(answer)


def latest_release(adapter):
    package = adapter["package"]
    if adapter["id"] == "bifrost":
        tags = get("https://api.github.com/repos/maximhq/bifrost/releases?per_page=50")
        prefix = "transports/v"
        found = [t["tag_name"].removeprefix(prefix) for t in tags
                 if t["tag_name"].startswith(prefix) and not t["prerelease"]]
        return found[0] if found else None
    if adapter["id"] == "dify":
        return None
    if adapter["language"] == "node":
        return get(f"https://registry.npmjs.org/{package}/latest")["version"]
    return get(f"https://pypi.org/pypi/{package}/json")["info"]["version"]


def latest_commit(adapter):
    main = adapter["targets"].get("main")
    if not main:
        return None
    repo = main["repo"].removeprefix("https://github.com/")
    query = f"per_page=1&sha={main.get('branch', '')}&path={PATHS.get(adapter['id'], '')}"
    commits = get(f"https://api.github.com/repos/{repo}/commits?{query}")
    if not commits:
        raise ValueError(f"no commits touch {PATHS.get(adapter['id'])}")
    newest = commits[0]
    # The pinned commit may be newer than the last one that touched the plugin.
    pinned = get(f"https://api.github.com/repos/{repo}/commits/{main['commit']}")
    dates = [c["commit"]["committer"]["date"] for c in (newest, pinned)]
    return newest["sha"] if dates[0] > dates[1] else main["commit"]


def look(path):
    adapter = json.loads(path.read_text())
    changes, problems = [], []
    targets = adapter["targets"]
    for target, latest, key in (("release", latest_release, "version"), ("main", latest_commit, "commit")):
        try:
            new = latest(adapter)
        except Exception as error:
            problems.append(f"{target}: {error}")
            continue
        old = (targets.get(target) or {}).get(key)
        if new and new != old:
            changes.append((target, old, new))
    return adapter["id"], changes, problems


def retest(name, target, old, new):
    """Updates the pin and runs every check. Puts the old pin back if the new one won't install."""
    files = [f for f in (ROOT / "adapters" / name).iterdir() if f.is_file()]
    before = {f: f.read_text() for f in files}
    for file, text in before.items():
        if old in text:
            file.write_text(text.replace(old, new))
    setup = subprocess.run([ROOT / "adapters" / name / "setup.sh", target], cwd=ROOT, timeout=1800)
    if setup.returncode == 0:
        command = ["cargo", "run", "--quiet", "--release", "--bin", "dobara", "--"]
        test = subprocess.run([*command, "test", name, "--target", target], cwd=ROOT)
        if test.returncode == 0:
            return True
    for file, text in before.items():
        file.write_text(text)
    return False


def states():
    results = json.loads((ROOT / "results/latest.json").read_text())["results"]
    return {(r["integration"], r["check"], r["variant"], r["target"]): r["state"] for r in results}


def main():
    adapters = sorted((ROOT / "adapters").glob("*/adapter.json"))
    with ThreadPoolExecutor(8) as pool:
        found = list(pool.map(look, adapters))
    todo = []
    for name, changes, problems in found:
        for problem in problems:
            print(f"{name}: could not check {problem}")
        for target, old, new in changes:
            by_hand = target == "release" and name in BY_HAND
            print(f"{name} {target}: {old} -> {new}{' (update by hand)' if by_hand else ''}")
            if not by_hand:
                todo.append((name, target, old, new))
    if not todo:
        print("Nothing to retest.")
    if not todo or "--check" in sys.argv:
        return
    before = states()
    failed = [f"{t[0]} {t[1]}" for t in todo if not retest(*t)]
    for key, state in sorted(states().items(), key=str):
        if before.get(key) != state:
            print(f"changed: {' '.join(filter(None, key))}: {before.get(key)} -> {state}")
    subprocess.run(["cargo", "run", "--quiet", "--release", "-p", "dobara-site"], cwd=ROOT, check=True)
    if failed:
        sys.exit(f"Kept the old version, because the new one could not be tested: {', '.join(failed)}")


if __name__ == "__main__":
    main()
