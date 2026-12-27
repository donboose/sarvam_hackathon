//! The rerun queue.

use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde_json::value::RawValue;

use crate::accounts::{Hash, User};
use crate::catalog::{Entry, Test};
use crate::machines::{Job, JobEvent, Refused};
use crate::store::{StoreError, StoreResult, compare_and_swap};

pub const PER_USER_PER_DAY: i64 = 5;
pub const PER_DAY: i64 = 50;
pub const START_SECONDS: i64 = 300;
pub const RUN_SECONDS: i64 = 1200;
const RETRY_SECONDS: i64 = 120;
/// If the worker is away this long, a waiting job fails so its owner can ask again.
const QUEUE_SECONDS: i64 = DAY;
const DAY: i64 = 86_400;
const KEEP_SECONDS: i64 = 30 * DAY;
/// Each run a user already had today puts their next job this far back. Because it is a fixed
/// amount, a waiting job is always reached in the end.
const TURN_SECONDS: i64 = 600;

const COLUMNS: &str = "id, integration, check_id, variant, target, state, version, attempts, \
                       lease, deadline, result, created_at, updated_at";

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub test: Test,
    pub state: Job,
    pub attempts: u32,
    pub deadline: Option<i64>,
    pub result: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    version: i64,
    lease: Option<Hash>,
}

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("the user already has an active job")]
    ActiveJob(String),
    #[error("the user's daily limit is used")]
    DailyLimit,
    #[error("the site's daily limit is used")]
    SiteLimit,
    #[error("the lease is not valid")]
    LeaseLost,
    #[error("{0}")]
    WrongState(Refused, Job),
    #[error("the result is not valid")]
    BadResult,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for JobError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

pub enum Report {
    Running,
    Done(Box<Entry>),
    Published,
    Failed,
}

#[derive(Debug)]
pub enum Asked {
    New(JobRow),
    Joined(JobRow),
}

pub fn ask(
    tx: &Transaction,
    now: i64,
    user: &User,
    test: &Test,
    new_id: &str,
) -> Result<Asked, JobError> {
    sweep(tx, now)?;
    let same = find(
        tx,
        "integration = ?1 AND check_id = ?2 AND variant IS ?3 AND target = ?4
         AND state IN ('queued', 'leased', 'running', 'retry_waiting')",
        params![test.integration, test.check, test.variant, test.target],
    )?;
    let active: Option<String> = tx
        .prepare_cached(
            "SELECT jobs.id FROM requests JOIN jobs ON jobs.id = requests.job_id
             WHERE requests.user_id = ?1
             AND jobs.state IN ('queued', 'leased', 'running', 'retry_waiting')",
        )?
        .query_row([user.id], |row| row.get(0))
        .optional()?;
    match (same, active) {
        (Some(job), Some(active)) if job.id == active => return Ok(Asked::Joined(job)),
        (_, Some(active)) => return Err(JobError::ActiveJob(active)),
        (_, None) if left_today(tx, now, user)? == 0 => return Err(JobError::DailyLimit),
        (Some(job), None) => {
            request(tx, now, user, &job.id)?;
            return Ok(Asked::Joined(job));
        }
        (None, None) => {}
    }

    let today: i64 = tx.query_row(
        "SELECT count(*) FROM jobs WHERE created_at > ?1",
        [now - DAY],
        |row| row.get(0),
    )?;
    if today >= PER_DAY {
        return Err(JobError::SiteLimit);
    }
    tx.execute(
        "INSERT INTO jobs
            (id, integration, check_id, variant, target, owner, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
        params![
            new_id,
            test.integration,
            test.check,
            test.variant,
            test.target,
            user.id,
            Job::Queued.as_str(),
            now
        ],
    )?;
    request(tx, now, user, new_id)?;
    Ok(Asked::New(by_id(tx, new_id)?.ok_or(StoreError::Conflict)?))
}

fn request(tx: &Transaction, now: i64, user: &User, job: &str) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO requests (job_id, user_id, created_at) VALUES (?1, ?2, ?3)",
        params![job, user.id, now],
    )?;
    Ok(())
}

