//! Every state the server keeps, and the only functions that may change one.
//!
//! No `match` here has a catch-all, so a new state or event won't compile until each case is decided.

use std::sync::atomic::{AtomicU64, Ordering};

static REFUSALS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{machine}: {state} does not allow {event}")]
pub struct Refused {
    pub machine: &'static str,
    pub state: &'static str,
    pub event: String,
}

impl Refused {
    fn new(machine: &'static str, state: &'static str, event: impl std::fmt::Debug) -> Self {
        let refused = Self {
            machine,
            state,
            event: format!("{event:?}"),
        };
        let count = REFUSALS.fetch_add(1, Ordering::Relaxed) + 1;
        eprintln!("refused transition: {refused} (total {count})");
        refused
    }
}

macro_rules! states {
    ($name:ident { $($state:ident = $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($state),+ }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$state),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$state => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|state| state.as_str() == text)
            }
        }
    };
}

states!(Login {
    Started = "started",
    SentToGithub = "sent_to_github",
    Returned = "returned",
    Verified = "verified",
    SignedIn = "signed_in",
    Expired = "expired",
    Failed = "failed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginEvent {
    Redirect,
    Return,
    Verify,
    SignIn,
    Expire,
    Fail,
}

impl Login {
    pub fn transition(self, event: LoginEvent) -> Result<Self, Refused> {
        use LoginEvent as E;
        match (self, event) {
            (Self::Started, E::Redirect) => Ok(Self::SentToGithub),
            (Self::SentToGithub, E::Return) => Ok(Self::Returned),
            (Self::Returned, E::Verify) => Ok(Self::Verified),
            (Self::Verified, E::SignIn) => Ok(Self::SignedIn),
            (Self::Started | Self::SentToGithub | Self::Returned | Self::Verified, E::Expire) => {
                Ok(Self::Expired)
            }
            (Self::Started | Self::SentToGithub | Self::Returned | Self::Verified, E::Fail) => {
                Ok(Self::Failed)
            }
            (Self::Started, E::Return | E::Verify | E::SignIn)
            | (Self::SentToGithub, E::Redirect | E::Verify | E::SignIn)
            | (Self::Returned, E::Redirect | E::Return | E::SignIn)
            | (Self::Verified, E::Redirect | E::Return | E::Verify)
            | (
                Self::SignedIn | Self::Expired | Self::Failed,
                E::Redirect | E::Return | E::Verify | E::SignIn | E::Expire | E::Fail,
            ) => Err(Refused::new("login", self.as_str(), event)),
        }
    }
}

states!(Session {
    Active = "active",
    Expired = "expired",
    SignedOut = "signed_out",
    Revoked = "revoked",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    Expire,
    SignOut,
    Revoke,
}

impl Session {
    pub fn transition(self, event: SessionEvent) -> Result<Self, Refused> {
        use SessionEvent as E;
        match (self, event) {
            (Self::Active, E::Expire) => Ok(Self::Expired),
            (Self::Active, E::SignOut) => Ok(Self::SignedOut),
            (Self::Active, E::Revoke) => Ok(Self::Revoked),
            (
                Self::Expired | Self::SignedOut | Self::Revoked,
                E::Expire | E::SignOut | E::Revoke,
            ) => Err(Refused::new("session", self.as_str(), event)),
        }
    }
}

pub const MAX_ATTEMPTS: u32 = 3;

states!(Job {
    Queued = "queued",
    Leased = "leased",
    Running = "running",
    RetryWaiting = "retry_waiting",
    Reported = "reported",
    Published = "published",
    Failed = "failed",
});

/// `attempt` is the number of leases handed out so far, including the current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEvent {
    Lease,
    Start,
    Report,
    Publish,
    LeaseExpired {
        attempt: u32,
    },
    RunFailed {
        attempt: u32,
    },
    RetryDue,
    /// No worker took it in time.
    Unclaimed,
}

impl Job {
    /// Still going to use the worker, so it counts as someone's active job and can be joined.
    pub fn is_active(self) -> bool {
        match self {
            Self::Queued | Self::Leased | Self::Running | Self::RetryWaiting => true,
            Self::Reported | Self::Published | Self::Failed => false,
        }
    }

    pub fn transition(self, event: JobEvent) -> Result<Self, Refused> {
        use JobEvent as E;
        match (self, event) {
            (Self::Queued, E::Lease) => Ok(Self::Leased),
            (Self::Queued, E::Unclaimed) => Ok(Self::Failed),
            (Self::Leased, E::Start) => Ok(Self::Running),
            (Self::Running, E::Report) => Ok(Self::Reported),
            (Self::Reported, E::Publish) => Ok(Self::Published),
            (Self::Leased | Self::Running, E::LeaseExpired { attempt }) => {
                Ok(if attempt < MAX_ATTEMPTS {
                    Self::Queued
                } else {
                    Self::Failed
                })
            }
            (Self::Leased | Self::Running, E::RunFailed { attempt }) => {
                Ok(if attempt < MAX_ATTEMPTS {
                    Self::RetryWaiting
                } else {
                    Self::Failed
                })
            }
            (Self::RetryWaiting, E::RetryDue) => Ok(Self::Queued),
            (
                Self::Queued,
                E::Start
                | E::Report
                | E::Publish
                | E::LeaseExpired { .. }
                | E::RunFailed { .. }
                | E::RetryDue,
            )
            | (Self::Leased, E::Lease | E::Report | E::Publish | E::RetryDue | E::Unclaimed)
            | (Self::Running, E::Lease | E::Start | E::Publish | E::RetryDue | E::Unclaimed)
            | (
                Self::RetryWaiting,
                E::Lease
                | E::Start
                | E::Report
                | E::Publish
                | E::LeaseExpired { .. }
                | E::RunFailed { .. }
                | E::Unclaimed,
            )
            | (
                Self::Reported,
                E::Lease
                | E::Start
                | E::Report
                | E::LeaseExpired { .. }
                | E::RunFailed { .. }
                | E::RetryDue
                | E::Unclaimed,
            )
            | (
                Self::Published | Self::Failed,
                E::Lease
                | E::Start
                | E::Report
                | E::Publish
                | E::LeaseExpired { .. }
                | E::RunFailed { .. }
                | E::RetryDue
                | E::Unclaimed,
            ) => Err(Refused::new("job", self.as_str(), event)),
        }
    }
}

states!(Egress {
    Normal = "normal",
    Saving = "saving",
    Essential = "essential",
    Closed = "closed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressEvent {
    Reached70,
    Reached85,
    Reached95,
    NewMonth,
    LimitChanged,
}

impl Egress {
    /// Within a month the state only gets stricter.
    pub fn transition(self, event: EgressEvent) -> Result<Self, Refused> {
        use EgressEvent as E;
        match (self, event) {
            (
                Self::Normal | Self::Saving | Self::Essential | Self::Closed,
                E::NewMonth | E::LimitChanged,
            ) => Ok(Self::Normal),
            (Self::Normal, E::Reached70) => Ok(Self::Saving),
            (Self::Normal | Self::Saving, E::Reached85) => Ok(Self::Essential),
            (Self::Normal | Self::Saving | Self::Essential, E::Reached95) => Ok(Self::Closed),
            (Self::Saving | Self::Essential | Self::Closed, E::Reached70)
            | (Self::Essential | Self::Closed, E::Reached85)
            | (Self::Closed, E::Reached95) => Err(Refused::new("egress", self.as_str(), event)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks every state against every event: listed pairs move, all others are refused.
    macro_rules! table {
        ($machine:ty, $events:expr, $allowed:expr) => {
            let allowed: Vec<($machine, _, $machine)> = $allowed;
            for state in <$machine>::ALL {
                assert_eq!(<$machine>::parse(state.as_str()), Some(*state));
                for event in $events {
                    let want = allowed
                        .iter()
                        .find(|(from, on, _)| from == state && *on == event)
                        .map(|(_, _, to)| *to);
                    assert_eq!(state.transition(event).ok(), want, "{state:?} + {event:?}");
                }
            }
        };
    }

    const LOGIN_EVENTS: [LoginEvent; 6] = [
        LoginEvent::Redirect,
        LoginEvent::Return,
        LoginEvent::Verify,
        LoginEvent::SignIn,
        LoginEvent::Expire,
        LoginEvent::Fail,
    ];
    const SESSION_EVENTS: [SessionEvent; 3] = [
        SessionEvent::Expire,
        SessionEvent::SignOut,
        SessionEvent::Revoke,
    ];
    const JOB_EVENTS: [JobEvent; 12] = [
        JobEvent::Lease,
        JobEvent::Start,
        JobEvent::Report,
        JobEvent::Publish,
        JobEvent::LeaseExpired { attempt: 1 },
        JobEvent::LeaseExpired { attempt: 2 },
        JobEvent::LeaseExpired { attempt: 3 },
        JobEvent::RunFailed { attempt: 1 },
        JobEvent::RunFailed { attempt: 2 },
        JobEvent::RunFailed { attempt: 3 },
        JobEvent::RetryDue,
        JobEvent::Unclaimed,
    ];
    const EGRESS_EVENTS: [EgressEvent; 5] = [
        EgressEvent::Reached70,
        EgressEvent::Reached85,
        EgressEvent::Reached95,
        EgressEvent::NewMonth,
        EgressEvent::LimitChanged,
    ];

    #[test]
    fn login_table() {
        use Login::*;
        use LoginEvent as E;
        let mut allowed = vec![
            (Started, E::Redirect, SentToGithub),
            (SentToGithub, E::Return, Returned),
            (Returned, E::Verify, Verified),
            (Verified, E::SignIn, SignedIn),
        ];
        for open in [Started, SentToGithub, Returned, Verified] {
            allowed.push((open, E::Expire, Expired));
            allowed.push((open, E::Fail, Failed));
        }
        table!(Login, LOGIN_EVENTS, allowed);
    }

    #[test]
    fn session_table() {
        use Session::*;
        use SessionEvent as E;
        table!(
            Session,
            SESSION_EVENTS,
            vec![
                (Active, E::Expire, Expired),
                (Active, E::SignOut, SignedOut),
                (Active, E::Revoke, Revoked),
            ]
        );
    }

    #[test]
    fn job_table() {
        use Job::*;
        use JobEvent as E;
        let mut allowed = vec![
            (Queued, E::Lease, Leased),
            (Queued, E::Unclaimed, Failed),
            (Leased, E::Start, Running),
            (Running, E::Report, Reported),
            (Reported, E::Publish, Published),
            (RetryWaiting, E::RetryDue, Queued),
        ];
        for held in [Leased, Running] {
            for attempt in [1, 2] {
                allowed.push((held, E::LeaseExpired { attempt }, Queued));
                allowed.push((held, E::RunFailed { attempt }, RetryWaiting));
            }
            allowed.push((held, E::LeaseExpired { attempt: 3 }, Failed));
            allowed.push((held, E::RunFailed { attempt: 3 }, Failed));
        }
        table!(Job, JOB_EVENTS, allowed);
    }

    #[test]
    fn egress_table() {
        use Egress::*;
        use EgressEvent as E;
        let mut allowed = vec![
            (Normal, E::Reached70, Saving),
            (Normal, E::Reached85, Essential),
            (Saving, E::Reached85, Essential),
            (Normal, E::Reached95, Closed),
            (Saving, E::Reached95, Closed),
            (Essential, E::Reached95, Closed),
        ];
        for state in Egress::ALL {
            allowed.push((*state, E::NewMonth, Normal));
            allowed.push((*state, E::LimitChanged, Normal));
        }
        table!(Egress, EGRESS_EVENTS, allowed);
    }

    /// Small repeatable generator (xorshift), so a failure can be replayed.
    fn random(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 16) as usize
    }

    #[test]
    fn random_sequences_keep_the_rules() {
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..3000 {
            let (mut login, mut session, mut job) = (Login::Started, Session::Active, Job::Queued);
            let mut egress = Egress::Normal;
            let mut path = vec![login];
            for _ in 0..40 {
                let event = LOGIN_EVENTS[random(&mut seed) % LOGIN_EVENTS.len()];
                if let Ok(next) = login.transition(event) {
                    login = next;
                    path.push(login);
                }
                let event = SESSION_EVENTS[random(&mut seed) % SESSION_EVENTS.len()];
                let was_over = session != Session::Active;
                assert_eq!(session.transition(event).is_err(), was_over);
                session = session.transition(event).unwrap_or(session);

                let event = JOB_EVENTS[random(&mut seed) % JOB_EVENTS.len()];
                if let Ok(next) = job.transition(event) {
                    assert!(job.is_active() || (job, next) == (Job::Reported, Job::Published));
                    if next == Job::Reported {
                        assert_eq!(job, Job::Running);
                    }
                    job = next;
                }
                let event = EGRESS_EVENTS[random(&mut seed) % EGRESS_EVENTS.len()];
                if let Ok(next) = egress.transition(event) {
                    let reset = matches!(event, EgressEvent::NewMonth | EgressEvent::LimitChanged);
                    let rank = |s: Egress| Egress::ALL.iter().position(|x| *x == s);
                    assert!(reset || rank(next) > rank(egress));
                    egress = next;
                }
            }
            let mut unique = path.clone();
            unique.dedup();
            assert_eq!(path, unique, "a login never revisits a state");
            if login == Login::SignedIn {
                use Login::*;
                assert_eq!(path, [Started, SentToGithub, Returned, Verified, SignedIn]);
            }
        }
    }
}
