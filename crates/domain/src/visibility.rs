//! The projection layer (SPEC §4, INV-2).
//!
//! Every response body that leaves the server is a [`Projected<T>`]. Only this crate can construct
//! one: content goes through a projector that takes a viewer, and the few non-content responses
//! (health, errors, session info) go through [`Projected::non_content`], which is limited to the
//! types registered in [`NON_CONTENT_TYPES`].

/// A value that has passed the projection layer and may be sent to the viewer it was made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projected<T>(T);

impl<T> Projected<T> {
    /// Only projectors inside this crate may wrap content.
    pub(crate) fn new(value: T) -> Self {
        Self(value)
    }

    pub fn get(&self) -> &T {
        &self.0
    }

    /// Unwraps a projected value to nest it in a larger view for the same viewer (crate only).
    pub(crate) fn into_inner(self) -> T {
        self.0
    }
}

impl<T: NonContent> Projected<T> {
    /// Wraps a response that carries no world content, so it needs no viewer-specific projection.
    pub fn non_content(value: T) -> Self {
        Self(value)
    }
}

mod sealed {
    pub trait Sealed {}
}

/// Marker for response types that never contain world content. Sealed: only this crate can
/// implement it, and every implementation is listed in [`NON_CONTENT_TYPES`].
pub trait NonContent: sealed::Sealed {}

macro_rules! non_content {
    ($($ty:ident),* $(,)?) => {
        $(
            impl sealed::Sealed for crate::views::$ty {}
            impl NonContent for crate::views::$ty {}
        )*
        /// Every type allowed to bypass the content projectors. Changing this list is a security
        /// decision and must be reflected in the pinned test below.
        pub const NON_CONTENT_TYPES: &[&str] = &[$(stringify!($ty)),*];
    };
}

non_content!(HealthView, ErrorEnvelope, SetupStatusView);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_content_list_is_pinned() {
        assert_eq!(
            NON_CONTENT_TYPES,
            &["HealthView", "ErrorEnvelope", "SetupStatusView"]
        );
    }
}
