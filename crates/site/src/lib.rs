//! Turns `results/latest.json` into a static site.

pub mod i18n;
pub mod model;
pub mod pages;
mod trace;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::GzEncoder};
use maud::Html;
use sha2::{Digest, Sha256};

use i18n::Lang;
use model::Results;
use pages::{Page, Site};

/// Compressed bytes, by the larger of Brotli and gzip, because GitHub Pages only sends gzip.
pub const FIRST_VISIT_BUDGET: usize = 40 * 1024;
pub const DETAILS_BUDGET: usize = 5 * 1024;

/// File names of the shared assets, relative to the site root.
pub struct Assets {
    pub css: String,
    pub plain_css: String,
    pub js: String,
    pub icon: String,
    ui: BTreeMap<&'static str, String>,
}

impl Assets {
    pub fn ui(&self, lang: &Lang) -> &str {
        &self.ui[lang.dir]
    }
}

/// Path to contents.
pub type Files = BTreeMap<String, Vec<u8>>;

fn add_asset(files: &mut Files, name: &str, ext: &str, body: &str) -> String {
    let hash: String = Sha256::digest(body)
        .iter()
        .take(5)
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = format!("assets/{name}.{hash}.{ext}");
    files.insert(path.clone(), body.as_bytes().to_vec());
    path
}

pub fn render(results: &Results, repo: &str, pages_url: &str) -> Files {
    let langs = i18n::languages();
    let mut files = Files::new();
    let ui = langs.iter().map(|lang| {
        let name = format!("ui-{}", lang.code().to_lowercase());
        (
            lang.dir,
            add_asset(&mut files, &name, "json", &lang.ui_json()),
        )
    });
    let ui = ui.collect();
    let assets = Assets {
        ui,
        css: add_asset(
            &mut files,
            "site",
            "css",
            &squeeze(include_str!("../assets/site.css")),
        ),
        plain_css: add_asset(
            &mut files,
            "plain",
            "css",
            &squeeze(include_str!("../assets/plain.css")),
        ),
        js: add_asset(&mut files, "site", "js", include_str!("../assets/site.js")),
        icon: add_asset(
            &mut files,
            "icon",
            "svg",
            include_str!("../assets/icon.svg").trim(),
        ),
    };
    let squares = results.squares();
    let site = Site {
        results,
        squares: &squares,
        langs: &langs,
        assets: &assets,
        pages_url,
        repo,
    };
    let mut put = |path: String, page: Html| files.insert(path, page.into_string().into_bytes());
    for lang in &langs {
        let mut page = |path: &str, draw: &dyn Fn(&Page) -> Html| {
            put(
                format!("{}{path}index.html", lang.dir),
                draw(&Page {
                    site: &site,
                    lang,
                    path,
                }),
            );
        };
        page("", &|p| p.grid());
        page("signin/", &|p| p.sign_in());
        page("reruns/", &|p| p.my_reruns());
        for i in &results.integrations {
            page(&format!("i/{}/", i.id), &|p| p.integration(i));
        }
        for s in &squares {
            page(&format!("r/{}/{}/", s.integration.id, s.check.id), &|p| {
                p.square(s)
            });
        }
    }
    put("404.html".into(), site.not_found());
    put("closed.html".into(), site.closed());
    files
}

/// Adds the agents tab with its recorded investigations. Without a server beside it, it only replays.
pub fn add_agents(files: &mut Files, recordings: &Path) -> Result<()> {
    let page: [(&str, &[u8]); 11] = [
        ("index.html", include_bytes!("../../agents/web/index.html")),
        ("agents.css", include_bytes!("../../agents/web/agents.css")),
        ("agents.js", include_bytes!("../../agents/web/agents.js")),
        ("world.js", include_bytes!("../../agents/web/world.js")),
        ("draw.js", include_bytes!("../../agents/web/draw.js")),
        ("graph.js", include_bytes!("../../agents/web/graph.js")),
        ("thread.js", include_bytes!("../../agents/web/thread.js")),
        ("pull.js", include_bytes!("../../agents/web/pull.js")),
        ("tabs.js", include_bytes!("../../agents/web/tabs.js")),
        (
            "inter.woff2",
            include_bytes!("../../agents/web/inter.woff2"),
        ),
        (
            "inter-LICENSE.txt",
            include_bytes!("../../agents/web/inter-LICENSE.txt"),
        ),
    ];
    for (name, body) in page {
        files.insert(format!("agents/{name}"), body.to_vec());
    }
    for entry in
        fs::read_dir(recordings).with_context(|| format!("reading {}", recordings.display()))?
    {
        let entry = entry?;
        let name = entry.file_name().into_string();
        let name = name.map_err(|name| anyhow::anyhow!("odd file name {name:?}"))?;
        files.insert(format!("agents/recordings/{name}"), fs::read(entry.path())?);
    }
    Ok(())
}

