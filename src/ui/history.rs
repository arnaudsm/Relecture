#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditAction {
    Accept(usize),
    Dismiss(usize),
}

#[derive(Default)]
pub(super) struct EditHistory {
    applied: Vec<EditAction>,
    undone: Vec<EditAction>,
}

impl EditHistory {
    pub(super) fn record(&mut self, action: EditAction) {
        self.applied.push(action);
        self.undone.clear();
    }

    pub(super) fn step(&mut self, redo: bool) -> Option<EditAction> {
        let (from, to) = if redo {
            (&mut self.undone, &mut self.applied)
        } else {
            (&mut self.applied, &mut self.undone)
        };
        let action = from.pop()?;
        to.push(action);
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::{EditAction::*, *};

    #[test]
    fn reverses_changes_in_order_and_replays_them_in_order() {
        let mut history = EditHistory::default();
        assert_eq!(history.step(false), None);
        history.record(Accept(4));
        history.record(Dismiss(1));
        assert_eq!(history.step(false), Some(Dismiss(1)));
        assert_eq!(history.step(false), Some(Accept(4)));
        assert_eq!(history.step(false), None);
        assert_eq!(history.step(true), Some(Accept(4)));
        assert_eq!(history.step(true), Some(Dismiss(1)));
        assert_eq!(history.step(true), None);
    }

    #[test]
    fn a_new_change_discards_the_redo_branch() {
        let mut history = EditHistory::default();
        history.record(Accept(0));
        history.record(Accept(1));
        assert_eq!(history.step(false), Some(Accept(1)));
        history.record(Dismiss(2));
        assert_eq!(history.step(true), None);
        assert_eq!(history.step(false), Some(Dismiss(2)));
        assert_eq!(history.step(false), Some(Accept(0)));
        assert_eq!(history.step(false), None);
    }
}
