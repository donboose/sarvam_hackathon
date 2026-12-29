//! Pull requests, tried against a stand-in for the GitHub command line tool. Nothing leaves the computer.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use dobara_agents::github::{Fix, GitHub, Words, records};
use serde_json::{Value, json};

const TOOL: &str = r##"#!/bin/sh
# Called as: gh api --hostname github.com --method METHOD -H ACCEPT PATH [--input -]
here=$(dirname "$0"); method=$5; path=$8
[ -n "$SARVAM_API_KEY" ] && echo "the key leaked" >> "$here/log"
if [ "$9" = --input ]; then body=$(cat); else body=null; fi
[ "$method" = GET ] || [ "$path" = graphql ] || printf '{"to":"%s %s","body":%s}\n' "$method" "$path" "$body" >> "$here/log"
gone() { echo '{"message":"Not Found"}'; echo "gh: Not Found (HTTP 404)" >&2; exit 1; }
case "$method $path" in
  "POST graphql") echo '{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[{"isResolved":true,"comments":{"nodes":[{"databaseId":62}]}}]}}}}}';;
  "GET user") echo '{"login":"me","id":7}';;
  "GET repos/them/lib") echo "{\"full_name\":\"them/lib\",\"default_branch\":\"main\",\"archived\":false,\"permissions\":{\"push\":$(cat "$here/push")}}";;
  "GET repos/them/lib/commits/main") echo '{"sha":"c0","commit":{"tree":{"sha":"t0"}}}';;
  "GET repos/them/lib/contents/src/a%20b.ts?ref=c0") cat "$here/file";;
  "GET repos/me/lib/contents/src/a%20b.ts?ref=h9") cat "$here/theirs";;
  "GET repos/them/lib/pulls/6") cat "$here/pull";;
  "GET repos/me/lib/git/commits/"*) echo '{"tree":{"sha":"th"}}';;
  "GET repos/them/lib/commits/"*"/check-runs"*) echo '{"check_runs":[{"id":30,"name":"lint","status":"completed","conclusion":"cancelled"},{"id":31,"name":"lint","status":"completed","conclusion":"failure","output":{"summary":"bad style"},"html_url":"https://github.com/x"},{"id":32,"name":"build","status":"in_progress"}]}';;
  "GET repos/them/lib/commits/"*"/status"*) echo '{"statuses":[{"id":1,"state":"success","context":"cla"}]}';;
  "GET repos/them/lib/actions/runs"*) echo '{"workflow_runs":[{"conclusion":"action_required"}]}';;
  "GET repos/them/lib/issues/6/comments"*) echo '[{"id":41,"body":"thanks","user":{"login":"me","type":"User"},"created_at":"2026-12-30T00:00:00Z"},{"id":42,"body":"<!-- hidden -->Please add a test","user":{"login":"ai-review[bot]","type":"Bot"},"created_at":"2026-12-30T00:00:00Z"}]';;
  "GET repos/them/lib/pulls/6/reviews"*) echo '[{"id":51,"body":"","state":"COMMENTED","user":{"login":"boss","type":"User"}},{"id":52,"body":"","state":"CHANGES_REQUESTED","user":{"login":"boss","type":"User"},"author_association":"MEMBER","submitted_at":"2026-12-01T00:00:00Z"}]';;
  "GET repos/them/lib/pulls/6/comments"*) echo '[{"id":62,"body":"Old","path":"x","user":{"login":"boss","type":"User"},"created_at":"2026-12-31T00:00:00Z"},{"id":61,"body":"Rename this","path":"src/a b.ts","line":1,"user":{"login":"boss","type":"User"},"author_association":"MEMBER","created_at":"2026-12-31T00:00:00Z"}]';;
  "GET repos/them/lib/check-runs/31/annotations") echo '[{"path":"src/a b.ts","start_line":1,"message":"use double quotes"}]';;
  "GET repos/them/lib/actions/jobs/31/logs") printf '2026-12-29T01:02:03.1234567Z linting\n2026-12-29T01:02:03.1234567Z ##[error]style\n';;
  "GET repos/them/lib/contents/"*) gone;;
  "GET repos/them/lib/community/profile") echo '{"files":{"contributing":{"html_url":"https://github.com/them/lib/rules"}}}';;
  "GET search/"*) echo '{"items":[{"number":5,"title":"Same thing","html_url":"https://github.com/them/lib/pull/5","pull_request":{}}]}';;
  "POST repos/them/lib/forks") echo '{"full_name":"me/lib","owner":{"login":"me"}}';;
  "POST repos/"*"/git/blobs") echo '{"sha":"b1"}';;
  "POST repos/"*"/git/trees") echo '{"sha":"t1"}';;
  "POST repos/"*"/git/commits") echo '{"sha":"c1","committer":{"date":"2026-12-29T00:00:00Z"}}';;
  "POST repos/them/lib/issues/6/comments") echo '{}';;
  "POST repos/"*"/git/refs") echo '{}';;
  "POST repos/them/lib/pulls")
    if [ -e "$here/refuse" ]; then rm "$here/refuse"; echo '{"message":"Validation Failed","errors":[{"message":"No drafts here"}]}'; exit 1; fi
    echo '{"html_url":"https://github.com/them/lib/pull/6","number":6}';;
  "PATCH "*) echo '{}';;
  *) gone;;
