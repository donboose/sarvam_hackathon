//! Every page, as HTML. Maud escapes all text and attribute values.

use std::collections::BTreeMap;

use maud::{DOCTYPE, Html, html};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::i18n::Lang;
use crate::model::*;
use crate::{Assets, trace};

const SYMBOLS: &str = include_str!("../assets/symbols.svg");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; \
    connect-src 'self'; form-action 'self'; base-uri 'none'";

pub struct Site<'a> {
    pub results: &'a Results,
    pub squares: &'a [Square<'a>],
    pub langs: &'a [Lang],
    pub assets: &'a Assets,
    /// Where the GitHub Pages copy lives, ending in a slash.
    pub pages_url: &'a str,
    pub repo: &'a str,
}

/// One page in one language. `path` is the same in every language and ends in a slash, or is empty.
pub struct Page<'a> {
    pub site: &'a Site<'a>,
    pub lang: &'a Lang,
    pub path: &'a str,
}

fn symbol(id: &str) -> Html {
    html! { svg.i aria-hidden="true" { use href={ "#" (id) } {} } }
}

fn mark() -> Html {
    html! {
        svg.logo viewBox="0 0 24 24" aria-hidden="true" {
            path d="M20 9A8.5 8.5 0 0 0 3.9 9.5M4 15a8.5 8.5 0 0 0 16.1-.5" {}
            circle cx="12" cy="12" r="2.5" {}
        }
    }
}