pub fn left_today(tx: &Transaction, now: i64, user: &User) -> StoreResult<i64> {
    let used: i64 = tx
        .prepare_cached("SELECT count(*) FROM requests WHERE user_id = ?1 AND created_at > ?2")?
        .query_row([user.id, now - DAY], |row| row.get(0))?;
    Ok((PER_USER_PER_DAY - used).max(0))
}

/// `None` also when the job exists but only other people asked for it.
pub fn get(tx: &Transaction, user: &User, id: &str) -> StoreResult<Option<JobRow>> {
    find(
        tx,
        "id = ?1 AND EXISTS
            (SELECT 1 FROM requests WHERE job_id = jobs.id AND user_id = ?2)",
        params![id, user.id],
    )
}

pub fn list(tx: &Transaction, user: &User) -> StoreResult<Vec<JobRow>> {
    let ids: Vec<String> = tx
        .prepare_cached(
            "SELECT job_id FROM requests WHERE user_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 20",
        )?
        .query_map([user.id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.iter()
        .filter_map(|id| by_id(tx, id).transpose())
        .collect()
}

/// Hands out the job whose turn it is.
pub fn lease(tx: &Transaction, now: i64, lease: &Hash) -> StoreResult<Option<JobRow>> {
    sweep(tx, now)?;
    let next = tx
        .prepare_cached(
            "SELECT id FROM jobs WHERE state = 'queued'
             ORDER BY created_at + ?1 * (
                SELECT count(*) FROM jobs AS had
                WHERE had.owner = jobs.owner AND had.id != jobs.id
                AND had.attempts > 0 AND had.created_at > ?2
             ), rowid LIMIT 1",
        )?
        .query_row([TURN_SECONDS, now - DAY], |row| row.get::<_, String>(0))
        .optional()?;
    let Some(id) = next else {
        return Ok(None);
    };
    let mut job = by_id(tx, &id)?.ok_or(StoreError::Conflict)?;
    job.attempts += 1;
    job.lease = Some(*lease);
    job.deadline = Some(now + START_SECONDS);
    step(tx, now, &mut job, JobEvent::Lease)?;
    Ok(Some(job))
}

pub fn report(
    tx: &Transaction,
    now: i64,
    id: &str,
    lease: &Hash,
    report: Report,
) -> Result<Job, JobError> {
    let mut job = by_id(tx, id)?.ok_or(JobError::LeaseLost)?;
    let holds_lease = job
        .lease
        .is_some_and(|held| crate::secrets::same(&held, lease));
    let expired = job.deadline.is_some_and(|deadline| deadline <= now);
    if !holds_lease || expired {
        return Err(JobError::LeaseLost);
    }
    let event = match report {
        Report::Running => {
            job.deadline = Some(now + RUN_SECONDS);
            JobEvent::Start
        }
        Report::Done(entry) => {
            if !entry.is_for(&job.test) || !entry.is_valid() {
                return Err(JobError::BadResult);
            }
            job.result = Some(serde_json::to_string(&entry).map_err(|_| JobError::BadResult)?);
            job.deadline = None;
            JobEvent::Report
        }
        Report::Published => JobEvent::Publish,
        Report::Failed => {
            job.lease = None;
            job.deadline = Some(now + RETRY_SECONDS * i64::from(job.attempts));
            JobEvent::RunFailed {
                attempt: job.attempts,
            }
        }
    };
    let before = job.state;
    step(tx, now, &mut job, event).map_err(|error| match error {
        StoreError::Refused(refused) => JobError::WrongState(refused, before),
        other => JobError::Store(other),
    })?;
    Ok(job.state)
}

/// Returns expired leases to the queue, wakes jobs whose retry is due, and fails jobs that no
/// worker took.
pub fn sweep(tx: &Transaction, now: i64) -> StoreResult<()> {
    let due: Vec<String> = tx
        .prepare_cached(
            "SELECT id FROM jobs WHERE state IN ('leased', 'running', 'retry_waiting')
             AND deadline <= ?1
             OR state = 'queued' AND updated_at <= ?2",
        )?
        .query_map([now, now - QUEUE_SECONDS], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for id in due {
        let mut job = by_id(tx, &id)?.ok_or(StoreError::Conflict)?;
        let event = match job.state {
            Job::Queued => JobEvent::Unclaimed,
            Job::RetryWaiting => JobEvent::RetryDue,
            _ => JobEvent::LeaseExpired {
                attempt: job.attempts,
            },
        };
        job.lease = None;
        job.deadline = None;
        step(tx, now, &mut job, event)?;
    }
    Ok(())
}

pub fn clean_up(tx: &Transaction, now: i64) -> StoreResult<()> {
    sweep(tx, now)?;
    tx.execute(
        "DELETE FROM jobs WHERE state IN ('reported', 'published', 'failed') AND updated_at <= ?1",
        [now - KEEP_SECONDS],
    )?;
    Ok(())
}

/// The only write to an existing job. Saves the fields set by the caller along with the new state.
fn step(tx: &Transaction, now: i64, job: &mut JobRow, event: JobEvent) -> StoreResult<()> {
    let from = job.state;
    let to = from.transition(event)?;
    if !to.is_active() {
        job.deadline = None;
    }
    compare_and_swap(
        tx,
        "UPDATE jobs SET state = ?1, version = version + 1, attempts = ?2, lease = ?3,
            deadline = ?4, result = ?5, updated_at = ?6
         WHERE id = ?7 AND state = ?8 AND version = ?9",
        params![
            to.as_str(),
            job.attempts,
            job.lease,
            job.deadline,
            job.result,
            now,
            job.id,
            from.as_str(),
            job.version
        ],
    )?;
    job.state = to;
    job.version += 1;
    job.updated_at = now;
    Ok(())
}

fn by_id(tx: &Transaction, id: &str) -> StoreResult<Option<JobRow>> {
    find(tx, "id = ?1", [id])
}

fn find(
    tx: &Transaction,
    condition: &'static str,
    params: impl rusqlite::Params,
) -> StoreResult<Option<JobRow>> {
    tx.prepare_cached(&format!("SELECT {COLUMNS} FROM jobs WHERE {condition}"))?
        .query_row(params, read)
        .optional()?
        .transpose()
}

fn read(row: &Row) -> rusqlite::Result<StoreResult<JobRow>> {
    let state: String = row.get(5)?;
    let Some(state) = Job::parse(&state) else {
        return Ok(Err(StoreError::UnknownState(state)));
    };
    Ok(Ok(JobRow {
        id: row.get(0)?,
        test: Test {
            integration: row.get(1)?,
            check: row.get(2)?,
            variant: row.get(3)?,
            target: row.get(4)?,
        },
        state,
        version: row.get(6)?,
        attempts: row.get(7)?,
        lease: row.get(8)?,
        deadline: row.get(9)?,
        result: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    }))
}

impl JobRow {
    pub fn result_json(&self) -> Option<Box<RawValue>> {
        RawValue::from_string(self.result.clone()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::hash;
    use crate::store::{in_memory, in_transaction};
    use rusqlite::Connection;
    use serde_json::json;

    struct Queue {
        db: Connection,
        now: i64,
        count: usize,
    }

    impl Queue {
        fn new() -> Self {
            let db = in_memory();
            for id in 0..100 {
                db.execute(
                    "INSERT INTO users VALUES (?1, ?2)",
                    params![id, format!("u{id}")],
                )
                .unwrap();
            }
            Self {
                db,
                now: 1_000_000,
                count: 0,
            }
        }

        /// Gives the job's ID, and whether it is new.
        fn ask(&mut self, user: i64, test: &str) -> Result<(String, bool), JobError> {
            self.count += 1;
            let (now, id) = (self.now, format!("job{}", self.count));
            let user = User {
                id: user,
                name: String::new(),
            };
            in_transaction(&mut self.db, |tx| {
                Ok(match ask(tx, now, &user, &named(test), &id)? {
                    Asked::New(job) => (job.id, true),
                    Asked::Joined(job) => (job.id, false),
                })
            })
        }

        fn lease(&mut self, token: &str) -> Option<JobRow> {
            let now = self.now;
            in_transaction(&mut self.db, |tx| lease(tx, now, &hash(token))).unwrap()
        }

        fn report(&mut self, id: &str, token: &str, what: Report) -> Result<Job, JobError> {
            let now = self.now;
            in_transaction(&mut self.db, |tx| report(tx, now, id, &hash(token), what))
        }

        fn state(&mut self, id: &str) -> Job {
            let job = in_transaction(&mut self.db, |tx| by_id(tx, id)).unwrap();
            job.unwrap().state
        }

        /// Leases the next job and completes it.
        fn serve(&mut self) -> Option<String> {
            let job = self.lease("t")?;
            self.report(&job.id, "t", Report::Running).unwrap();
            self.report(&job.id, "t", done(&job.test)).unwrap();
            Some(job.test.check)
        }
    }

    fn named(check: &str) -> Test {
        Test {
            integration: "livekit".into(),
            check: check.into(),
            variant: None,
            target: "release".into(),
        }
    }

    fn done(test: &Test) -> Report {
        let entry = json!({
            "integration": test.integration, "check": test.check, "target": test.target,
            "state": "works", "summary": "ok", "basis": "docs", "runs": 3,
        });
        Report::Done(serde_json::from_value(entry).unwrap())
    }

    #[test]
    fn limits_and_joining() {
        let mut queue = Queue::new();
        let (first, new) = queue.ask(1, "a").unwrap();
        assert!(new);
        assert_eq!(queue.ask(1, "a").unwrap(), (first.clone(), false));
        assert_eq!(queue.ask(2, "a").unwrap(), (first.clone(), false));
        assert!(matches!(queue.ask(1, "b"), Err(JobError::ActiveJob(id)) if id == first));
        assert!(matches!(queue.ask(2, "b"), Err(JobError::ActiveJob(id)) if id == first));
        assert_eq!(queue.serve().as_deref(), Some("a"));
        assert_eq!(queue.serve(), None);

        for n in 1..PER_USER_PER_DAY {
            queue.ask(1, &format!("t{n}")).unwrap();
            queue.serve().unwrap();
        }
        assert!(matches!(queue.ask(1, "z"), Err(JobError::DailyLimit)));
        queue.ask(2, "z").unwrap();
        queue.serve().unwrap();
        queue.now += DAY;
        queue.ask(1, "z").unwrap();
    }

    #[test]
    fn a_missing_worker_does_not_block_people() {
        let mut queue = Queue::new();
        let (first, _) = queue.ask(1, "a").unwrap();
        queue.now += QUEUE_SECONDS - 1;
        assert!(matches!(queue.ask(1, "b"), Err(JobError::ActiveJob(_))));
        queue.now += 1;
        queue.ask(1, "b").unwrap();
        assert_eq!(queue.state(&first), Job::Failed);
        assert_eq!(queue.serve().as_deref(), Some("b"));
        assert_eq!(queue.serve(), None);
    }

    #[test]
    fn site_limit_still_allows_joining() {
        let mut queue = Queue::new();
        for user in 0..PER_DAY {
            queue.ask(user, &format!("t{user}")).unwrap();
        }
        assert!(matches!(queue.ask(90, "new"), Err(JobError::SiteLimit)));
        assert!(!queue.ask(90, "t3").unwrap().1);
    }

    #[test]
    fn users_take_turns_and_nobody_starves() {
        let mut queue = Queue::new();
        for n in 0..3 {
            queue.ask(1, &format!("busy{n}")).unwrap();
            queue.serve().unwrap();
        }
        queue.ask(1, "busy3").unwrap();
        queue.now += 60;
        queue.ask(2, "newcomer").unwrap();
        assert_eq!(queue.serve().as_deref(), Some("newcomer"));

        // Newcomers keep arriving, one a minute, served as fast as they come.
        let mut served = 0;
        loop {
            queue.now += 60;
            queue.ask(10 + served, &format!("n{served}")).unwrap();
            if queue.serve().as_deref() == Some("busy3") {
                break;
            }
            served += 1;
            assert!(served <= 3 * TURN_SECONDS / 60, "waited too long");
        }
        assert!(served > 0);
    }

    #[test]
    fn expired_leases_return_then_fail() {
        let mut queue = Queue::new();
        let (id, _) = queue.ask(1, "a").unwrap();
        for attempt in 1..=3 {
            let token = format!("lease{attempt}");
            let job = queue.lease(&token).unwrap();
            assert_eq!((job.attempts, job.state), (attempt, Job::Leased));
            assert!(queue.lease("other").is_none(), "one worker at a time");
            queue.now += START_SECONDS;
            let late = queue.report(&id, &token, Report::Running);
            assert!(matches!(late, Err(JobError::LeaseLost)));
        }
        assert!(queue.lease("lease4").is_none());
        assert_eq!(queue.state(&id), Job::Failed);
        let (_, new) = queue.ask(1, "a").unwrap();
        assert!(new, "a failed job can be asked for again");
    }

    #[test]
    fn failures_wait_then_retry() {
        let mut queue = Queue::new();
        let (id, _) = queue.ask(1, "a").unwrap();
        for attempt in 1..=3 {
            queue.lease("t").unwrap();
            queue.report(&id, "t", Report::Running).unwrap();
            let state = queue.report(&id, "t", Report::Failed).unwrap();
            if attempt == 3 {
                assert_eq!(state, Job::Failed);
            } else {
                assert_eq!(state, Job::RetryWaiting);
                assert!(queue.lease("t").is_none(), "not due yet");
                queue.now += RETRY_SECONDS * attempt;
            }
        }
        assert!(queue.lease("t").is_none());
    }

    #[test]
    fn reports_need_the_lease_the_order_and_the_right_test() {
        let mut queue = Queue::new();
        let (id, _) = queue.ask(1, "a").unwrap();
        let unleased = queue.report(&id, "t", Report::Running);
        assert!(matches!(unleased, Err(JobError::LeaseLost)));
        queue.lease("t").unwrap();
        let stranger = queue.report(&id, "x", Report::Running);
        assert!(matches!(stranger, Err(JobError::LeaseLost)));
        let early = queue.report(&id, "t", done(&named("a")));
        assert!(matches!(early, Err(JobError::WrongState(_, Job::Leased))));
        queue.report(&id, "t", Report::Running).unwrap();
        let other = queue.report(&id, "t", done(&named("b")));
        assert!(matches!(other, Err(JobError::BadResult)));
        assert_eq!(
            queue.state(&id),
            Job::Running,
            "a refused report changes nothing"
        );
        queue.report(&id, "t", done(&named("a"))).unwrap();
        let again = queue.report(&id, "t", done(&named("a")));
        assert!(matches!(again, Err(JobError::WrongState(_, Job::Reported))));
        queue.now += DAY;
        let published = queue.report(&id, "t", Report::Published).unwrap();
        assert_eq!(published, Job::Published);
    }

    #[test]
    fn random_use_keeps_the_limits() {
        let mut queue = Queue::new();
        let mut seed: u64 = 42;
        let mut random = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        let mut held: Vec<(String, String, Test)> = vec![];
        for round in 0..2000 {
            queue.now += random(400) as i64;
            match random(4) {
                0 => drop(queue.ask(random(8) as i64, &format!("t{}", random(6)))),
                1 => {
                    let token = format!("lease{round}");
                    if let Some(job) = queue.lease(&token) {
                        held.push((job.id, token, job.test));
                    }
                }
                _ => {
                    let recent = held.len().saturating_sub(3);
                    if let Some((id, token, test)) = held.get(recent + random(3) as usize) {
                        let what = match random(4) {
                            0 | 1 => Report::Running,
                            2 => done(test),
                            _ => Report::Failed,
                        };
                        let _ = queue.report(id, token, what);
                    }
                }
            }
            let count =
                |sql: &str| -> i64 { queue.db.query_row(sql, [], |row| row.get(0)).unwrap() };
            let most_active = count(
                "SELECT coalesce(max(n), 0) FROM (SELECT count(*) AS n FROM requests
                 JOIN jobs ON id = job_id
                 WHERE state IN ('queued', 'leased', 'running', 'retry_waiting')
                 GROUP BY user_id)",
            );
            assert!(most_active <= 1);
            assert!(count("SELECT coalesce(max(attempts), 0) FROM jobs") <= 3);
            let broken = "SELECT count(*) FROM jobs WHERE (state = 'reported') != (result NOTNULL)";
            assert_eq!(count(broken), 0);
        }
        assert!(held.len() > 50);
    }

    #[test]
    fn old_jobs_are_removed() {
        let mut queue = Queue::new();
        queue.ask(1, "a").unwrap();
        queue.serve().unwrap();
        queue.ask(1, "b").unwrap();
        let later = queue.now + KEEP_SECONDS;
        in_transaction(&mut queue.db, |tx| clean_up(tx, later)).unwrap();
        let left: String = queue
            .db
            .query_row("SELECT group_concat(check_id) FROM jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, "b");
    }
}
