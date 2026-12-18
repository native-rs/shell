//! Small deterministic taskbar state: keep window identity separate from labels and controls.
use std::collections::{HashMap, HashSet};

pub const MAX_WINDOWS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub handle: usize,
    pub process: u32,
    pub thread: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub id: Identity,
    generation: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub root: bool,
    pub visible: bool,
    /// DWM query failures and cloaked windows both fail closed.
    pub uncloaked: bool,
    pub ours: bool,
    pub shell_surface: bool,
    pub child: bool,
    pub tool: bool,
    pub no_activate: bool,
    pub owned: bool,
    pub explicit_app: bool,
}

impl Facts {
    pub fn eligible(self) -> bool {
        self.root
            && self.visible
            && self.uncloaked
            && !self.ours
            && !self.shell_surface
            && !self.child
            && !self.tool
            && !self.no_activate
            && (!self.owned || self.explicit_app)
    }
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub id: Identity,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub ticket: Ticket,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intent {
    Activate,
    RestoreAndActivate,
    Minimize,
}

pub fn intent(minimized: bool, is_foreground: bool) -> Intent {
    if minimized {
        Intent::RestoreAndActivate
    } else if is_foreground {
        Intent::Minimize
    } else {
        Intent::Activate
    }
}

/// The nearest task on the ownership chain represents the foreground window.
/// If an owned app explicitly has its own button, its parent is not active too.
pub fn visible_owner(chain: &[usize], mut is_task: impl FnMut(usize) -> bool) -> Option<usize> {
    chain.iter().copied().find(|&hwnd| is_task(hwnd))
}

#[derive(Default)]
pub struct Model {
    pub tasks: Vec<Task>,
    epoch: u64,
}

impl Model {
    pub fn invalidate(&mut self, lost: &HashSet<usize>, overflow: bool) -> bool {
        if !overflow && lost.is_empty() {
            return false;
        }
        let before = self.tasks.len();
        self.tasks
            .retain(|task| !overflow && !lost.contains(&task.ticket.id.handle));
        self.tasks.len() != before
    }

