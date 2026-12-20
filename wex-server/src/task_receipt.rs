//! Domain-neutral task views. Adapters own persistence, authorization, and payload encoding:
//! a result reference here identifies a task's result, not a path or a public route.

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome<T> {
    Pending,
    Interrupted,
    Completed(T),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskStatus {
    Pending,
    Interrupted,
    Completed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Interrupted => "interrupted",
            Self::Completed => "completed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResultRef<'a> {
    pub task_id: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Receipt<'a> {
    pub task_id: &'a str,
    pub status: TaskStatus,
    pub result_ref: Option<ResultRef<'a>>,
}

pub struct ResultHandoff<'a, T> {
    pub reference: ResultRef<'a>,
    pub value: &'a T,
}

impl<T> Outcome<T> {
    pub fn receipt<'a>(&self, task_id: &'a str) -> Receipt<'a> {
        let status = match self {
            Self::Pending => TaskStatus::Pending,
            Self::Interrupted => TaskStatus::Interrupted,
            Self::Completed(_) => TaskStatus::Completed,
        };
        Receipt {
            task_id,
            status,
            result_ref: (status == TaskStatus::Completed).then_some(ResultRef { task_id }),
        }
    }

    pub fn result<'a>(&'a self, task_id: &'a str) -> Option<ResultHandoff<'a, T>> {
        match self {
            Self::Completed(value) => Some(ResultHandoff { reference: ResultRef { task_id }, value }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_byte_count_uses_the_same_receipt_and_typed_result_handoff() {
        let id = "text-count";
        let pending: Outcome<usize> = Outcome::Pending;
        let interrupted: Outcome<usize> = Outcome::Interrupted;
        assert_eq!(pending.receipt(id).status, TaskStatus::Pending);
        assert_eq!(interrupted.receipt(id).status, TaskStatus::Interrupted);
        assert_eq!(pending.receipt(id).result_ref, None);
        assert_eq!(interrupted.receipt(id).result_ref, None);
        assert!(pending.result(id).is_none() && interrupted.result(id).is_none());

        let complete = Outcome::Completed("hello!".len());
        let receipt = complete.receipt(id);
        let handoff = complete.result(id).unwrap();
        assert_eq!(receipt.task_id, id);
        assert_eq!(receipt.status, TaskStatus::Completed);
        assert_eq!(receipt.result_ref, Some(handoff.reference));
        assert_eq!(handoff.reference.task_id, id);
        assert_eq!(*handoff.value, 6);
    }
}