fn language_name(id: &str) -> &str {
    match id {
        "python" => "Python",
        "node" => "Node",
        "go" => "Go",
        other => other,
    }
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// A link when the address is a safe https one, plain text otherwise.
fn link(url: &str, text: &str) -> Html {
    html! {
        @if let Some(url) = https(url) { a href=(url) rel="noopener nofollow" { (text) } }
        @else { (text) }
    }
}

impl Page<'_> {
    fn t(&self, key: &str) -> &str {
        self.lang.t(key)
    }

    /// Relative path from this page to the site root.
    fn root(&self) -> String {
        let depth = (self.lang.dir.matches('/').count()) + self.path.matches('/').count();
        if depth == 0 {
            "./".into()
        } else {
            "../".repeat(depth)
        }
    }

    fn home(&self) -> String {
        format!("{}{}", self.root(), self.lang.dir)
    }

    fn state(&self, state: State) -> Html {
        html! { span.s.(state.id()) { (symbol(state.id())) (self.t(&format!("state.{}", state.id()))) } }
    }

    fn count(&self, square: &Square) -> Option<String> {
        let (n, total) = square.count?;
        Some(self.lang.fill(
            "count.of",
            &[("n", &n.to_string()), ("total", &total.to_string())],
        ))
    }

    fn layout(&self, title: &str, about: &str, body: Html) -> Html {
        let root = self.root();
        let assets = self.site.assets;
        html! {
            (DOCTYPE)
            html lang=(self.lang.code()) {
                head {
                    meta charset="utf-8";
                    meta http-equiv="Content-Security-Policy" content=(CSP);
                    meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                    meta name="color-scheme" content="light dark";
                    meta name="theme-color" content="#e2ebf8" media="(prefers-color-scheme: light)";
                    meta name="theme-color" content="#0c121e" media="(prefers-color-scheme: dark)";
                    title { (title) @if !self.path.is_empty() { " | Dobara" } }
                    meta name="description" content=(about);
                    link rel="stylesheet" href={ (root) (assets.css) };
                    link rel="icon" type="image/svg+xml" href={ (root) (assets.icon) };
                    script defer src={ (root) (assets.js) } data-ui={ (root) (assets.ui(self.lang)) } {}
                }
                body {
                    svg.defs aria-hidden="true" { (Html::from_already_escaped_const(SYMBOLS)) }
                    a.skip href="#main" { (self.t("skip")) }
                    header.bar {
                        div.wide {
                            a.brand href=(self.home()) { (mark()) "Dobara" }
                            a href={ (root) "agents/" } { (self.t("nav.agents")) }
                            div #account hidden data-home=(self.home()) {}
                            details.langs {
                                summary { span.vh { (self.t("nav.language")) ": " } (self.t("lang.name")) }
                                ul {
                                    @for lang in self.site.langs {
                                        li { a href={ (root) (lang.dir) (self.path) } lang=(lang.code()) hreflang=(lang.code())
                                            aria-current=[(lang.dir == self.lang.dir).then_some("page")] { (lang.t("lang.name")) } }
                                    }
                                }
                            }
                        }
                    }
                    @if self.site.results.sample { aside.sample { (self.t("sample")) } }
                    main #main tabindex="0" { (body) }
                    footer {
                        p { (self.t("footer.unofficial")) }
                        p { a href=(self.site.repo) { (self.t("footer.source")) } }
                    }
                }
            }
        }
    }

    fn crumbs(&self, integration: Option<&Integration>) -> Html {
        html! {
            nav.crumbs {
                a href=(self.home()) { (self.t("nav.all")) }
                @if let Some(i) = integration { a href={ (self.home()) "i/" (i.id) "/" } { (i.name) } }
            }
        }
    }

    pub fn grid(&self) -> Html {
        let about = self.t("home.lede");
        let title = self.t("home.title");
        let results = self.site.results;
        let intro = html! { div.intro { h1 { (title) } p.lede { (about) } } p #notice role="status" hidden {} };
        if results.results.is_empty() {
            let body = html! {
                (intro)
                div.empty { (symbol("untested")) h2 { (self.t("home.empty_title")) } p { (self.t("home.empty")) } }
                (self.explain())
            };
            return self.layout(title, about, body);
        }
        let body = html! {
            (intro)
            (self.filters())
            div.gridbox { (self.table()) (self.list()) }
            p.updated { time datetime=(results.generated_at) { (self.lang.fill("home.updated", &[("date", &self.lang.date(&results.generated_at))])) } }
            div.empty #none hidden { p { (self.t("home.none")) } button.plain type="button" { (self.t("home.clear")) } }
            (self.explain())
        };
        self.layout(title, about, body)
    }

    /// Plain checkboxes and radio buttons; the stylesheet does the filtering.
    fn filters(&self) -> Html {
        let mut languages: Vec<&str> = self
            .site
            .results
            .integrations
            .iter()
            .map(|i| i.language.as_str())
            .collect();
        languages.sort_unstable();
        languages.dedup();
        html! {
            form.filters autocomplete="off" {
                fieldset {
                    legend.vh { (self.t("home.filter_state")) }
                    @for state in State::ALL {
                        @let n = self.site.squares.iter().filter(|s| s.state == state).count();
                        @if n > 0 {
                            label.chip.(state.id()) {
                                input type="checkbox" id={ "f-" (state.id()) };
                                (symbol(state.id())) span { (self.t(&format!("state.{}", state.id()))) } " " b { (n) }
                            }
                        }
                    }
                }
                @if languages.iter().all(|l| ["go", "node", "python"].contains(l)) && languages.len() > 1 {
                    fieldset.seg {
                        legend.vh { (self.t("home.filter_language")) }
                        label { input type="radio" name="l" checked; span { (self.t("home.all")) } }
                        @for l in languages { label { input type="radio" name="l" id={ "l-" (l) }; span { (language_name(l)) } } }
                    }
                }
                p.vh #shown role="status" data-text=(self.t("home.shown")) {}
            }
        }
    }

    fn row(&self, i: &Integration) -> impl Iterator<Item = &Square<'_>> {
        self.site
            .squares
            .iter()
            .filter(move |s| s.integration.id == i.id)
    }

    fn table(&self) -> Html {
        let Results {
            integrations,
            checks,
            ..
        } = self.site.results;
        html! {
            table.grid aria-describedby="keys" {
                caption.vh { (self.t("home.title")) }
                thead { tr {
                    th scope="col" { (self.t("home.integration")) }
                    @for c in checks { th scope="col" { (self.lang.check(c, "title")) } }
                } }
                tbody {
                    @for i in integrations {
                        tr.row data-l=(i.language) {
                            th scope="row" { a href={ "i/" (i.id) "/" } { span { (i.name) } small { (language_name(&i.language)) " " (i.release) } } }
                            @for s in self.row(i) { td.c.(s.state.id()) { (self.square_link(s, false)) } }
                        }
                    }
                }
            }
            p.vh #keys { (self.t("home.keys")) }
        }
    }

    fn square_link(&self, s: &Square, name_check: bool) -> Html {
        let count = self.count(s);
        let check = self.lang.check(s.check, "title");
        let state = format!("state.{}", s.state.id());
        html! {
            a href={ "r/" (s.integration.id) "/" (s.check.id) "/" } {
                @if name_check { span.n { (check) } }
                @else { span.vh { (s.integration.name) ", " (check) ": " } }
                (symbol(s.state.id()))
                span.t { (self.t(if s.state == State::Na { "state.na.short" } else { &state })) @if let Some(count) = count { " " small { (count) } } }
            }
        }
    }

    /// The phone layout: problems first, everything else folded away.
    fn list(&self) -> Html {
        let quiet = |s: &&Square| matches!(s.state, State::Works | State::Untested | State::Na);
        let item = |s: &Square| html! { li.c.(s.state.id()) { (self.square_link(s, true)) } };
        html! {
            div.list {
                @for i in &self.site.results.integrations {
                    section.row data-l=(i.language) {
                        h2 { a href={ "i/" (i.id) "/" } { span { (i.name) } small { (language_name(&i.language)) " " (i.release) } } }
                        ul { @for s in self.row(i).filter(|s| !quiet(s)) { (item(s)) } }
                        @if self.row(i).any(|s| quiet(&s)) {
                            details {
                                summary {
                                    @for state in [State::Works, State::Untested, State::Na] {
                                        @let n = self.row(i).filter(|s| s.state == state).count();
                                        @if n > 0 { span { (self.t(&format!("state.{}", state.id()))) " " (n) } }
                                    }
                                }
                                ul { @for s in self.row(i).filter(quiet) { (item(s)) } }
                            }
                        }
                    }
                }
            }
        }
    }

    fn explain(&self) -> Html {
        html! {
            div.explain {
                section {
                    h2 { (self.t("home.legend")) }
                    dl { @for state in State::ALL {
                        div { dt { (self.state(state)) } dd { (self.t(&format!("state.{}.about", state.id()))) } }
                    } }
                    p.note { (self.t("home.count")) }
                }
                section {
                    h2 { (self.t("home.how")) }
                    ol { @for n in 1..=3 { li { (self.t(&format!("home.how{n}"))) } } }
                }
                @if !self.site.results.checks.is_empty() {
                    section.wideband {
                        h2 { (self.t("home.checks")) }
                        dl { @for c in &self.site.results.checks {
                            div { dt { (self.lang.check(c, "title")) } dd { (self.lang.check(c, "question")) } }
                        } }
                    }
                }
            }
        }
    }

    pub fn integration(&self, i: &Integration) -> Html {
        let title = &i.name;
        let main = i.main.as_deref();
        let repo = i.repo.trim_end_matches('/');
        let body = html! {
            (self.crumbs(None))
            h1 { (i.name) }
            dl.facts {
                div { dt { (self.t("integration.language")) } dd { (language_name(&i.language)) } }
                div { dt { (self.t("integration.release")) } dd { (i.release) } }
                div { dt { (self.t("integration.main")) } dd {
                    @match main { Some(sha) => (link(&commit(repo, sha), short(sha))), None => (self.t("integration.none")) }
                } }
                @if let Some(url) = https(&i.repo) {
                    div { dt { (self.t("integration.source")) } dd { a href=(url) rel="noopener nofollow" { (url.trim_start_matches("https://")) } } }
                }
            }
            h2.vh { (self.t("integration.checks")) }
            ul.checks {
                @for s in self.row(i) {
                    li { a href={ (self.home()) "r/" (i.id) "/" (s.check.id) "/" } {
                        span.n { b { (self.lang.check(s.check, "title")) } span { (self.lang.check(s.check, "question")) } }
                        span.t { (self.state(s.state)) @if let Some(count) = self.count(s) { small { (count) } } }
                    } }
                }
            }
        };
        self.layout(title, self.t("home.lede"), body)
    }

    pub fn square(&self, s: &Square) -> Html {
        let i = s.integration;
        let check = self.lang.check(s.check, "title");
        let question = self.lang.check(s.check, "question");
        let command = format!("cargo run --release -- test {} {}", i.id, s.check.id);
        let split = s.parts.iter().any(|p| p.variant.is_some());
        let body = html! {
            (self.crumbs(Some(i)))
            div.head {
                h1 { (check) " " span { (self.lang.fill("square.in", &[("name", &i.name)])) } }
                p.lede { (question) }
            }
            @if split {
                p.note { (self.t("square.variants_note")) }
                @let worst = s.parts.iter().position(|p| p.state == s.state);
                @for (n, part) in s.parts.iter().enumerate() {
                    details.part open[Some(n) == worst] {
                        summary { h2 { (part.variant.map_or(check, |v| self.lang.variant(v))) } (self.state(part.state)) }
                        (self.part(i, part, None))
                    }
                }
            } @else {
                section.part {
                    @if let Some(part) = s.parts.first() { (self.part(i, part, Some(self.t("square.what")))) } @else { (self.state(State::Untested)) }
                }
            }
            div.after {
                @if s.state != State::Na {
                    section #rerun hidden data-integration=(i.id) data-check=(s.check.id) data-variants=(self.variants(s)) data-main=[i.main.as_ref().map(|_| "")] {}
                }
                section {
                    h2 { (self.t("square.why")) }
                    p { (self.lang.check(s.check, "why")) }
                }
                section {
                    h2 { (self.t("square.upstream")) }
                    (self.upstream(s))
                }
                section {
                    h2 { (self.t("square.command")) }
                    p { (self.t("square.command_note")) }
                    div.cmd { code tabindex="0" { (command) } button.plain type="button" data-copy=(self.t("square.copied")) hidden { (self.t("square.copy")) } }
                }
                section.report {
                    a.wrong href=(self.wrong(s)) { (self.t("square.wrong")) }
                    p { (self.t("square.wrong_note")) }
                }
            }
        };
        self.layout(&format!("{}: {check}", i.name), question, body)
    }

    fn part(&self, i: &Integration, part: &Part, head: Option<&str>) -> Html {
        let release = self.lang.fill("square.release", &[("version", &i.release)]);
        let sha = i.main.as_deref().map(short);
        let main = self
            .lang
            .fill("square.main", &[("version", sha.unwrap_or_default())]);
        let same = match (part.release, part.main) {
            (Some(r), Some(m)) => r.state == m.state && r.summary == m.summary,
            _ => false,
        };
        let runs = [(release, part.release), (main, part.main.filter(|_| !same))];
        let shown: Vec<_> = runs
            .iter()
            .filter_map(|(name, run)| Some((name, (*run)?)))
            .collect();
        let replay = shown.iter().any(|(_, r)| r.timeline.len() > 1);
        html! {
            @if replay || head.is_some() {
                div.play {
                    @if let Some(head) = head { h2 { (head) } }
                    @if replay { button.main type="button" data-replay=(self.t("square.stop")) hidden { (self.t("square.replay")) } }
                }
            }
            div.runs {
                @for (name, run) in &shown { (self.run(name, run)) }
            }
            div.under {
                @if same { p { (self.lang.fill("square.same", &[("version", sha.unwrap_or_default())])) } }
                @else if i.main.is_none() { p { (self.t("square.no_main")) } }
                @if let Some((_, run)) = shown.iter().find(|(_, r)| r.runs > 0) {
                    p {
                        (self.t(match run.basis { Basis::Recorded => "square.basis.recorded", Basis::Docs => "square.basis.docs" }))
                        " " (self.lang.fill("square.runs", &[("n", &run.runs.to_string())]))
                    }
                }
            }
        }
    }

    fn run(&self, name: &str, run: &Outcome) -> Html {
        let (events, dropped) = trace::shorten(&run.timeline);
        let start = events.first().map_or(0, |e| e.ms);
        let end = events.last().map_or(0, |e| e.ms - start);
        html! {
            article.run {
                h3 { (name) }
                p.verdict { (self.state(run.state.into())) }
                p.summary lang="en" { (run.summary) }
                @if events.len() > 1 { (trace::draw(self.lang, &events)) }
                @if !events.is_empty() {
                    ol.log {
                        @for e in &events {
                            li data-ms=(e.ms) {
                                span.ms { (trace::moment(self.lang, e.ms - start, end)) }
                                span.who { (trace::who(self.lang, e.who)) }
                                @match e.kind {
                                    Kind::Info => { span {} },
                                    Kind::Bad => { span.bad { (symbol("broken")) span.vh { (self.t("kind.bad")) ": " } } },
                                    Kind::Good => { span.good { (symbol("works")) span.vh { (self.t("kind.good")) ": " } } },
                                }
                                span.what lang="en" { (e.text) }
                            }
                        }
                    }
                }
                @if dropped > 0 { p.note { (self.lang.fill("square.dropped", &[("n", &dropped.to_string())])) } }
            }
        }
    }

    /// Variants that can be rerun and their names, as JSON pairs.
    fn variants(&self, s: &Square) -> String {
        let can = s
            .parts
            .iter()
            .filter(|p| p.state != State::Na)
            .filter_map(|p| p.variant);
        let pairs: Vec<_> = can.map(|v| (v, self.lang.variant(v))).collect();
        serde_json::to_string(&pairs).expect("names serialise")
    }

    fn upstream(&self, s: &Square) -> Html {
        let mut links: Vec<&Upstream> = Vec::new();
        for up in s
            .parts
            .iter()
            .flat_map(|p| [p.release, p.main])
            .flatten()
            .flat_map(|r| &r.upstream)
        {
            if !links.contains(&up) {
                links.push(up);
            }
        }
        let kind = |k| {
            self.t(match k {
                UpstreamKind::Issue => "up.issue",
                UpstreamKind::Pr => "up.pr",
            })
        };
        let state = |s| {
            self.t(match s {
                UpstreamState::Open => "up.open",
                UpstreamState::Merged => "up.merged",
                UpstreamState::Closed => "up.closed",
            })
        };
        html! {
            @if links.is_empty() { p { (self.t("square.no_upstream")) } }
            @else { ul.up { @for up in links {
                li { span lang="en" { (link(&up.url, &up.title)) } small { (kind(up.kind)) ", " (state(up.state)) } }
            } } }
        }
    }

    /// A new GitHub issue with the square's details filled in.
    fn wrong(&self, s: &Square) -> String {
        let i = s.integration;
        let title = format!("Wrong result: {}, {}", i.id, s.check.id);
        let body = format!(
            "Integration: {} {}\nCheck: {}\nShown as: {}\nResults from: {}\n\nWhat should it say, and how can we see it?\n",
            i.name,
            i.release,
            s.check.id,
            s.state.id(),
            self.site.results.generated_at
        );
        let encode = |text: &str| utf8_percent_encode(text, NON_ALPHANUMERIC).to_string();
        format!(
            "{}/issues/new?title={}&body={}",
            self.site.repo,
            encode(&title),
            encode(&body)
        )
    }

    pub fn sign_in(&self) -> Html {
        let body = html! {
            (self.crumbs(None))
            div.narrow #signin {
                h1 { (self.t("signin.title")) }
                p.lede { (self.t("signin.body")) }
                p.offline { (self.t("signin.offline")) }
                p.note { (self.t("signin.privacy")) }
            }
        };
        self.layout(self.t("signin.title"), self.t("signin.body"), body)
    }

    pub fn my_reruns(&self) -> Html {
        let results = self.site.results;
        let integrations = results
            .integrations
            .iter()
            .map(|i| (format!("i/{}", i.id), i.name.as_str()));
        let checks = results
            .checks
            .iter()
            .map(|c| (format!("r/{}", c.id), self.lang.check(c, "title")));
        let variants = results.results.iter().filter_map(|r| r.variant.as_deref());
        let variants = variants.map(|v| (format!("v/{v}"), self.lang.variant(v)));
        let names: BTreeMap<_, _> = integrations.chain(checks).chain(variants).collect();
        let names = serde_json::to_string(&names).expect("names serialise");
        let body = html! {
            (self.crumbs(None))
            h1 { (self.t("reruns.title")) }
            div #reruns data-names=(names) {
                p.lede { (self.t("reruns.offline")) }
                p { a.main href=(self.home()) { (self.t("reruns.browse")) } }
            }
        };
        self.layout(self.t("reruns.title"), self.t("reruns.offline"), body)
    }
}

