//! SQLite on one thread behind a bounded queue. When the queue is full, callers are told to try later.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};

use rusqlite::{Connection, Params, Transaction, TransactionBehavior};
use tokio::sync::oneshot;

use crate::machines::Refused;

const QUEUE: usize = 256;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS logins (
    id BLOB PRIMARY KEY,
    challenge BLOB NOT NULL,
    next TEXT NOT NULL,
    state TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS logins_by_expiry ON logins (expires_at);
CREATE TABLE IF NOT EXISTS sessions (
    id BLOB PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id),
    state TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS sessions_by_user ON sessions (user_id);
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY,
    integration TEXT NOT NULL,
    check_id TEXT NOT NULL,
    variant TEXT,
    target TEXT NOT NULL,
    owner INTEGER NOT NULL REFERENCES users (id),
    state TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    lease BLOB,
    deadline INTEGER,
    result TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS one_active_job_per_test
    ON jobs (integration, check_id, ifnull(variant, ''), target)
    WHERE state IN ('queued', 'leased', 'running', 'retry_waiting');
CREATE INDEX IF NOT EXISTS jobs_by_owner ON jobs (owner, created_at);
CREATE INDEX IF NOT EXISTS jobs_by_time ON jobs (created_at);
CREATE TABLE IF NOT EXISTS requests (
    job_id TEXT NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users (id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (job_id, user_id)
) STRICT;
CREATE INDEX IF NOT EXISTS requests_by_user ON requests (user_id, created_at);
CREATE TABLE IF NOT EXISTS egress (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    state TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    month TEXT NOT NULL,
    used INTEGER NOT NULL,
    counter INTEGER NOT NULL,
    boot TEXT NOT NULL,
    max_bytes INTEGER NOT NULL
) STRICT;
";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the database queue is full")]
    Busy,
    #[error("the database thread did not answer")]
    Stopped,
    #[error("the row changed at the same time")]
    Conflict,
    #[error("the database holds an unknown state {0:?}")]
    UnknownState(String),
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

pub type StoreResult<T> = Result<T, StoreError>;

type Task = Box<dyn FnOnce(&mut Connection) + Send>;

#[derive(Clone)]
pub struct Store {
    tasks: SyncSender<Task>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut connection = connect(path)?;
        let (tasks, queue) = sync_channel::<Task>(QUEUE);
        std::thread::Builder::new()
            .name("sqlite".into())
            .spawn(move || {
                for task in queue {
                    // A panic rolls its transaction back and must not end the thread.
                    if catch_unwind(AssertUnwindSafe(|| task(&mut connection))).is_err() {
                        eprintln!("a database task panicked");
                    }
                }
            })?;
        Ok(Self { tasks })
    }

    /// Runs `work` in one transaction on the database thread. An error rolls it back.
    pub async fn run<T, E>(
        &self,
        work: impl FnOnce(&Transaction) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let (answer, wait) = oneshot::channel();
        let task: Task = Box::new(move |connection| {
            // The caller has timed out or gone away.
            if answer.is_closed() {
                return;
            }
            let _ = answer.send(in_transaction(connection, work));
        });
        self.tasks.try_send(task).map_err(|error| match error {
            TrySendError::Full(_) => StoreError::Busy,
            TrySendError::Disconnected(_) => StoreError::Stopped,
        })?;
        wait.await.map_err(|_| StoreError::Stopped)?
    }
}

pub fn in_transaction<T, E: From<StoreError>>(
    connection: &mut Connection,
    work: impl FnOnce(&Transaction) -> Result<T, E>,
) -> Result<T, E> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(StoreError::from)?;
    let value = work(&transaction)?;
    transaction.commit().map_err(StoreError::from)?;
    Ok(value)
}

pub fn connect(path: &Path) -> anyhow::Result<Connection> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(std::time::Duration::from_secs(2))?;
    connection.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA cache_size = -2000;
         PRAGMA journal_size_limit = 4000000;",
    )?;
    connection.execute_batch(SCHEMA)?;
    Ok(connection)
}

/// The statement must match on the old state and version, so it changes exactly one row or none.
pub fn compare_and_swap(tx: &Transaction, sql: &str, params: impl Params) -> StoreResult<()> {
    debug_assert!(sql.contains("version = version + 1") && sql.contains("AND version = "));
    match tx.prepare_cached(sql)?.execute(params)? {
        1 => Ok(()),
        _ => Err(StoreError::Conflict),
    }
}

#[cfg(test)]
pub fn in_memory() -> Connection {
    connect(Path::new(":memory:")).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn full_queue_says_busy_and_panics_are_survived() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let panicked: StoreResult<()> = store.run(|_| panic!("test")).await;
        assert!(matches!(panicked, Err(StoreError::Stopped)));

        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let (started, has_started) = oneshot::channel();
        let slow = tokio::spawn({
            let store = store.clone();
            async move {
                store
                    .run::<_, StoreError>(move |_| {
                        let _ = started.send(());
                        let _ = blocked.recv();
                        Ok(())
                    })
                    .await
            }
        });
        has_started.await.unwrap();
        while store.tasks.try_send(Box::new(|_| ())).is_ok() {}
        let full = store.run::<_, StoreError>(|_| Ok(())).await;
        assert!(matches!(full, Err(StoreError::Busy)));
        release.send(()).unwrap();
        slow.await.unwrap().unwrap();
        while matches!(
            store.run::<_, StoreError>(|_| Ok(())).await,
            Err(StoreError::Busy)
        ) {
            tokio::task::yield_now().await;
        }
    }

    #[test]
    fn stale_version_changes_nothing() {
        let mut connection = in_memory();
        connection
            .execute_batch(
                "INSERT INTO users VALUES (1, 'a');
                 INSERT INTO sessions VALUES (x'01', 1, 'active', 4, 9);",
            )
            .unwrap();
        let sql = "UPDATE sessions SET state = 'revoked', version = version + 1
                   WHERE state = 'active' AND version = ?1";
        let mut swap = |version: i64| {
            in_transaction(&mut connection, |tx| compare_and_swap(tx, sql, [version]))
        };
        assert!(matches!(swap(3), Err(StoreError::Conflict)));
        assert!(swap(4).is_ok());
        assert!(matches!(swap(4), Err(StoreError::Conflict)));
    }
}
