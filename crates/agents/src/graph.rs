//! The tasks of one run and what each waits for.
//!
//! The orchestrator designs this graph for each problem and redraws the part that has not started yet.
//! Whatever it asks for, the graph never contains a loop.

use serde::{Deserialize, Serialize};

use crate::state::{Event, Refused, State};

pub type Id = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Designs the graph. The only task that can wait more than once.
    Orchestrator,
    /// Turns the person's own words into an English task.
    Translator,
    Scout,
    /// Prism: orders the suspects.
    Ranker,
    Reproducer,
    Fixer,
    /// Another model, looking for holes in the proof.
    Skeptic,
    Reporter,
}

impl Role {
    /// Whether the orchestrator, or the person, plans tasks like this.
    pub fn is_planned(self) -> bool {
        matches!(
            self,
            Self::Scout | Self::Ranker | Self::Reproducer | Self::Fixer | Self::Skeptic
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Task {
    pub id: Id,
    pub role: Role,
    /// What it works on, in a few words.
    pub about: String,
    /// What the orchestrator asked for, in full.
    pub brief: String,
    pub needs: Vec<Id>,
    pub state: State,
}

#[derive(Default)]
pub struct Graph {
    tasks: Vec<Task>,
}

impl From<Vec<Task>> for Graph {
    fn from(tasks: Vec<Task>) -> Self {
        Self { tasks }
    }
}

impl Graph {
    pub fn add(&mut self, role: Role, about: &str, brief: &str, needs: &[Id]) -> &Task {
        let id = self.tasks.len();
        assert!(needs.iter().all(|need| *need < id), "unknown task");
        self.tasks.push(Task {
            id,
            role,
            about: about.to_owned(),
            brief: brief.to_owned(),
            needs: needs.to_vec(),
            state: State::Waiting,
        });
        &self.tasks[id]
    }

    /// Changes what a task waits for, leaving out anything that already waits for it.
    pub fn rewire(&mut self, id: Id, needs: &[Id]) {
        let needs = needs.iter().copied();
        let needs = needs.filter(|need| *need < self.tasks.len() && !self.leads_to(id, *need));
        let mut needs: Vec<Id> = needs.collect();
        needs.sort_unstable();
        needs.dedup();
        self.tasks[id].needs = needs;
    }

    /// Whether `to` waits for `from`, directly or through others.
    fn leads_to(&self, from: Id, to: Id) -> bool {
        from == to
            || self.tasks[to]
                .needs
                .iter()
                .any(|need| self.leads_to(from, *need))
    }

    pub fn reword(&mut self, id: Id, about: &str, brief: &str) {
        self.tasks[id].about = about.to_owned();
        self.tasks[id].brief = brief.to_owned();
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
        let scout = graph.add(Role::Scout, "", "", &[]).id;
        let first = graph.add(Role::Reproducer, "a", "", &[scout]).id;
        let second = graph.add(Role::Reproducer, "b", "", &[scout]).id;
        let fixer = graph.add(Role::Fixer, "", "", &[first, second]).id;
        assert!(graph.is_free(scout) && !graph.is_free(first));
        for event in [Event::Unblock, Event::Start, Event::Finish] {
            graph.change(scout, event).unwrap();
        }
        assert!(graph.is_free(first) && graph.is_free(second) && !graph.is_free(fixer));
        graph.change(first, Event::Skip).unwrap();
        assert!(!graph.is_free(fixer));
        graph.change(second, Event::Skip).unwrap();
        assert!(graph.is_free(fixer));
    }

    #[test]
    fn redrawing_never_makes_a_loop() {
        let mut graph = Graph::default();
        for _ in 0..4 {
            graph.add(Role::Scout, "", "", &[]);
        }
        graph.rewire(1, &[0]);
        graph.rewire(2, &[1, 1]);
        graph.rewire(0, &[2, 3, 0, 9]);
        assert_eq!(graph.tasks()[0].needs, [3]);
        assert_eq!(graph.tasks()[2].needs, [1]);
    }
}
