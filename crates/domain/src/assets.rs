//! Uploaded images (SPEC §9): the DM's view of them, and the one check that decides who may fetch
//! an asset's files.
//!
//! An asset's files are served only with an [`AccessGrant`], which only [`grant_access`] issues: a
//! DM may fetch any asset, a player one that a slot they can see uses. "Uses" are the rows of
//! `asset_refs` (a page's image, images in its body and in its sheet's rich-text fields), each with
//! the audience of its slot inside the page; the check intersects that with the page and its
//! universe as they are now, so an asset used nowhere a player can see is a 404 like a missing one
//! (INV-4). Unused assets are DM-only.

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::NotPermitted;
use crate::audience::Audience;
use crate::pages::{PageNode, effective_audience, page_visible};
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// The format of an asset's served files. Every upload is re-encoded: JPEG, or PNG when the image
/// has transparency (ADR-036).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ImageFormat {
    Jpeg,
    Png,
}

impl ImageFormat {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        [Self::Jpeg, Self::Png]
            .into_iter()
            .find(|format| format.key() == key)
    }

    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }
}

/// An uploaded image, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRecord {
    pub id: Uuid,
    /// The uploaded file's name, cleaned ([`clean_filename`]). Only the DM's library shows it; it
    /// is never a path and never reaches players.
    pub filename: String,
    pub format: ImageFormat,
    /// The display file's size in pixels.
    pub width: u32,
    pub height: u32,
    pub created_at: OffsetDateTime,
}

/// A slot that uses an asset: the page holding it (as stored, trashed or not), the page's universe
/// audience, and the audience of the slot inside the page (`None`: open to the whole page).
#[derive(Debug, Clone)]
pub struct AssetUse {
    pub page: PageNode,
    pub universe_audience: Audience,
    pub slot: Option<Audience>,
}

/// Which file a grant covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantedFile {
    /// Any file of an uploaded asset.
    Asset,
    /// One file of a map or layer image.
    Map(crate::maps::MapFile),
}

/// Proof that a viewer may receive an image file. Only [`grant_access`] (assets) and
/// [`grant_map_file`](crate::maps::grant_map_file) make one, and the server's file reply takes
/// nothing else (INV-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    subject: Uuid,
    format: ImageFormat,
    file: GrantedFile,
}

impl AccessGrant {
    pub(crate) const fn new(subject: Uuid, format: ImageFormat, file: GrantedFile) -> Self {
        Self {
            subject,
            format,
            file,
        }
    }

    /// The asset's or map image's id.
    pub fn asset(&self) -> Uuid {
        self.subject
    }

    /// The granted file's format.
    pub fn format(&self) -> ImageFormat {
        self.format
    }

    pub fn file(&self) -> GrantedFile {
        self.file
    }
}

/// Whether `viewer` may fetch the files of `asset`, used in `uses`: always for DMs; for a player,
/// if some use sits on a page they can see (outside the trash, admitted by universe and page) in
/// a slot that admits them.
pub fn grant_access(viewer: &Viewer, asset: &AssetRecord, uses: &[AssetUse]) -> Option<AccessGrant> {
    let allowed = viewer.is_dm()
        || uses.iter().any(|used| {
            page_visible(
                viewer,
                &used.universe_audience,
                &used.page.audience,
                used.page.deleted,
            ) && Audience::narrow(
                used.slot.as_ref(),
                &effective_audience(&used.universe_audience, &used.page.audience),
            )
            .admits(viewer)
        });
    allowed.then(|| AccessGrant::new(asset.id, asset.format, GrantedFile::Asset))
}

/// The longest filename kept, in characters.
pub const MAX_FILENAME_CHARS: usize = 200;

/// An uploaded file's name as the library shows it: the last path segment, without control
/// characters, trimmed and shortened; "image" when nothing is left.
pub fn clean_filename(raw: &str) -> String {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_FILENAME_CHARS)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "image".to_owned()
    } else {
        name.to_owned()
    }
}

/// An uploaded image, as the DM's library shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssetView {
    pub id: Uuid,
    pub filename: String,
    pub format: ImageFormat,
    /// The display file's size in pixels.
    pub width: u32,
    pub height: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

