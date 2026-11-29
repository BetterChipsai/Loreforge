//! Map records as the server loads them, and the small vocabularies they use.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::assets::ImageFormat;
use crate::audience::Audience;
use crate::richtext::Doc;

/// Floors replace the base image, one at a time (e.g. dungeon levels); overlays stack on top of it
/// with their own opacity (e.g. borders). Both are stretched to the base image's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum LayerKind {
    Floor,
    Overlay,
}

impl LayerKind {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Overlay => "overlay",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        [Self::Floor, Self::Overlay]
            .into_iter()
            .find(|kind| kind.key() == key)
    }
}

macro_rules! vocabulary {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $key:literal),* $(,)? }) => {
        $(#[$doc])*
        // The keys are the variants in camelCase (a test checks): utoipa can't read a rename passed
        // through a macro, so the schema would show the variant names otherwise.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(rename_all = "camelCase")]
        pub enum $name {
            $($variant,)*
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => $key,)*
                }
            }

            pub fn parse(key: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.key() == key)
            }
        }
    };
}

vocabulary! {
    /// Pin icons: a small set of Lucide icons (the web app maps each key to its icon).
    PinIcon {
        MapPin = "mapPin",
        Castle = "castle",
        House = "house",
        Church = "church",
        Landmark = "landmark",
        Store = "store",
        Beer = "beer",
        Bed = "bed",
        Tent = "tent",
        Mountain = "mountain",
        Trees = "trees",
        Waves = "waves",
        Anchor = "anchor",
        Ship = "ship",
        Bridge = "bridge",
        Skull = "skull",
        Swords = "swords",
        Shield = "shield",
        Crown = "crown",
        Flag = "flag",
        Gem = "gem",
        Key = "key",
        Scroll = "scroll",
        Flame = "flame",
        Eye = "eye",
        DoorOpen = "doorOpen",
        Star = "star",
        Sparkles = "sparkles",
        BookOpen = "bookOpen",
        Hammer = "hammer",
        Pickaxe = "pickaxe",
        Ghost = "ghost",
        Footprints = "footprints",
        Compass = "compass",
        Wheat = "wheat",
        Fish = "fish",
        Coins = "coins",
        Circle = "circle",
    }
}

vocabulary! {
    /// Pin colours: a fixed palette the web app styles for both themes (no free colours, so no
    /// inline styles under the CSP).
    PinColor {
        Ink = "ink",
        Wax = "wax",
        Verdigris = "verdigris",
        Ochre = "ochre",
        Moss = "moss",
        Sea = "sea",
        Plum = "plum",
        Slate = "slate",
    }
}

/// Distance per base-image pixel (SPEC §8 "optional scale"), kept for a later measuring tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapScale {
    /// How far one base-image pixel is, in `unit`. Greater than zero.
    pub distance: f64,
    /// For example "miles" or "km": 1–20 characters.
    pub unit: String,
}

/// Where the map opens: a point in base-image pixels and a zoom relative to the native size
/// (0 = one image pixel per screen pixel, −1 = half that, …).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapViewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// Where a pin leads (SPEC §8): a page, another map, or nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum PinLink {
    Page(Uuid),
    Map(Uuid),
}

/// A point in base-image pixels, origin top-left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapPoint {
    pub x: f64,
    pub y: f64,
}

/// The outline of an area (ADR-134), in base-image pixels with the origin at the top left. The
/// whole shape lies on the image, and its bounding box is at least 1 px wide and 1 px high.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AreaShape {
    /// 3–500 corners in drawing order, not all on one line; the last joins the first. It may cross
    /// itself (drawn even-odd).
    Polygon {
        #[cfg_attr(feature = "openapi", schema(min_items = 3, max_items = 500))]
        points: Vec<MapPoint>,
    },
    /// Axis-aligned: the top-left corner and the size, each side at least 1 px.
    Rectangle { x: f64, y: f64, width: f64, height: f64 },
    /// The centre and the radius, at least 0.5 px; the whole circle lies on the image.
    Circle { x: f64, y: f64, radius: f64 },
}

/// The processing state of a map or layer image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ImageStatus {
    Processing,
    Ready,
    Failed,
}

impl ImageStatus {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Processing => "processing",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        [Self::Processing, Self::Ready, Self::Failed]
            .into_iter()
            .find(|status| status.key() == key)
    }
}

/// An image behind a map (`layer: None`) or a layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapImageRecord {
    pub id: Uuid,
    pub map: Uuid,
    pub layer: Option<Uuid>,
    pub width: u32,
    pub height: u32,
    /// Known once processed.
    pub format: Option<ImageFormat>,
    pub status: ImageStatus,
    /// Why processing failed (an error code).
    pub error: Option<String>,
    pub created_at: OffsetDateTime,
}

/// A map as loaded by the server.
#[derive(Debug, Clone, PartialEq)]
pub struct MapRecord {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub title: String,
    pub description: Option<Doc>,
    pub base_label: Option<String>,
    pub audience: Audience,
    pub depicts: Option<Uuid>,
    pub scale: Option<MapScale>,
    pub default_view: Option<MapViewport>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerRecord {
    pub id: Uuid,
    pub map: Uuid,
    pub kind: LayerKind,
    pub name: String,
    pub audience: Audience,
    pub default_on: bool,
    /// Overlays only; floors are opaque.
    pub opacity: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinGroupRecord {
    pub id: Uuid,
    pub map: Uuid,
    pub name: String,
    pub color: PinColor,
    pub icon: PinIcon,
    pub audience: Audience,
    pub default_on: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PinRecord {
    pub id: Uuid,
    pub map: Uuid,
    /// Base-image pixels, origin top-left.
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub show_label: bool,
    /// `None`: the group's, or the default.
    pub icon: Option<PinIcon>,
    pub color: Option<PinColor>,
    /// Pin-description profile (paragraphs, emphasis, links, mentions).
    pub description: Option<Doc>,
    pub link: Option<PinLink>,
    /// `None`: the pin sits on the base image.
    pub floor: Option<Uuid>,
    pub group: Option<Uuid>,
    pub audience: Audience,
}

/// A region of a map drawn as a polygon, a rectangle or a circle (ADR-134). Everything else works
/// like a pin, without an icon.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaRecord {
    pub id: Uuid,
    pub map: Uuid,
    pub shape: AreaShape,
    pub label: String,
    pub show_label: bool,
    /// `None`: the group's, or the default.
    pub color: Option<PinColor>,
    /// Pin-description profile (paragraphs, emphasis, links, mentions).
    pub description: Option<Doc>,
    pub link: Option<PinLink>,
    /// `None`: the area lies on the base image.
    pub floor: Option<Uuid>,
    pub group: Option<Uuid>,
    pub audience: Audience,
}

/// Another map, as a candidate link target or list entry: enough to decide visibility and name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapCandidate {
    pub id: Uuid,
    pub title: String,
    pub audience: Audience,
    pub universe_audience: Audience,
    /// The ready base image, for thumbnails.
    pub image: Option<Uuid>,
}
