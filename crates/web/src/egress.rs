//! Counts what the machine sends each month and tightens the site as the limit gets close.

use std::path::PathBuf;

use rusqlite::{OptionalExtension, Transaction, params};

use crate::machines::{Egress, EgressEvent};
use crate::store::{StoreError, StoreResult, compare_and_swap};

/// Bytes sent since boot, and which boot that was.
#[derive(Debug, Clone)]
pub struct Reading {
    pub counter: u64,
    pub boot: String,
}

/// Reads the kernel's counter for one network interface.
#[derive(Clone)]
pub struct Meter {
    pub counter: PathBuf,
    pub boot: PathBuf,
}

impl Meter {
    pub fn for_interface(name: &str) -> Self {
        Self {
            counter: format!("/sys/class/net/{name}/statistics/tx_bytes").into(),
            boot: "/proc/sys/kernel/random/boot_id".into(),
        }
    }

    pub fn read(&self) -> anyhow::Result<Reading> {
        Ok(Reading {
            counter: std::fs::read_to_string(&self.counter)?.trim().parse()?,
            boot: std::fs::read_to_string(&self.boot)?.trim().to_owned(),
        })
    }
}

struct Saved {
    state: Egress,
    version: i64,
    month: String,
    used: u64,
    counter: u64,
    boot: String,
    limit: u64,
}

/// Adds the bytes sent since the last reading and moves the state. Returns state and bytes used.
pub fn record(
    tx: &Transaction,
    now: i64,
    reading: &Reading,
    limit: u64,
) -> StoreResult<(Egress, u64)> {
    let month = month(now);
    let Some(saved) = load(tx)? else {
        tx.execute(
            "INSERT INTO egress (id, state, month, used, counter, boot, max_bytes)
             VALUES (1, ?1, ?2, 0, ?3, ?4, ?5)",
            params![
                Egress::Normal.as_str(),
                month,
                reading.counter as i64,
                reading.boot,
                limit as i64
            ],
        )?;
        return Ok((Egress::Normal, 0));
    };
    let restarted = saved.boot != reading.boot || reading.counter < saved.counter;
    let sent = reading.counter - if restarted { 0 } else { saved.counter };

    let mut state = saved.state;
    let mut used = saved.used.saturating_add(sent);
    if saved.month != month {
        state = state.transition(EgressEvent::NewMonth)?;
        used = sent;
    }
    if saved.limit != limit {
        state = state.transition(EgressEvent::LimitChanged)?;
    }
    if let Some(event) = due(state, used, limit) {
        state = state.transition(event)?;
    }
    compare_and_swap(
        tx,
        "UPDATE egress SET state = ?1, version = version + 1, month = ?2, used = ?3,
            counter = ?4, boot = ?5, max_bytes = ?6
         WHERE id = 1 AND state = ?7 AND version = ?8",
        params![
            state.as_str(),
            month,
            used as i64,
            reading.counter as i64,
            reading.boot,
            limit as i64,
            saved.state.as_str(),
            saved.version
        ],
    )?;
    Ok((state, used))
}

/// The last saved state, used until the first reading.
pub fn saved_state(tx: &Transaction, now: i64) -> StoreResult<Egress> {
    Ok(match load(tx)? {
        Some(saved) if saved.month == month(now) => saved.state,
        Some(_) | None => Egress::Normal,
    })
}

fn load(tx: &Transaction) -> StoreResult<Option<Saved>> {
    let row = tx
        .query_row(
            "SELECT state, version, month, used, counter, boot, max_bytes FROM egress",
            [],
            |row| {
                let state: String = row.get(0)?;
                Ok((
                    state,
                    Saved {
                        state: Egress::Closed,
                        version: row.get(1)?,
                        month: row.get(2)?,
                        used: row.get::<_, i64>(3)? as u64,
                        counter: row.get::<_, i64>(4)? as u64,
                        boot: row.get(5)?,
                        limit: row.get::<_, i64>(6)? as u64,
                    },
                ))
            },
        )
        .optional()?;
    row.map(|(state, saved)| {
        let state = Egress::parse(&state).ok_or(StoreError::UnknownState(state))?;
        Ok(Saved { state, ..saved })
    })
    .transpose()
}

fn due(state: Egress, used: u64, limit: u64) -> Option<EgressEvent> {
    let percent = u128::from(used) * 100 / u128::from(limit);
    match state {
        Egress::Normal | Egress::Saving | Egress::Essential if percent >= 95 => {
            Some(EgressEvent::Reached95)
        }
        Egress::Normal | Egress::Saving if percent >= 85 => Some(EgressEvent::Reached85),
        Egress::Normal if percent >= 70 => Some(EgressEvent::Reached70),
        Egress::Normal | Egress::Saving | Egress::Essential | Egress::Closed => None,
    }
}

/// `YYYY-MM` in UTC, using the usual days-to-date arithmetic for the Gregorian calendar.
fn month(now: i64) -> String {
    let days = now.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{in_memory, in_transaction};

    #[test]
    fn months() {
        for (time, want) in [
            (0, "1970-01"),
            (951_782_400, "2000-02"),
            (951_868_800, "2000-03"),
            (1_798_761_599, "2026-12"),
            (1_798_761_600, "2027-01"),
        ] {
            assert_eq!(month(time), want);
        }
    }

    #[test]
    fn follows_the_counter_through_reboots_and_months() {
        let mut db = in_memory();
        let (december, january) = (1_798_700_000, 1_798_761_600);
        let mut at = |now: i64, counter: u64, boot: &str, limit: u64| {
            let reading = Reading {
                counter,
                boot: boot.into(),
            };
            in_transaction(&mut db, |tx| record(tx, now, &reading, limit)).unwrap()
        };
        assert_eq!(at(december, 5000, "a", 1000), (Egress::Normal, 0));
        assert_eq!(at(december, 5699, "a", 1000), (Egress::Normal, 699));
        assert_eq!(at(december, 5700, "a", 1000), (Egress::Saving, 700));
        assert_eq!(at(december, 150, "b", 1000), (Egress::Essential, 850));
        assert_eq!(at(december, 200, "b", 1000), (Egress::Essential, 900));
        assert_eq!(at(december, 250, "b", 1000), (Egress::Closed, 950));
        assert_eq!(at(december, 250, "b", 2000), (Egress::Normal, 950));
        assert_eq!(at(december, 9000, "c", 2000), (Egress::Closed, 9950));
        assert_eq!(at(january, 9010, "c", 2000), (Egress::Normal, 10));
        // A new boot is noticed even when its counter is already higher.
        assert_eq!(at(january, 9510, "d", 10_000), (Egress::Closed, 9520));
        let mut saved = |now| in_transaction(&mut db, |tx| saved_state(tx, now)).unwrap();
        assert_eq!(saved(january), Egress::Closed);
        assert_eq!(saved(january + 40 * 86_400), Egress::Normal);
    }
}
