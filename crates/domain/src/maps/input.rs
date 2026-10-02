//! Input rules for maps and their parts. Titles use the page title rule (`invalid_title`).

use super::model::{MapScale, MapViewport};

/// Why a map input was rejected. Each variant maps to a stable error code and request field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MapInputError {
    #[error("names are 1–100 characters on one line")]
    InvalidName,
    #[error("pin labels are 1–100 characters on one line")]
    InvalidLabel,
    #[error("the base label is at most 100 characters on one line")]
    InvalidBaseLabel,
    #[error("the position is outside the map")]
    InvalidPosition,
    #[error("opacity is between 0 and 1")]
    InvalidOpacity,
    #[error("the scale needs a distance above zero and a unit of 1–20 characters")]
    InvalidScale,
    #[error("the default view is outside the map")]
    InvalidView,
}

impl MapInputError {
    pub const ALL: [Self; 7] = [
        Self::InvalidName,
        Self::InvalidLabel,
        Self::InvalidBaseLabel,
        Self::InvalidPosition,
        Self::InvalidOpacity,
        Self::InvalidScale,
        Self::InvalidView,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidName => "invalid_map_name",
            Self::InvalidLabel => "invalid_pin_label",
            Self::InvalidBaseLabel => "invalid_base_label",
            Self::InvalidPosition => "invalid_position",
            Self::InvalidOpacity => "invalid_opacity",
            Self::InvalidScale => "invalid_scale",
            Self::InvalidView => "invalid_view",
        }
    }

    pub const fn field(self) -> &'static str {
        match self {
            Self::InvalidName => "name",
            Self::InvalidLabel => "label",
            Self::InvalidBaseLabel => "baseLabel",
            Self::InvalidPosition => "x",
            Self::InvalidOpacity => "opacity",
            Self::InvalidScale => "scale",
            Self::InvalidView => "defaultView",
        }
    }

    /// A short English description for the error body (the web app shows its own translation).
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidName => "Names are 1–100 characters on one line.",
            Self::InvalidLabel => "Pin labels are 1–100 characters on one line.",
            Self::InvalidBaseLabel => "The base image's name is at most 100 characters on one line.",
            Self::InvalidPosition => "Place the pin on the map.",
            Self::InvalidOpacity => "Opacity is between 0 and 1.",
            Self::InvalidScale => "Give the scale as a distance above zero and a unit of 1–20 characters.",
            Self::InvalidView => "The default view must point at the map.",
        }
    }
}

fn one_line(raw: &str, max: usize) -> Option<String> {
    let value = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = value.chars().count();
    ((1..=max).contains(&length) && !value.chars().any(char::is_control)).then_some(value)
}

/// A layer or pin group name: 1–100 characters on one line.
pub fn parse_name(raw: &str) -> Result<String, MapInputError> {
    one_line(raw, 100).ok_or(MapInputError::InvalidName)
}

/// A pin label: 1–100 characters on one line.
pub fn parse_pin_label(raw: &str) -> Result<String, MapInputError> {
    one_line(raw, 100).ok_or(MapInputError::InvalidLabel)
}

/// What the legend calls the base image (e.g. "Surface"); blank means none.
pub fn parse_base_label(raw: Option<&str>) -> Result<Option<String>, MapInputError> {
    let Some(raw) = raw else { return Ok(None) };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    one_line(raw, 100)
        .map(Some)
        .ok_or(MapInputError::InvalidBaseLabel)
}

/// A point on an image of `width` × `height` pixels, edges included.
pub fn check_position(x: f64, y: f64, width: u32, height: u32) -> Result<(), MapInputError> {
    let inside = |value: f64, max: u32| value.is_finite() && (0.0..=f64::from(max)).contains(&value);
    if inside(x, width) && inside(y, height) {
        Ok(())
    } else {
        Err(MapInputError::InvalidPosition)
    }
}

/// An overlay's opacity, 0–1.
pub fn parse_opacity(value: f64) -> Result<f64, MapInputError> {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        Ok(value)
    } else {
        Err(MapInputError::InvalidOpacity)
    }
}

/// A scale: a distance per pixel above zero (and below a billion), and a short unit.
pub fn parse_scale(scale: MapScale) -> Result<MapScale, MapInputError> {
    let unit = one_line(&scale.unit, 20).ok_or(MapInputError::InvalidScale)?;
    if !scale.distance.is_finite() || scale.distance <= 0.0 || scale.distance >= 1e9 {
        return Err(MapInputError::InvalidScale);
    }
    Ok(MapScale {
        distance: scale.distance,
        unit,
    })
}

impl MapScale {
    /// The scale once the base image is replaced by one of another size, `old` → `new` pixels.
    /// Like pins, it assumes the new image shows the same area, so the distance per pixel shrinks
    /// as the image grows. `None` when the proportions changed (by more than 1 %), so that no one
    /// distance per pixel fits both directions, or when the result is out of range.
    pub fn rescaled(&self, old: (u32, u32), new: (u32, u32)) -> Option<Self> {
        let factor = |new: u32, old: u32| f64::from(new) / f64::from(old.max(1));
        let (x, y) = (factor(new.0, old.0), factor(new.1, old.1));
        if (x - y).abs() > 0.01 * x.max(y) {
            return None;
        }
        parse_scale(Self {
            distance: self.distance / f64::midpoint(x, y),
            unit: self.unit.clone(),
        })
        .ok()
    }
}

/// A default view: a point on the base image and a zoom between −8 (far out) and 4 (close in).
pub fn parse_view(view: MapViewport, width: u32, height: u32) -> Result<MapViewport, MapInputError> {
    check_position(view.x, view.y, width, height).map_err(|_| MapInputError::InvalidView)?;
    if !view.zoom.is_finite() || !(-8.0..=4.0).contains(&view.zoom) {
        return Err(MapInputError::InvalidView);
    }
    Ok(view)
}
