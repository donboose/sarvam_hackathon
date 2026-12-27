//! Draws a timeline to scale: three lanes, one mark per step, and a band wherever things stayed broken.

use maud::{Html, html};

use crate::i18n::Lang;
use crate::model::{Event, Kind, Who};

/// Longer timelines keep every good or bad step and drop routine ones.
const MOST_STEPS: usize = 24;

pub fn shorten(events: &[Event]) -> (Vec<&Event>, usize) {
    if events.len() <= MOST_STEPS {
        return (events.iter().collect(), 0);
    }
    let mut order: Vec<usize> = (0..events.len()).collect();
    order.sort_by_key(|&i| (events[i].kind == Kind::Info, i));
    order.truncate(MOST_STEPS);
    order.sort_unstable();
    (
        order.into_iter().map(|i| &events[i]).collect(),
        events.len() - MOST_STEPS,
    )
}

/// Where each step sits, in percent. Time starts at the first step, because loading an integration takes seconds. Close steps are nudged apart so every mark stays visible.
fn positions(events: &[&Event]) -> Vec<f64> {
    let start = events.first().map_or(0, |e| e.ms);
    let end = events.last().map_or(1, |e| (e.ms - start).max(1)) as f64;
    let gap = (94.0 / events.len().max(1) as f64).min(5.0);
    let mut at: Vec<f64> = events
        .iter()
        .map(|e| 3.0 + 94.0 * (e.ms - start) as f64 / end)
        .collect();
    for i in 1..at.len() {
        at[i] = at[i].max(at[i - 1] + gap);
    }
    let mut limit = 97.0;
    for x in at.iter_mut().rev() {
        *x = x.min(limit);
        limit = *x - gap;
    }
    at
}

/// From each bad step to the next good one, or to the end.
fn trouble(events: &[&Event], at: &[f64]) -> Vec<(f64, f64)> {
    let mut bands = Vec::new();
    let mut start = None;
    for (event, &x) in events.iter().zip(at) {
        match event.kind {
            Kind::Bad => start = start.or(Some(x)),
            Kind::Good => bands.extend(start.take().map(|from| (from, x))),
            Kind::Info => {}
        }
    }
    bands.extend(start.map(|from| (from, 100.0)));
    bands
}

fn lane(who: Who) -> u32 {
    match who {
        Who::App => 18,
        Who::Integration => 50,
        Who::Sarvam => 82,
    }
}

pub fn who(lang: &Lang, who: Who) -> &str {
    lang.t(match who {
        Who::App => "who.app",
        Who::Integration => "who.integration",
        Who::Sarvam => "who.sarvam",
    })
}

/// A moment in a timeline that lasts `end` ms. Short timelines read better in milliseconds.
pub fn moment(lang: &Lang, ms: u64, end: u64) -> String {
    if end < 1000 {
        return lang.fill("millis", &[("n", &ms.to_string())]);
    }
    let s = format!("{:.2}", ms as f64 / 1000.0);
    lang.fill(
        "seconds",
        &[("n", s.trim_end_matches('0').trim_end_matches('.'))],
    )
}

/// The list below the drawing says the same thing, so screen readers skip the drawing.
pub fn draw(lang: &Lang, events: &[&Event]) -> Html {
    let at = positions(events);
    let pct = |x: f64| format!("{x:.1}%");
    let end = events.last().map_or(0, |e| e.ms - events[0].ms);
    html! {
        div.strip aria-hidden="true" {
            div.lanes { @for w in [Who::App, Who::Integration, Who::Sarvam] { span { (who(lang, w)) } } }
            svg width="100%" height="100" {
                @for (from, to) in trouble(events, &at) {
                    rect.band x=(pct(from)) y="0" width=(pct(to - from)) height="100" {}
                }
                @for w in [Who::App, Who::Integration, Who::Sarvam] {
                    line.lane x1="0" x2="100%" y1=(lane(w)) y2=(lane(w)) {}
                }
                @for (event, &x) in events.iter().zip(&at) {
                    svg.mark x=(pct(x)) y=(lane(event.who)) {
                        @match event.kind {
                            Kind::Info => circle r="5" {},
                            Kind::Bad => use.bad href="#broken" x="-9" y="-9" width="18" height="18" {},
                            Kind::Good => use.good href="#works" x="-9" y="-9" width="18" height="18" {},
                        }
                    }
                }
                line.head y1="0" y2="100" {}
            }
            div.axis { span { (moment(lang, 0, end)) } span { (moment(lang, end, end)) } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(ms: u64, kind: Kind) -> Event {
        Event {
            ms,
            who: Who::App,
            text: String::new(),
            kind,
        }
    }

    #[test]
    fn marks_stay_ordered_apart_and_inside() {
        for times in [
            vec![0],
            vec![0, 0, 0, 0],
            vec![0, 9990, 9995, 10000],
            vec![5000, 5001, 9000],
            (0..24).collect(),
        ] {
            let events: Vec<_> = times.iter().map(|&ms| event(ms, Kind::Info)).collect();
            let at = positions(&events.iter().collect::<Vec<_>>());
            assert!(at.iter().all(|x| (0.0..=97.001).contains(x)), "{at:?}");
            assert!(at.windows(2).all(|w| w[1] - w[0] > 3.0), "{at:?}");
        }
    }

    #[test]
    fn trouble_lasts_until_the_next_good_step() {
        let events = [Kind::Info, Kind::Bad, Kind::Bad, Kind::Good, Kind::Bad].map(|k| event(0, k));
        let bands = trouble(
            &events.iter().collect::<Vec<_>>(),
            &[1.0, 2.0, 3.0, 4.0, 5.0],
        );
        assert_eq!(bands, [(2.0, 4.0), (5.0, 100.0)]);
    }

    #[test]
    fn long_timelines_keep_what_matters() {
        let mut events: Vec<_> = (0..300).map(|ms| event(ms, Kind::Info)).collect();
        events[299].kind = Kind::Bad;
        let (kept, dropped) = shorten(&events);
        assert_eq!((kept.len(), dropped), (24, 276));
        assert_eq!(kept.last().unwrap().ms, 299);
    }
}
