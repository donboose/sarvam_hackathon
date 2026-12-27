//! Login attempts and sessions. Only hashes of secrets are stored.

use rusqlite::{OptionalExtension, Transaction, params};

use crate::machines::{Login, LoginEvent, Session, SessionEvent};
use crate::store::{StoreError, StoreResult, compare_and_swap};

pub const LOGIN_SECONDS: i64 = 600;
pub const SESSION_SECONDS: i64 = 7 * 86_400;
const MAX_LOGINS: i64 = 10_000;
const MAX_SESSIONS_PER_USER: i64 = 10;

pub type Hash = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub name: String,
}

/// `challenge` is the hash of the browser's secret cookie, which is also the PKCE verifier.
pub fn start_login(
    tx: &Transaction,
    now: i64,
    id: &Hash,
    challenge: &Hash,
    next: &str,
) -> StoreResult<()> {
    tx.execute("DELETE FROM logins WHERE expires_at <= ?1", [now])?;
    tx.execute(
        "DELETE FROM logins WHERE id IN
            (SELECT id FROM logins ORDER BY expires_at DESC, rowid DESC LIMIT -1 OFFSET ?1)",
        [MAX_LOGINS - 1],
    )?;
    tx.execute(
        "INSERT INTO logins (id, challenge, next, state, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            challenge,
            next,
            Login::Started.as_str(),
            now + LOGIN_SECONDS
        ],
    )?;
    move_login(tx, id, LoginEvent::Redirect)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Returned {
    Continue { next: String },
    Expired,
    Refused,
}

/// Uses the attempt up: whatever the outcome, the same callback never works again.
pub fn return_login(
    tx: &Transaction,
    now: i64,
    id: &Hash,
    challenge: Option<&Hash>,
) -> StoreResult<Returned> {
    let row: Option<(Hash, String, i64)> = tx
        .query_row(
            "SELECT challenge, next, expires_at FROM logins WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((expected, next, expires_at)) = row else {
        return Ok(Returned::Refused);
    };
    let same_browser = challenge.is_some_and(|c| crate::secrets::same(c, &expected));
    let (event, answer) = if expires_at <= now {
        (LoginEvent::Expire, Returned::Expired)
    } else if !same_browser {
        (LoginEvent::Fail, Returned::Refused)
    } else {
        (LoginEvent::Return, Returned::Continue { next })
    };
    match move_login(tx, id, event) {
        Ok(()) => Ok(answer),
        Err(StoreError::Refused(_)) => Ok(Returned::Refused),
        Err(error) => Err(error),
    }
}

pub fn fail_login(tx: &Transaction, id: &Hash) -> StoreResult<()> {
    move_login(tx, id, LoginEvent::Fail)
}

/// Ends the browser's previous session, so signing in always gives a new ID.
pub fn finish_login(
    tx: &Transaction,
    now: i64,
    id: &Hash,
    user: &User,
    session: &Hash,
    previous: Option<&Hash>,
) -> StoreResult<()> {
    move_login(tx, id, LoginEvent::Verify)?;
    move_login(tx, id, LoginEvent::SignIn)?;
    tx.execute(
        "INSERT INTO users (id, name) VALUES (?1, ?2)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name",
        params![user.id, user.name],
    )?;
    let mut ended: Vec<Hash> = tx
        .prepare_cached(
            "SELECT id FROM sessions WHERE user_id = ?1 AND state = 'active'
             ORDER BY expires_at DESC, rowid DESC LIMIT -1 OFFSET ?2",
        )?
        .query_map([user.id, MAX_SESSIONS_PER_USER - 1], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ended.extend(previous.filter(|previous| !ended.contains(previous)));
    for old in &ended {
        if active_session(tx, old)?.is_some() {
            move_session(tx, old, SessionEvent::Revoke)?;
        }
    }
    tx.execute(
        "INSERT INTO sessions (id, user_id, state, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![
            session,
            user.id,
            Session::Active.as_str(),
            now + SESSION_SECONDS
        ],
    )?;
    Ok(())
}

pub fn session_user(tx: &Transaction, now: i64, id: &Hash) -> StoreResult<Option<User>> {
    let Some((user, expires_at)) = active_session(tx, id)? else {
        return Ok(None);
    };
    if expires_at <= now {
        move_session(tx, id, SessionEvent::Expire)?;
        return Ok(None);
    }
    Ok(Some(user))
}

pub fn sign_out(tx: &Transaction, id: &Hash) -> StoreResult<()> {
    move_session(tx, id, SessionEvent::SignOut)
}

fn active_session(tx: &Transaction, id: &Hash) -> StoreResult<Option<(User, i64)>> {
    Ok(tx
        .prepare_cached(
            "SELECT users.id, users.name, sessions.expires_at
             FROM sessions JOIN users ON users.id = sessions.user_id
             WHERE sessions.id = ?1 AND sessions.state = 'active'",
        )?
        .query_row([id], |row| {
            let user = User {
                id: row.get(0)?,
                name: row.get(1)?,
            };
            Ok((user, row.get(2)?))
        })
        .optional()?)
}