impl Site<'_> {
    /// Shown at an unknown depth, so it names both places the site can live. The script corrects the links.
    pub fn not_found(&self) -> Html {
        let path = self.pages_url.splitn(4, '/').nth(3).unwrap_or_default();
        self.plain("notfound", html! {
            link rel="stylesheet" href={ "/" (self.assets.plain_css) };
            @if !path.is_empty() { link rel="stylesheet" href={ "/" (path) (self.assets.plain_css) }; }
            script defer src={ "/" (self.assets.js) } {}
            @if !path.is_empty() { script defer src={ "/" (path) (self.assets.js) } {} }
        }, "nav.all")
    }

    /// Sent when the month's bandwidth is used up.
    pub fn closed(&self) -> Html {
        self.plain(
            "closed",
            html! { link rel="stylesheet" href={ "/" (self.assets.plain_css) }; },
            "closed.link",
        )
    }

    fn plain(&self, name: &str, head: Html, link: &str) -> Html {
        let title = format!("{name}.title");
        html! {
            (DOCTYPE)
            html lang="en" {
                head {
                    meta charset="utf-8";
                    meta name="viewport" content="width=device-width, initial-scale=1";
                    meta name="color-scheme" content="light dark";
                    meta name="robots" content="noindex";
                    title { (self.langs[0].t(&title)) " | Dobara" }
                    (head)
                }
                body { main { @for lang in self.langs {
                    section lang=(lang.code()) {
                        @if lang.dir.is_empty() { h1 { (lang.t(&title)) } } @else { h2 { (lang.t(&title)) } }
                        p { (lang.t(&format!("{name}.body"))) }
                        p { a href={ (self.pages_url) (lang.dir) } data-home=(lang.dir) { (lang.t(link)) } }
                    }
                } } }
            }
        }
    }
}

fn commit(repo: &str, sha: &str) -> String {
    format!("{repo}/commit/{sha}")
}
