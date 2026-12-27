//! The tasks of one run and what each waits for.
//!
//! A task can only wait for tasks that already exist, so the graph can never contain a loop.
//! Trying a fix again adds new tasks.

use serde::Serialize;

use crate::state::{Event, Refused, State};

pub type Id = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Turns the person's own words into an English task.
    Translator,
    Scout,
    /// Prism: orders the suspects.
    Ranker,
    Reproducer,
    /// Plain code: reads the sandbox's own record.
    Judge,
    Fixer,
    /// Another model, looking for holes in the proof.
    Skeptic,
    Reporter,
}

#[derive(Clone, Debug, Serialize)]
pub struct Task {
    pub id: Id,
    pub role: Role,
    /// What it works on, in a few words.
    pub about: String,
    pub needs: Vec<Id>,
    pub state: State,
}

#[derive(Default)]
pub struct Graph {
    tasks: Vec<Task>,
}

impl Graph {
    /// Panics if `needs` names a task that does not exist yet.
    pub fn add(&mut self, role: Role, about: impl Into<String>, needs: &[Id]) -> &Task {
        let id = self.tasks.len();
        assert!(needs.iter().all(|need| *need < id), "unknown task");
        self.tasks.push(Task {
            id,
            role,
            about: about.into(),
            needs: needs.to_vec(),
            state: State::Waiting,
        });
        &self.tasks[id]
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub fn change(&mut self, id: Id, event: Event) -> Result<State, Refused> {
        let task = &mut self.tasks[id];
        task.state = task.state.next(event)?;
        Ok(task.state)
    }

    /// Whether everything the task waits for has ended.
    pub fn is_free(&self, id: Id) -> bool {
        self.tasks[id]
            .needs
            .iter()
            .all(|need| self.tasks[*need].state.is_over())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_wait_for_what_they_need() {
        let mut graph = Graph::default();
        let scout = graph.add(Role::Scout, "", &[]).id;
        let first = graph.add(Role::Reproducer, "a", &[scout]).id;
        let second = graph.add(Role::Reproducer, "b", &[scout]).id;
        let judge = graph.add(Role::Judge, "", &[first, second]).id;
        assert!(graph.is_free(scout) && !graph.is_free(first));
        for event in [Event::Unblock, Event::Start, Event::Finish] {
            graph.change(scout, event).unwrap();
        }
        assert!(graph.is_free(first) && graph.is_free(second) && !graph.is_free(judge));
        graph.change(first, Event::Skip).unwrap();
        assert!(!graph.is_free(judge));
        graph.change(second, Event::Skip).unwrap();
        assert!(graph.is_free(judge));
    }

    #[test]
    #[should_panic(expected = "unknown task")]
    fn a_task_cannot_wait_for_a_later_one() {
        Graph::default().add(Role::Judge, "", &[1]);
    }
}