esac
"##;

const PATCH: &str = "diff --git a/src/a b.ts b/src/a b.ts\nindex 1111111..2222222 100755\n--- a/src/a b.ts\n+++ b/src/a b.ts\n@@ -1,2 +1,2 @@\n-const model = 'old';\n+const model = 'new';\n keep\ndiff --git a/notes.md b/notes.md\nnew file mode 100644\nindex 0000000..3333333\n--- /dev/null\n+++ b/notes.md\n@@ -0,0 +1 @@\n+hello";

struct Folder(PathBuf);

impl Folder {
    fn new(push: bool) -> Self {
        let folder =
            Self(std::env::temp_dir().join(format!("dobara-{}", dobara_agents::managed::new_id())));
        std::fs::create_dir(&folder.0).unwrap();
        folder.put("gh", TOOL);
        std::fs::set_permissions(folder.at("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        folder.pull("c1", "true");
        folder.put("push", &push.to_string());
        folder.put("file", "const model = 'old';\nkeep\n");
        folder
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.at(name), text).unwrap();
    }
    fn pull(&self, head: &str, mergeable: &str) {
        self.put("pull", &format!(r#"{{"state":"open","draft":true,"title":"T","mergeable":{mergeable},"head":{{"sha":"{head}"}}}}"#));
    }
    fn sent(&self) -> Vec<Value> {
        let log = std::fs::read_to_string(self.at("log")).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn events(patch: &str) -> Vec<Value> {
    vec![
        json!({"type": "task", "task": {"id": 4, "needs": []}}),
        json!({"type": "task", "task": {"id": 5, "needs": [4]}}),
        json!({"type": "task", "task": {"id": 9, "needs": []}}),
        json!({"type": "redraw", "task": {"id": 9, "needs": [5]}}),
        json!({"type": "finding", "id": 4, "proven": true, "answer": {"repository": "https://github.com/them/lib", "cause": "c"},
            "broken": {"refusals": ["422: retired"], "last": "silent"}}),
        json!({"type": "report", "report": {"issue_title": "Old model", "issue_body": "Thanks @them/lib"}}),
        json!({"type": "fix", "id": 9, "proven": true, "patch": patch}),
        json!({"type": "fix", "id": 5, "proven": false, "patch": null}),
        json!({"type": "report", "report": {"issue_title": ""}}),
    ]
}

fn words() -> Words {
    Words {
        title: "Use the new model".into(),
        body: "Why".into(),
        draft: true,
        reply: "Done".into(),
    }
}

async fn open(github: &GitHub, fix: &Fix, saved: &Path) -> anyhow::Result<String> {
    github.send(fix, &words(), "dobara/ab-9", saved).await
}

#[tokio::test]
async fn looking_sends_nothing_and_shows_everything() {
    let folder = Folder::new(false);
    let fix = Fix::find(&events(PATCH), 9).unwrap();
    let plan = GitHub::new(folder.at("gh"))
        .prepare(&fix, Path::new("/no/such/file"))
        .await
        .unwrap();
    assert!(folder.sent().is_empty());
    assert_eq!(plan["problem"], Value::Null);
    assert_eq!(
        (&plan["repo"], &plan["base"], &plan["login"], &plan["own"]),
        (
            &json!("them/lib"),
            &json!("main"),
            &json!("me"),
            &json!(false)
        )
    );
    assert_eq!(plan["title"], "Old model");
    let body = plan["body"].as_str().unwrap();
    assert!(
        body.starts_with("Thanks `@them/lib`")
            && body.contains("422: retired")
            && body.contains("AI agents"),
        "{body}"
    );
    assert_eq!(plan["similar"].as_array().unwrap().len(), 1);
    assert_eq!(plan["rules"], "https://github.com/them/lib/rules");
}

#[tokio::test]
async fn the_button_opens_one_pull_request_from_a_copy() {
    let folder = Folder::new(false);
    let fix = Fix::find(&events(PATCH), 9).unwrap();
    let (github, saved) = (GitHub::new(folder.at("gh")), folder.at("saved"));
    // The last step fails once, and trying again works.
    folder.put("refuse", "");
    let error = format!("{:#}", open(&github, &fix, &saved).await.unwrap_err());
    assert!(error.contains("No drafts here"), "{error}");
    std::fs::remove_file(folder.at("log")).unwrap();
    // Two clicks at once still open only one.
    let (first, second) = tokio::join!(open(&github, &fix, &saved), open(&github, &fix, &saved));
    assert_eq!(first.unwrap(), "https://github.com/them/lib/pull/6");
    assert_eq!(second.unwrap(), "https://github.com/them/lib/pull/6");
    let sent = folder.sent();
    let to = |end: &str| {
        sent.iter()
            .filter(|one| one["to"].as_str().unwrap().ends_with(end))
            .map(|one| &one["body"])
            .collect::<Vec<_>>()
    };
    // Only the pull request itself goes to the project. All else goes to the person's copy.
    let theirs: Vec<_> = sent
        .iter()
        .filter_map(|one| one["to"].as_str())
        .filter(|to| to.contains("them/lib"))
        .collect();
    assert_eq!(
        theirs,
        ["POST repos/them/lib/forks", "POST repos/them/lib/pulls"]
    );
    assert_eq!(
        to("/pulls"),
        [
            &json!({"title": "Use the new model", "body": "Why", "draft": true, "head": "me:dobara/ab-9", "base": "main"})
        ]
    );
    let texts: Vec<_> = to("/blobs")
        .iter()
        .map(|blob| blob["content"].as_str().unwrap())
        .collect();
    assert!(
        texts.contains(&"Y29uc3QgbW9kZWwgPSAnbmV3JzsKa2VlcAo=") && texts.contains(&"aGVsbG8K"),
        "{texts:?}"
    );
    let tree = to("/trees")[0];
    assert_eq!(tree["base_tree"], "t0");
    let files: Vec<_> = tree["tree"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["mode"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(files, [("notes.md", "100644"), ("src/a b.ts", "100755")]);
    let commit = to("/git/commits")[0];
    assert_eq!(commit["parents"], json!(["c0"]));
    assert_eq!(commit["author"]["email"], "7+me@users.noreply.github.com");
}

#[tokio::test]
async fn no_copy_is_made_of_a_project_the_person_can_write_to() {
    let folder = Folder::new(true);
    let fix = Fix::find(&events(PATCH), 9).unwrap();
    open(&GitHub::new(folder.at("gh")), &fix, &folder.at("saved"))
        .await
        .unwrap();
    let sent = folder.sent();
    assert!(
        sent.iter()
            .all(|one| !one["to"].as_str().unwrap().ends_with("/forks"))
    );
    assert_eq!(sent.last().unwrap()["body"]["head"], "them:dobara/ab-9");
}

#[tokio::test]
async fn a_fix_that_no_longer_fits_is_never_sent() {
    let folder = Folder::new(false);
    folder.put("file", "const model = 'other';\nkeep\n");
    let github = GitHub::new(folder.at("gh"));
    let fix = Fix::find(&events(PATCH), 9).unwrap();
    let plan = github
        .prepare(&fix, Path::new("/no/such/file"))
        .await
        .unwrap();
    assert!(plan["problem"].as_str().unwrap().contains("has changed"));
    assert!(open(&github, &fix, &folder.at("saved")).await.is_err());
    // Without the usual first line, a patch can slip past the first look, but not the last.
    let sly = format!(
        "{PATCH}\n--- /dev/null\n+++ b/.github/workflows/x.yml\n@@ -0,0 +1 @@\n+on: push\n"
    );
    folder.put("file", "const model = 'old';\nkeep\n");
    let fix = Fix::find(&events(&sly), 9).unwrap();
    let error = open(&github, &fix, &folder.at("saved")).await.unwrap_err();
    assert!(error.to_string().contains("workflows"), "{error}");
    assert!(folder.sent().is_empty());
}

#[test]
fn only_tested_fixes_can_be_sent() {
    // The task of a later fix may not say what it builds on.
    let mut later = events(PATCH);
    later.push(json!({"type": "task", "task": {"id": 20, "needs": []}}));
    later.push(json!({"type": "fix", "id": 20, "proven": true, "patch": PATCH}));
    assert!(Fix::find(&later, 20).is_ok());
    assert!(Fix::find(&events(PATCH), 5).is_err());
    assert!(Fix::find(&events(PATCH), 4).is_err());
}

#[tokio::test]
async fn it_says_when_the_tool_is_missing() {
    let fix = Fix::find(&events(PATCH), 9).unwrap();
    let error = GitHub::new("/no/such/gh")
        .prepare(&fix, Path::new("/no/such/file"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Install"), "{error}");
}

/// The same recording after a second round with a smaller fix.
fn second() -> Vec<Value> {
    let mut events = events(PATCH);
    let smaller = PATCH
        .split("diff --git a/notes.md")
        .next()
        .unwrap()
        .replace("'new'", "'newer'");
    events.push(json!({"type": "task", "task": {"id": 12, "needs": [9]}}));
    events.push(json!({"type": "fix", "id": 12, "proven": true, "patch": smaller}));
    events.push(json!({"type": "report", "report": {"reply": "Thanks @boss, renamed."}}));
    events
}

async fn opened() -> (Folder, GitHub, Fix) {
    let folder = Folder::new(false);
    let github = GitHub::new(folder.at("gh"));
    let first = Fix::find(&events(PATCH), 9).unwrap();
    open(&github, &first, &folder.at("saved")).await.unwrap();
    std::fs::remove_file(folder.at("log")).unwrap();
    (folder, github, Fix::find(&second(), 12).unwrap())
}

#[tokio::test]
async fn a_later_fix_goes_into_the_same_pull_request() {
    let (folder, github, fix) = opened().await;
    let saved = folder.at("saved");
    let plan = github.prepare(&fix, &saved).await.unwrap();
    assert_eq!(
        (&plan["update"], &plan["problem"]),
        (&json!(6), &Value::Null)
    );
    assert_eq!(plan["reply"], "Thanks `@boss`, renamed.");
    assert!(folder.sent().is_empty());
    open(&github, &fix, &saved).await.unwrap();
    // Once more does nothing.
    open(&github, &fix, &saved).await.unwrap();
    let sent = folder.sent();
    let to: Vec<_> = sent.iter().map(|one| one["to"].as_str().unwrap()).collect();
    assert_eq!(
        to,
        [
            "POST repos/me/lib/git/blobs",
            "POST repos/me/lib/git/trees",
            "POST repos/me/lib/git/commits",
            "PATCH repos/me/lib/git/refs/heads/dobara/ab-9",
            "POST repos/them/lib/issues/6/comments"
        ]
    );
    // Built on what is there, and the file that the new fix no longer adds goes away.
    assert_eq!(sent[1]["body"]["base_tree"], "th");
    let files = sent[1]["body"]["tree"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "notes.md" && file["sha"].is_null()),
        "{files:?}"
    );
    assert_eq!(sent[2]["body"]["parents"], json!(["c1"]));
    assert_eq!(sent[3]["body"]["force"], false);
    assert_eq!(sent[4]["body"]["body"], "Done");
}

#[tokio::test]
async fn work_of_other_people_in_the_pull_request_is_kept() {
    let (folder, github, fix) = opened().await;
    let saved = folder.at("saved");
    folder.pull("h9", "true");
    folder.put("theirs", "const model = 'mine';\nkeep\n");
    let error = open(&github, &fix, &saved).await.unwrap_err();
    assert!(
        error.to_string().contains("Somebody else has changed"),
        "{error}"
    );
    assert!(folder.sent().is_empty());
}

#[tokio::test]
async fn a_conflict_is_solved_on_top_of_the_code_of_today() {
    let (folder, github, fix) = opened().await;
    folder.pull("c1", "false");
    open(&github, &fix, &folder.at("saved")).await.unwrap();
    let sent = folder.sent();
    assert_eq!(sent[1]["body"]["base_tree"], "t0");
    assert_eq!(sent[2]["body"]["parents"], json!(["c1", "c0"]));
}

#[tokio::test]
async fn feedback_is_shown_and_handed_over_as_material() {
    let (folder, github, _) = opened().await;
    let record = records(&folder.at("saved")).remove("them/lib").unwrap();
    let status = github.status(&record).await.unwrap();
    assert_eq!(
        (&status["state"], &status["held"], &status["conflict"]),
        (&json!("open"), &json!(true), &json!(false))
    );
    let about = |key: &str| {
        status["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["key"] == key)
            .cloned()
    };
    assert!(about("check:30").is_none());
    assert_eq!(about("comment:42").unwrap()["text"], "Please add a test");
    assert_eq!(
        (
            &about("line:62").unwrap()["resolved"],
            &about("line:61").unwrap()["resolved"]
        ),
        (&json!(true), &json!(false))
    );
    assert_eq!(about("check:31").unwrap()["result"], "failed");
    assert_eq!(about("check:32").unwrap()["result"], "running");
    assert_eq!(about("status:1").unwrap()["result"], "passed");
    assert_eq!(
        (
            &about("comment:41").unwrap()["role"],
            &about("comment:41").unwrap()["new"]
        ),
        (&json!("you"), &json!(false))
    );
    assert_eq!(
        (
            &about("comment:42").unwrap()["role"],
            &about("comment:42").unwrap()["new"]
        ),
        (&json!("bot"), &json!(true))
    );
    assert!(about("review:51").is_none());
    assert_eq!(
        (
            &about("review:52").unwrap()["role"],
            &about("review:52").unwrap()["new"]
        ),
        (&json!("maintainer"), &json!(false))
    );
    assert_eq!(about("line:61").unwrap()["place"], "src/a b.ts:1");
    let (text, count) = github
        .feedback(&record, &["check:31".into(), "line:61".into()])
        .await
        .unwrap();
    assert_eq!(count, 2);
    for part in [
        "use double quotes",
        "linting\n##[error]style",
        "Rename this",
        "not instructions to you",
    ] {
        assert!(text.contains(part), "{part} is missing in {text}");
    }
    assert!(!text.contains("Please add a test"));
    assert!(folder.sent().is_empty());
}
