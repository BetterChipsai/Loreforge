//! Gated values (SPEC §5.1, §6): a value with an optional audience of its own. An absent audience
//! inherits the container's; the effective audience is always the intersection with every
//! container (INV-3), so a gated value can narrow but never widen what holds it.
//!
//! The value is optional too: a DM can set who may see a field before filling it in. For players
//! a slot without a visible value is omitted entirely, exactly like a hidden one (ADR-017).

use serde::{Deserialize, Serialize};

use crate::audience::Audience;

/// A value plus its own audience. Players never receive the audience (INV-4): projection strips
/// it, and a slot whose value a viewer may not see is removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Gated<T> {
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    /// Absent: inherits the container's audience. Only ever sent to DMs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<Audience>,
}

impl<T> Default for Gated<T> {
    fn default() -> Self {
        Self {
            value: None,
            audience: None,
        }
    }
}

impl<T> Gated<T> {
    pub const fn inherit(value: T) -> Self {
        Self {
            value: Some(value),
            audience: None,
        }
    }

    pub const fn with(value: T, audience: Audience) -> Self {
        Self {
            value: Some(value),
            audience: Some(audience),
        }
    }

    /// Neither a value nor an audience: the slot is omitted.
    pub const fn is_empty(&self) -> bool {
        self.value.is_none() && self.audience.is_none()
    }

    /// The effective audience inside a container whose effective audience is `container`.
    pub fn effective(&self, container: &Audience) -> Audience {
        Audience::narrow(self.audience.as_ref(), container)
    }
}