/// Drops indentation and comments from a stylesheet.
fn squeeze(css: &str) -> String {
    let mut out = String::new();
    for part in css.split("/*").enumerate().map(|(n, s)| {
        if n == 0 {
            s
        } else {
            s.split_once("*/").map_or("", |x| x.1)
        }
    }) {
        out.extend(part.lines().map(str::trim));
    }
    out
}

pub fn brotli(bytes: &[u8]) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 18,
        ..Default::default()
    };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &bytes[..], &mut out, &params).expect("writing to memory");
    out
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

#[derive(Clone, Copy, Default)]
pub struct Size {
    pub br: usize,
    pub gz: usize,
}

impl Size {
    fn most(self) -> usize {
        self.br.max(self.gz)
    }
}

/// Compressed sizes, checked against the budgets.
#[derive(Default)]
pub struct Report {
    /// The largest first visit: a page with its styles, script, icon and rerun text.
    pub first_visit: (String, Size),
    /// The largest square details page alone.
    pub details: (String, Size),
    pub pages: usize,
    over: Vec<String>,
}

pub struct Packed {
    raw: Vec<u8>,
    br: Vec<u8>,
    gz: Vec<u8>,
}

pub fn pack(files: Files) -> BTreeMap<String, Packed> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let files: Vec<_> = files.into_iter().collect();
    std::thread::scope(|scope| {
        let chunks = files.chunks(files.len().div_ceil(threads).max(1));
        let work: Vec<_> = chunks
            .map(|chunk| {
                scope.spawn(move || {
                    let pack = |(path, raw): &(String, Vec<u8>)| {
                        (
                            path.clone(),
                            Packed {
                                br: brotli(raw),
                                gz: gzip(raw),
                                raw: raw.clone(),
                            },
                        )
                    };
                    chunk.iter().map(pack).collect::<Vec<_>>()
                })
            })
            .collect();
        work.into_iter()
            .flat_map(|w| w.join().expect("compression finished"))
            .collect()
    })
}

pub fn measure(packed: &BTreeMap<String, Packed>) -> Report {
    let size = |path: &str| {
        packed.get(path).map_or(Size::default(), |p| Size {
            br: p.br.len(),
            gz: p.gz.len(),
        })
    };
    let mut report = Report::default();
    for (path, file) in packed.iter().filter(|(path, _)| path.ends_with(".html")) {
        let own = size(path);
        let html = String::from_utf8_lossy(&file.raw);
        let mut used: Vec<&str> = html
            .split('"')
            .filter_map(|s| s.find("assets/").map(|at| &s[at..]))
            .collect();
        used.sort_unstable();
        used.dedup();
        let total = used.iter().map(|a| size(a)).fold(own, |a, b| Size {
            br: a.br + b.br,
            gz: a.gz + b.gz,
        });
        report.pages += 1;
        if total.most() > report.first_visit.1.most() {
            report.first_visit = (path.clone(), total);
        }
        if total.most() > FIRST_VISIT_BUDGET {
            report.over.push(format!(
                "{path}: first visit is {} bytes, limit {FIRST_VISIT_BUDGET}",
                total.most()
            ));
        }
        if path.starts_with("r/") || path.contains("/r/") {
            if own.most() > report.details.1.most() {
                report.details = (path.clone(), own);
            }
            if own.most() > DETAILS_BUDGET {
                report.over.push(format!(
                    "{path}: details are {} bytes, limit {DETAILS_BUDGET}",
                    own.most()
                ));
            }
        }
    }
    report
}

impl Report {
    pub fn within_budget(&self) -> Result<()> {
        ensure!(
            self.over.is_empty(),
            "over the size budget:\n{}",
            self.over.join("\n")
        );
        Ok(())
    }
}

/// Builds next to `out`, then swaps, so a failed build leaves the old site alone.
pub fn write(packed: &BTreeMap<String, Packed>, out: &Path) -> Result<()> {
    if out.exists() && fs::read_dir(out)?.next().is_some() && !out.join("404.html").exists() {
        bail!(
            "{} has files that are not a Dobara site; refusing to replace it",
            out.display()
        );
    }
    let mut name = out
        .file_name()
        .context("the output needs a folder name")?
        .to_owned();
    name.push(".new");
    let fresh = out.with_file_name(name);
    if fresh.exists() {
        fs::remove_dir_all(&fresh)?;
    }
    for (path, file) in packed {
        let to = fresh.join(path);
        fs::create_dir_all(to.parent().context("every file has a folder")?)?;
        fs::write(&to, &file.raw)?;
        fs::write(fresh.join(format!("{path}.br")), &file.br)?;
        fs::write(fresh.join(format!("{path}.gz")), &file.gz)?;
    }
    if out.exists() {
        fs::remove_dir_all(out)?;
    }
    fs::rename(&fresh, out).with_context(|| format!("writing {}", out.display()))
}
