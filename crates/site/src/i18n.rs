//! Interface text, one JSON file per language.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::model::Check;

#[derive(Deserialize)]
struct File {
    /// Text the pages are built from.
    page: BTreeMap<String, String>,
    /// Text the browser loads only when reruns are available.
    ui: BTreeMap<String, String>,
}

pub struct Lang {
    /// Folder under the site root, empty for English.
    pub dir: &'static str,
    file: File,
}

const FILES: [(&str, &str); 4] = [
    ("", include_str!("../i18n/en.json")),
    ("hi/", include_str!("../i18n/hi.json")),
    ("hinglish/", include_str!("../i18n/hi-Latn.json")),
    ("ta/", include_str!("../i18n/ta.json")),
];

pub fn languages() -> Vec<Lang> {
    let parse = |(dir, json)| Lang {
        dir,
        file: serde_json::from_str(json).expect("language file is valid"),
    };
    FILES.into_iter().map(parse).collect()
}

impl Lang {
    pub fn t(&self, key: &str) -> &str {
        self.file
            .page
            .get(key)
            .unwrap_or_else(|| panic!("no text for {key}"))
    }

    pub fn fill(&self, key: &str, values: &[(&str, &str)]) -> String {
        let mut text = self.t(key).to_owned();
        for (name, value) in values {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }

    pub fn code(&self) -> &str {
        self.t("lang.code")
    }

    pub fn ui_json(&self) -> String {
        serde_json::to_string(&self.file.ui).expect("strings serialise")
    }

    /// A check's text in this language, or the English from the results file.
    /// `field` is `title`, `question` or `why`.
    pub fn check<'a>(&'a self, check: &'a Check, field: &str) -> &'a str {
        let english = match field {
            "title" => &check.title,
            "question" => &check.question,
            _ => &check.why,
        };
        let key = format!("check.{}.{field}", check.id);
        self.file.page.get(&key).unwrap_or(english)
    }

    /// A readable name for the APIs we know; model names stay as they are.
    pub fn variant<'a>(&'a self, id: &'a str) -> &'a str {
        self.file
            .page
            .get(&format!("variant.{id}"))
            .map_or(id, String::as_str)
    }

    /// `2026-12-27T10:15:00Z` as `27 Dec 2026, 10:15 UTC`. Anything unexpected is shown as it is.
    pub fn date(&self, rfc3339: &str) -> String {
        self.try_date(rfc3339).unwrap_or_else(|| rfc3339.to_owned())
    }

    fn try_date(&self, s: &str) -> Option<String> {
        let year = s.get(0..4)?;
        let month: usize = s.get(5..7)?.parse().ok()?;
        let day: u8 = s.get(8..10)?.parse().ok()?;
        let time = s.get(11..16)?;
        let month = self.t("months").split(' ').nth(month.checked_sub(1)?)?;
        let rest = s
            .get(19..)?
            .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
        let zone = if matches!(rest, "Z" | "+00:00") {
            "UTC"
        } else {
            rest
        };
        Some(format!("{day} {month} {year}, {time} {zone}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<_> = text
            .split('{')
            .skip(1)
            .filter_map(|s| s.split('}').next())
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn every_language_has_the_same_text_and_placeholders() {
        let all = languages();
        let english = &all[0].file;
        for lang in &all[1..] {
            for (theirs, ours) in [
                (&lang.file.page, &english.page),
                (&lang.file.ui, &english.ui),
            ] {
                for (key, text) in ours {
                    let other = theirs
                        .get(key)
                        .unwrap_or_else(|| panic!("{} lacks {key}", lang.dir));
                    assert!(!other.trim().is_empty(), "{} {key} is empty", lang.dir);
                    assert_eq!(
                        placeholders(text),
                        placeholders(other),
                        "{} {key}",
                        lang.dir
                    );
                }
                for key in theirs.keys() {
                    assert!(
                        ours.contains_key(key) || key.starts_with("check."),
                        "{} extra {key}",
                        lang.dir
                    );
                }
            }
            assert_eq!(lang.t("months").split(' ').count(), 12, "{}", lang.dir);
        }
    }

    #[test]
    fn dates() {
        let en = &languages()[0];
        assert_eq!(en.date("2026-12-27T10:15:00Z"), "27 Dec 2026, 10:15 UTC");
        assert_eq!(
            en.date("2026-01-02T03:04:05.678+00:00"),
            "2 Jan 2026, 03:04 UTC"
        );
        assert_eq!(
            en.date("2026-01-02T03:04:05+05:30"),
            "2 Jan 2026, 03:04 +05:30"
        );
        assert_eq!(en.date("soon"), "soon");
        assert_eq!(en.date("2026-13-02T03:04:05Z"), "2026-13-02T03:04:05Z");
    }
}
