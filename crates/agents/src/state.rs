//! One state for each agent, and the one table that decides how any agent may change state.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Another task has to finish first.
    Waiting,
    Ready,
    Thinking,
    Writing,
    /// A command is running in the sandbox.
    Running,
    /// Silent for too long. It is stopped, and its task goes to another model.
    Stalled,
    Done,
    Failed,
    /// No longer needed.
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Unblock,
    Start,
    Think,
    Write,
    RunTool,
    ToolDone,
    /// The orchestrator has nothing to decide until another task ends.
    Rest,
    Silence,
    HandOver,
    Finish,
    Fail,
    Skip,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("an agent that is {0:?} cannot take {1:?}")]
pub struct Refused(pub State, pub Event);

impl State {
    pub fn next(self, event: Event) -> Result<Self, Refused> {
        use Event as E;
        use State as S;
        Ok(match (self, event) {
            (S::Waiting, E::Unblock) => S::Ready,
            (S::Ready, E::Start) => S::Thinking,
            (S::Thinking | S::Writing | S::Running, E::Think) => S::Thinking,
            (S::Thinking | S::Writing | S::Running, E::Write) => S::Writing,
            // An agent can start a second command before the first one ends.
            (S::Thinking | S::Writing | S::Running, E::RunTool) => S::Running,
            (S::Running, E::ToolDone) => S::Thinking,
            (S::Thinking | S::Writing, E::Rest) => S::Waiting,
            (S::Thinking | S::Writing | S::Running, E::Silence) => S::Stalled,
            (S::Stalled, E::HandOver) => S::Ready,
            (S::Thinking | S::Writing | S::Running, E::Finish) => S::Done,
            (S::Ready | S::Thinking | S::Writing | S::Running | S::Stalled, E::Fail) => S::Failed,
            (
                S::Waiting | S::Ready | S::Thinking | S::Writing | S::Running | S::Stalled,
                E::Skip,
            ) => S::Skipped,
            _ => return Err(Refused(self, event)),
        })
    }

    pub fn is_over(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Skipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATES: [State; 9] = [
        State::Waiting,
        State::Ready,
        State::Thinking,
        State::Writing,
        State::Running,
        State::Stalled,
        State::Done,
        State::Failed,
        State::Skipped,
    ];
    const EVENTS: [Event; 12] = [
        Event::Unblock,
        Event::Start,
        Event::Think,
        Event::Write,
        Event::RunTool,
        Event::ToolDone,
        Event::Rest,
        Event::Silence,
        Event::HandOver,
        Event::Finish,
        Event::Fail,
        Event::Skip,
    ];

    #[test]
    fn finished_agents_never_move_again() {
        for state in STATES.into_iter().filter(|state| state.is_over()) {
            for event in EVENTS {
                assert_eq!(state.next(event), Err(Refused(state, event)));
            }
        }
    }

    #[test]
    fn every_unfinished_state_can_end() {
        for state in STATES.into_iter().filter(|state| !state.is_over()) {
            let mut seen = vec![state];
            let mut at = 0;
            while at < seen.len() {
                for event in EVENTS {
                    if let Ok(next) = seen[at].next(event)
                        && !seen.contains(&next)
                    {
                        seen.push(next);
                    }
                }
                at += 1;
            }
            assert!(seen.iter().any(|state| state.is_over()), "{state:?}");
        }
    }

    #[test]
    fn a_stalled_agent_hands_over_or_fails() {
        let stalled = State::Running.next(Event::Silence).unwrap();
        assert_eq!(stalled, State::Stalled);
        assert_eq!(stalled.next(Event::HandOver), Ok(State::Ready));
        assert_eq!(stalled.next(Event::Fail), Ok(State::Failed));
        assert!(stalled.next(Event::Finish).is_err());
    }
}