    /// True when a task button may need to change. Repeated OS events often
    /// produce exactly the same snapshot; avoid building the reconciliation maps.
    pub fn update(&mut self, mut observed: Vec<Observation>) -> bool {
        observed.truncate(MAX_WINDOWS);
        if self.tasks.len() == observed.len()
            && self.tasks.iter().zip(&observed).all(|(t, o)| {
                t.ticket.id == o.id
                    && t.title == o.title
                    && t.active == o.active
                    && t.minimized == o.minimized
            })
        {
            return false;
        }
        let mut identities = HashMap::new();
        observed.retain(|window| {
            let id = window.id;
            id.handle != 0
                && id.process != 0
                && id.thread != 0
                && !window.title.trim().is_empty()
                && match identities.entry(id.handle) {
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        slot.insert(id);
                        true
                    }
                    _ => false,
                }
        });
        let before = self.tasks.len();
        self.tasks
            .retain(|task| identities.get(&task.ticket.id.handle) == Some(&task.ticket.id));
        let mut changed = self.tasks.len() != before;
        let positions: HashMap<_, _> = self
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.ticket.id.handle, index))
            .collect();
        for window in observed {
            if let Some(&index) = positions.get(&window.id.handle) {
                let task = &mut self.tasks[index];
                if task.title != window.title
                    || task.active != window.active
                    || task.minimized != window.minimized
                {
                    task.title = window.title;
                    task.active = window.active;
                    task.minimized = window.minimized;
                    changed = true;
                }
            } else {
                // In practice unreachable: refuse new tickets rather than ever
                // recycling a generation after overflow.
                let Some(next) = self.epoch.checked_add(1) else {
                    continue;
                };
                self.epoch = next;
                changed = true;
                self.tasks.push(Task {
                    ticket: Ticket {
                        id: window.id,
                        generation: next,
                    },
                    title: window.title,
                    active: window.active,
                    minimized: window.minimized,
                });
            }
        }
        changed
    }

    pub fn has(&self, ticket: Ticket) -> bool {
        self.tasks.iter().any(|task| task.ticket == ticket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(handle: usize, process: u32, title: &str) -> Observation {
        Observation {
            id: Identity {
                handle,
                process,
                thread: 7,
            },
            title: title.into(),
            active: false,
            minimized: false,
        }
    }

    #[test]
    fn only_user_visible_eligible_roots_enter_the_bar() {
        let facts = Facts {
            root: true,
            visible: true,
            uncloaked: true,
            ..Default::default()
        };
        assert!(facts.eligible());
        for excluded in [
            Facts {
                root: false,
                ..facts
            },
            Facts {
                visible: false,
                ..facts
            },
            Facts {
                uncloaked: false,
                ..facts
            },
            Facts {
                ours: true,
                ..facts
            },
            Facts {
                shell_surface: true,
                ..facts
            },
            Facts {
                child: true,
                ..facts
            },
            Facts {
                tool: true,
                explicit_app: true,
                ..facts
            },
            Facts {
                no_activate: true,
                ..facts
            },
            Facts {
                owned: true,
                ..facts
            },
        ] {
            assert!(!excluded.eligible(), "{excluded:?}");
        }
        assert!(
            Facts {
                owned: true,
                explicit_app: true,
                ..facts
            }
            .eligible()
        );
    }

    #[test]
    fn handle_ticket_survives_title_focus_and_z_order_changes() {
        let mut model = Model::default();
        model.update(vec![window(1, 21, "same"), window(2, 21, "same")]);
        let before = model.tasks[0].ticket;
        let mut renamed = window(1, 21, "different");
        renamed.active = true;
        model.update(vec![window(2, 21, "same"), renamed]);
        assert_eq!(model.tasks[0].ticket, before);
        assert!(model.tasks[0].active);
        assert_eq!(model.tasks[0].title, "different");
        assert_ne!(model.tasks[0].ticket, model.tasks[1].ticket);
    }

    #[test]
    fn unchanged_and_z_order_only_snapshots_do_not_dirty_the_bar() {
        let mut m = Model::default();
        assert!(!m.update(vec![]));
        let a = window(1, 21, "Один");
        let b = window(2, 22, "Два");
        assert!(m.update(vec![a.clone(), b.clone()]));
        let first = m.tasks[0].ticket;
        assert!(!m.update(vec![a.clone(), b.clone()]));
        assert!(!m.update(vec![b.clone(), a.clone()]));
        assert_eq!(m.tasks[0].ticket, first);
        let mut delta = a;
        delta.active = true;
        assert!(m.update(vec![delta.clone(), b.clone()]));
        delta.title = "Новое имя".into();
        assert!(m.update(vec![delta.clone(), b.clone()]));
        delta.minimized = true;
        assert!(m.update(vec![delta.clone(), b.clone()]));
        assert!(!m.update(vec![delta.clone(), b]));
        assert!(m.update(vec![delta.clone()]));
        assert!(!m.invalidate(&[99].into_iter().collect(), false));
        assert!(m.invalidate(&[1].into_iter().collect(), false));
        assert!(m.update(vec![delta]));
        assert!(!m.has(first));
        assert!(m.invalidate(&HashSet::new(), true));
        assert!(!m.invalidate(&HashSet::new(), true));
    }

    #[test]
    fn nearest_independent_task_wins_over_its_parent() {
        let ownership = [11, 12, 13];
        assert_eq!(
            visible_owner(&ownership, |hwnd| [12, 13].contains(&hwnd)),
            Some(12)
        );
        assert_eq!(visible_owner(&ownership, |hwnd| hwnd == 13), Some(13));
        assert_eq!(visible_owner(&ownership, |hwnd| hwnd == 21), None);
    }

    #[test]
    fn destruction_invalidation_and_pid_changes_reject_stale_clicks() {
        let mut model = Model::default();
        model.update(vec![window(1, 21, "original")]);
        let old = model.tasks[0].ticket;
        model.invalidate(&[1].into_iter().collect(), false);
        model.update(vec![window(1, 21, "same hwnd and pid")]);
        assert!(!model.has(old));
        let next = model.tasks[0].ticket;
        model.update(vec![window(1, 42, "same hwnd, new pid")]);
        assert!(!model.has(next));
        let next = model.tasks[0].ticket;
        model.invalidate(&HashSet::new(), true);
        assert!(!model.has(next));
    }

    #[test]
    fn only_the_foreground_window_is_minimized_and_caps_are_explicit() {
        assert_eq!(intent(false, true), Intent::Minimize);
        assert_eq!(intent(false, false), Intent::Activate);
        assert_eq!(intent(true, false), Intent::RestoreAndActivate);
        let mut model = Model::default();
        model.update(
            (1..MAX_WINDOWS + 5)
                .map(|id| window(id, 21, "Task"))
                .collect(),
        );
        assert_eq!(model.tasks.len(), MAX_WINDOWS);
        model.update(vec![window(1, 21, " "), window(0, 21, "Bad")]);
        assert!(model.tasks.is_empty());
    }
}
