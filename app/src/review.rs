//! Approval belongs to the preview that was painted. A worker can replace the
//! model before GPUI delivers the last frame's click, or between press and
//! release. A repeated preview gets a fresh key even for identical contents.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReviewId(u64);

pub(crate) struct Review<T> {
    id: ReviewId,
    value: Arc<T>,
}

impl<T> Review<T> {
    pub(crate) fn new(value: Arc<T>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: ReviewId(NEXT.fetch_add(1, Ordering::Relaxed)),
            value,
        }
    }

    pub(crate) fn id(&self) -> ReviewId {
        self.id
    }

    pub(crate) fn snapshot(&self) -> Arc<T> {
        self.value.clone()
    }

    pub(crate) fn confirm(&self, shown: Option<ReviewId>) -> Option<Arc<T>> {
        (shown == Some(self.id)).then(|| self.value.clone())
    }
}

impl<T> std::ops::Deref for Review<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl ReviewId {
    /// Scope mouse-down state to one review. The probe still reports the
    /// ordinary visible button name, never an object address or user data.
    pub(crate) fn button(name: &'static str, shown: Option<Self>) -> (&'static str, u64) {
        (name, shown.map_or(0, |id| id.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_preview_button_cannot_confirm_a_finished_or_replaced_review() {
        let value = Arc::new("same target");
        let first = Review::new(value.clone());
        assert!(first.confirm(None).is_none());
        let shown = Some(first.id());
        assert!(Arc::ptr_eq(&first.confirm(shown).unwrap(), &value));
        let replaced = Review::new(value);
        assert!(replaced.confirm(shown).is_none());
        assert!(first.confirm(Some(replaced.id())).is_none());
    }

    #[test]
    fn press_and_release_cannot_span_modes_or_consecutive_approvals() {
        let name = "connect-submit";
        let old = Review::new(Arc::new("remote"));
        let refreshed = Review::new(Arc::new("remote"));
        let other = Review::new(Arc::new(2));
        let button = ReviewId::button(name, Some(old.id()));
        assert_ne!(button, ReviewId::button(name, None));
        assert_ne!(button, ReviewId::button(name, Some(refreshed.id())));
        assert_ne!(button, ReviewId::button(name, Some(other.id())));
        assert_ne!(button, ReviewId::button("sync-confirm", Some(old.id())));
        assert!(other.confirm(Some(old.id())).is_none());
    }
}
