//! Who may change content. DM-only in v1; DM-granted player edit rights (SPEC §13) slot in here.

use crate::accounts::NotPermitted;
use crate::viewer::Viewer;

/// Whether `viewer` may create, change or delete world content.
pub fn authorize_content_write(viewer: &Viewer) -> Result<(), NotPermitted> {
    viewer.require_dm()
}