pub fn clean_up(tx: &Transaction, now: i64) -> StoreResult<()> {
    tx.execute("DELETE FROM logins WHERE expires_at <= ?1", [now])?;
    tx.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?;
    tx.execute(
        "DELETE FROM users WHERE id NOT IN
            (SELECT user_id FROM sessions
             UNION SELECT user_id FROM requests
             UNION SELECT owner FROM jobs)",
        [],
    )?;
    Ok(())
}

fn move_login(tx: &Transaction, id: &Hash, event: LoginEvent) -> StoreResult<()> {
    let (state, version) = state_of(tx, "SELECT state, version FROM logins WHERE id = ?1", id)?;
    let from = Login::parse(&state).ok_or(StoreError::UnknownState(state))?;
    let to = from.transition(event)?;
    compare_and_swap(
        tx,
        "UPDATE logins SET state = ?1, version = version + 1
         WHERE id = ?2 AND state = ?3 AND version = ?4",
        params![to.as_str(), id, from.as_str(), version],
    )
}

fn move_session(tx: &Transaction, id: &Hash, event: SessionEvent) -> StoreResult<()> {
    let (state, version) = state_of(tx, "SELECT state, version FROM sessions WHERE id = ?1", id)?;
    let from = Session::parse(&state).ok_or(StoreError::UnknownState(state))?;
    let to = from.transition(event)?;
    compare_and_swap(
        tx,
        "UPDATE sessions SET state = ?1, version = version + 1
         WHERE id = ?2 AND state = ?3 AND version = ?4",
        params![to.as_str(), id, from.as_str(), version],
    )
}

fn state_of(tx: &Transaction, sql: &str, id: &Hash) -> StoreResult<(String, i64)> {
    Ok(tx
        .prepare_cached(sql)?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::hash;
    use crate::store::{in_memory, in_transaction};

    fn alice() -> User {
        User {
            id: 1,
            name: "alice".into(),
        }
    }

    fn login(tx: &Transaction, now: i64, n: usize, previous: Option<&Hash>) -> Hash {
        let (id, browser) = (hash(&format!("state{n}")), hash(&format!("browser{n}")));
        start_login(tx, now, &id, &browser, "/").unwrap();
        let returned = return_login(tx, now, &id, Some(&browser)).unwrap();
        assert_eq!(returned, Returned::Continue { next: "/".into() });
        let session = hash(&format!("session{n}"));
        finish_login(tx, now, &id, &alice(), &session, previous).unwrap();
        session
    }

    #[test]
    fn an_attempt_works_once_and_only_in_its_browser() {
        in_transaction(&mut in_memory(), |tx| {
            let session = login(tx, 100, 1, None);
            assert_eq!(session_user(tx, 100, &session)?, Some(alice()));
            let replay = return_login(tx, 100, &hash("state1"), Some(&hash("browser1")))?;
            assert_eq!(replay, Returned::Refused);

            for wrong in [None, Some(hash("other"))] {
                start_login(tx, 100, &hash("s"), &hash("b"), "/")?;
                let returned = return_login(tx, 100, &hash("s"), wrong.as_ref())?;
                assert_eq!(returned, Returned::Refused);
                let retry = return_login(tx, 100, &hash("s"), Some(&hash("b")))?;
                assert_eq!(retry, Returned::Refused);
                tx.execute("DELETE FROM logins", [])?;
            }

            start_login(tx, 100, &hash("s"), &hash("b"), "/")?;
            let late = return_login(tx, 100 + LOGIN_SECONDS, &hash("s"), Some(&hash("b")))?;
            assert_eq!(late, Returned::Expired);
            StoreResult::Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sessions_end() {
        in_transaction(&mut in_memory(), |tx| {
            let first = login(tx, 100, 1, None);
            let second = login(tx, 100, 2, Some(&first));
            assert_eq!(session_user(tx, 100, &first)?, None, "replaced at login");
            assert_eq!(
                session_user(tx, 99 + SESSION_SECONDS, &second)?,
                Some(alice())
            );
            assert_eq!(session_user(tx, 100 + SESSION_SECONDS, &second)?, None);
            assert_eq!(
                session_user(tx, 100, &second)?,
                None,
                "expired stays expired"
            );

            let third = login(tx, 100, 3, None);
            sign_out(tx, &third)?;
            assert_eq!(session_user(tx, 100, &third)?, None);
            assert!(matches!(sign_out(tx, &third), Err(StoreError::Refused(_))));
            StoreResult::Ok(())
        })
        .unwrap();
    }

    #[test]
    fn tables_stay_bounded() {
        in_transaction(&mut in_memory(), |tx| {
            let sessions: Vec<_> = (0..12)
                .map(|n| login(tx, 100 + n as i64, n, None))
                .collect();
            assert_eq!(session_user(tx, 200, &sessions[1])?, None);
            assert!(session_user(tx, 200, &sessions[2])?.is_some());

            clean_up(tx, 200 + SESSION_SECONDS)?;
            for table in ["logins", "sessions", "users"] {
                let sql = format!("SELECT count(*) FROM {table}");
                let left: i64 = tx.query_row(&sql, [], |row| row.get(0))?;
                assert_eq!(left, 0, "{table}");
            }
            StoreResult::Ok(())
        })
        .unwrap();
    }
}
