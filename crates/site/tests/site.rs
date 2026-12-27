use std::fs;

use dobara_site::model::Results;
use dobara_site::{Files, measure, pack, render, write};

const REPO: &str = "https://github.com/example/dobara";
const PAGES: &str = "https://example.github.io/dobara/";

fn sample() -> String {
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/sample.json")).unwrap()
}

fn build(json: &str) -> Files {
    render(&Results::parse(json).unwrap(), REPO, PAGES)
}

fn pages(files: &Files) -> impl Iterator<Item = (&str, &str)> {
    let html = files.iter().filter(|(path, _)| path.ends_with(".html"));
    html.map(|(path, bytes)| (path.as_str(), std::str::from_utf8(bytes).unwrap()))
}

/// Values of an attribute, in order.
fn attrs<'a>(html: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!(" {name}=\"");
    html.split(&open)
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .collect()
}

/// Follows a relative link the way a browser would.
fn resolve(from: &str, link: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in link.split('/') {
        match part {
            "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[test]
fn every_page_exists_in_every_language() {
    let files = build(&sample());
    for (dir, lang) in [
        ("", "en"),
        ("hi/", "hi"),
        ("hinglish/", "hi-Latn"),
        ("ta/", "ta"),
    ] {
        for page in [
            "",
            "signin/",
            "reruns/",
            "i/mastiff/",
            "r/mastiff/reconnect/",
            "r/bridgework/models/",
        ] {
            let html = std::str::from_utf8(&files[&format!("{dir}{page}index.html")]).unwrap();
            assert!(
                html.contains(&format!("<html lang=\"{lang}\">")),
                "{dir}{page}"
            );
        }
    }
    assert_eq!(pages(&files).count(), 4 * (3 + 13 + 13 * 7) + 2);
}

#[test]
fn internal_links_lead_somewhere() {
    let mut files = build(&sample());
    dobara_site::add_agents(&mut files, "../agents/recordings".as_ref()).unwrap();
    for (path, html) in pages(&files).filter(|(path, _)| path.contains("index.html")) {
        for link in attrs(html, "href")
            .into_iter()
            .chain(attrs(html, "src"))
            .chain(attrs(html, "data-ui"))
        {
            if link.starts_with("https://") || link == "data:," {
                continue;
            }
            if let Some(id) = link.strip_prefix('#') {
                assert!(html.contains(&format!("id=\"{id}\"")), "{path}: {link}");
                continue;
            }
            let mut target =
                resolve(path, link).unwrap_or_else(|| panic!("{path}: {link} leaves the site"));
            if target.is_empty() || target.ends_with('/') {
                target.push_str("index.html");
            }
            assert!(files.contains_key(&target), "{path}: {link} is broken");
        }
    }
}

#[test]
fn pages_work_under_a_strict_policy() {
    for (path, html) in pages(&build(&sample())) {
        assert!(!html.contains("<style"), "{path}");
        assert!(!html.contains("style=\""), "{path}");
        let handler = |rest: &str| {
            rest.trim_start_matches(|c: char| c.is_ascii_lowercase())
                .starts_with("=\"")
        };
        assert!(
            !html.split(" on").skip(1).any(handler),
            "{path}: inline handler"
        );
        assert!(!html.contains("javascript:"), "{path}");
        assert!(!html.contains("http://"), "{path}");
        for script in html.split("<script").skip(1) {
            assert!(script.contains("></script>"), "{path}: inline script");
            assert!(
                script.split('>').next().unwrap().contains(" src=\""),
                "{path}: inline script"
            );
        }
    }
}

#[test]
fn upstream_text_is_escaped() {
    let files = build(&sample());
    let html = std::str::from_utf8(&files["r/parrot-voice/errors/index.html"]).unwrap();
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(html.contains("A link that is not https is shown as plain text"));
}

#[test]
fn sample_data_is_labelled_on_every_page() {
    let banner = "class=\"sample\"";
    for (path, html) in pages(&build(&sample())).filter(|(path, _)| path.ends_with("index.html")) {
        assert!(html.contains(banner), "{path}");
    }
    let real = sample().replace("\"sample\": true", "\"sample\": false");
    assert!(pages(&build(&real)).all(|(_, html)| !html.contains(banner)));
}

#[test]
fn a_site_without_results_says_so() {
    let files = build(r#"{"generated_at":"2026-12-27T10:15:00Z"}"#);
    let html = std::str::from_utf8(&files["index.html"]).unwrap();
    assert!(html.contains("No results yet"));
    assert!(!html.contains("<table"));
}

#[test]
fn unsafe_or_repeated_input_is_refused() {
    let one = |id: &str, results: &str| {
        format!(
            r#"{{"generated_at":"x","integrations":[{{"id":"{id}","name":"n","language":"node","repo":"","release":"1","main":null}}],
            "checks":[{{"id":"c","title":"","question":"","why":""}}],"results":[{results}]}}"#
        )
    };
    let result = r#"{"integration":"a","check":"c","variant":null,"target":"release","state":"works","basis":"docs"}"#;
    assert!(Results::parse(&one("a", result)).is_ok());
    assert!(Results::parse(&one("../a", "")).is_err());
    assert!(Results::parse(&one("a", &format!("{result},{result}"))).is_err());
    assert!(Results::parse(&one("b", result)).is_err());
    assert!(Results::parse(&one("a", &result.replace("works", "great"))).is_err());
}

#[test]
fn sample_fits_the_budget_and_a_bloated_page_does_not() {
    let report = measure(&pack(build(&sample())));
    report.within_budget().unwrap();
    assert!(report.first_visit.1.br > 0 && report.details.1.gz > 0);

    // Text that hardly compresses: a long run of hashed numbers.
    let noise: String = (0..3000u64)
        .map(|n| format!("{:x} ", n.wrapping_mul(0x9e37_79b9_7f4a_7c15)))
        .collect();
    let bloated = format!(
        r#"{{"generated_at":"x","integrations":[{{"id":"a","name":"n","language":"node","repo":"","release":"1","main":null}}],
        "checks":[{{"id":"c","title":"","question":"","why":""}}],"results":[{{"integration":"a","check":"c","variant":null,
        "target":"release","state":"works","basis":"docs","summary":"{noise}"}}]}}"#
    );
    let error = measure(&pack(build(&bloated)))
        .within_budget()
        .unwrap_err()
        .to_string();
    assert!(error.contains("r/a/c/index.html: details are"), "{error}");
}

#[test]
fn replaces_an_old_site_but_never_other_files() {
    let base = std::env::temp_dir().join(format!("dobara-site-test-{}", std::process::id()));
    let out = base.join("dist");
    let packed = pack(build(r#"{"generated_at":"2026-12-27T10:15:00Z"}"#));
    write(&packed, &out).unwrap();
    fs::write(out.join("old.html"), "old").unwrap();
    write(&packed, &out).unwrap();
    assert!(!out.join("old.html").exists());
    for file in ["index.html", "index.html.br", "index.html.gz"] {
        assert!(out.join(file).exists(), "{file}");
    }

    let other = base.join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("notes.txt"), "mine").unwrap();
    assert!(write(&packed, &other).is_err());
    assert!(other.join("notes.txt").exists());
    fs::remove_dir_all(&base).unwrap();
}