fn view(asset: &AssetRecord) -> AssetView {
    AssetView {
        id: asset.id,
        filename: asset.filename.clone(),
        format: asset.format,
        width: asset.width,
        height: asset.height,
        created_at: asset.created_at,
    }
}

/// One asset for a DM (the library and the upload reply are DM-only).
pub fn project_asset(viewer: &Viewer, asset: &AssetRecord) -> Result<Projected<AssetView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(view(asset)))
}

/// The DM's library, newest first as given.
pub fn project_assets(
    viewer: &Viewer,
    assets: &[AssetRecord],
) -> Result<Projected<Vec<AssetView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(assets.iter().map(view).collect()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::accounts::Role;
    use crate::pages::PageKind;

    const A: Uuid = Uuid::from_u128(1);
    const B: Uuid = Uuid::from_u128(2);

    fn asset() -> AssetRecord {
        AssetRecord {
            id: Uuid::from_u128(0xa55e7),
            filename: "tower.png".to_owned(),
            format: ImageFormat::Png,
            width: 10,
            height: 10,
            created_at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn used(page: Audience, universe: Audience, slot: Option<Audience>, deleted: bool) -> AssetUse {
        AssetUse {
            page: PageNode {
                id: Uuid::from_u128(0x10),
                parent_id: None,
                kind: PageKind::Generic,
                title: "Page".to_owned(),
                slug: "page".to_owned(),
                audience: page,
                deleted,
            },
            universe_audience: universe,
            slot,
        }
    }

    fn player(id: Uuid) -> Viewer {
        Viewer::new(id, Role::Player)
    }

    #[test]
    fn dms_may_fetch_any_asset_even_unused() {
        let dm = Viewer::new(Uuid::from_u128(9), Role::Dm);
        assert!(grant_access(&dm, &asset(), &[]).is_some());
    }

    #[test]
    fn unused_assets_are_dm_only() {
        assert!(grant_access(&player(A), &asset(), &[]).is_none());
    }

    #[test]
    fn a_player_needs_a_use_they_can_see() {
        let all = Audience::AllPlayers;
        let only_a = Audience::players([A]);
        // An open slot on a page everyone sees.
        let open = used(all.clone(), all.clone(), None, false);
        assert!(grant_access(&player(B), &asset(), &[open]).is_some());
        // A secret block for A: B can't, A can.
        let secret = used(all.clone(), all.clone(), Some(only_a.clone()), false);
        assert!(grant_access(&player(B), &asset(), std::slice::from_ref(&secret)).is_none());
        assert!(grant_access(&player(A), &asset(), &[secret]).is_some());
        // A slot can't widen its page, nor a page its universe (INV-3).
        let narrow_page = used(only_a.clone(), all.clone(), Some(all.clone()), false);
        assert!(grant_access(&player(B), &asset(), &[narrow_page]).is_none());
        let narrow_universe = used(all.clone(), only_a.clone(), None, false);
        assert!(grant_access(&player(B), &asset(), &[narrow_universe]).is_none());
        // The trash hides every use on the page.
        let trashed = used(all.clone(), all.clone(), None, true);
        assert!(grant_access(&player(A), &asset(), &[trashed]).is_none());
    }

    #[test]
    fn one_visible_use_is_enough() {
        let all = Audience::AllPlayers;
        let uses = [
            used(all.clone(), all.clone(), Some(Audience::Dm), false),
            used(all.clone(), all.clone(), None, false),
        ];
        assert!(grant_access(&player(B), &asset(), &uses).is_some());
    }

    #[test]
    fn filenames_lose_paths_and_control_characters() {
        assert_eq!(clean_filename("C:\\Users\\dm\\Desktop\\map.png"), "map.png");
        assert_eq!(clean_filename("../../etc/passwd"), "passwd");
        assert_eq!(clean_filename(" tower\u{0}\n.jpg "), "tower.jpg");
        assert_eq!(clean_filename("/"), "image");
        assert_eq!(
            clean_filename(&"x".repeat(300)).chars().count(),
            MAX_FILENAME_CHARS
        );
    }

    #[test]
    fn the_library_is_dm_only() {
        assert!(project_assets(&player(A), &[asset()]).is_err());
        assert!(project_asset(&player(A), &asset()).is_err());
    }
}
