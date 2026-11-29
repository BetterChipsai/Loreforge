//! Input rules for maps and their parts. Titles use the page title rule (`invalid_title`).

use super::model::{AreaShape, MapPoint, MapScale, MapViewport};

/// Why a map input was rejected. Each variant maps to a stable error code and request field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MapInputError {
    #[error("names are 1–100 characters on one line")]
    InvalidName,
    #[error("labels are 1–100 characters on one line")]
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
    #[error("the shape is not a valid area on the map")]
    InvalidShape,
}

impl MapInputError {
    pub const ALL: [Self; 8] = [
        Self::InvalidName,
        Self::InvalidLabel,
        Self::InvalidBaseLabel,
        Self::InvalidPosition,
        Self::InvalidOpacity,
        Self::InvalidScale,
        Self::InvalidView,
        Self::InvalidShape,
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
            Self::InvalidShape => "invalid_shape",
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
            Self::InvalidShape => "shape",
        }
    }

    /// A short English description for the error body (the web app shows its own translation).
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidName => "Names are 1–100 characters on one line.",
            Self::InvalidLabel => "Labels are 1–100 characters on one line.",
            Self::InvalidBaseLabel => "The base image's name is at most 100 characters on one line.",
            Self::InvalidPosition => "Place the pin on the map.",
            Self::InvalidOpacity => "Opacity is between 0 and 1.",
            Self::InvalidScale => "Give the scale as a distance above zero and a unit of 1–20 characters.",
            Self::InvalidView => "The default view must point at the map.",
            Self::InvalidShape => {
                "Keep the whole area on the map image, at least 1 pixel wide and high. A polygon needs \
                 3 to 500 corners, not all on one line."
            }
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

/// A pin's or area's label: 1–100 characters on one line.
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

/// The most corners a polygon area keeps.
pub const MAX_AREA_POINTS: usize = 500;

/// An area's shape on a base image of `width` × `height` pixels (ADR-134). The web app checks the
/// same rule before it writes:
/// - every number is finite;
/// - the whole shape lies on the image, edges included, and its bounding box is at least 1 px wide
///   and 1 px high (a rectangle's sides are at least 1 px, a circle's radius at least 0.5 px);
/// - a polygon loses repeated points in a row and a closing copy of its first point. Then 3–500
///   corners must remain, and they may not all lie on one line (an exact cross product, without
///   tolerance). It may cross itself.
pub fn parse_area_shape(shape: AreaShape, width: u32, height: u32) -> Result<AreaShape, MapInputError> {
    let on_image = |x: f64, y: f64| check_position(x, y, width, height).is_ok();
    let finite = |numbers: &[f64]| numbers.iter().all(|number| number.is_finite());
    let valid = match shape {
        AreaShape::Polygon { points } => {
            let mut kept: Vec<MapPoint> = Vec::with_capacity(points.len().min(MAX_AREA_POINTS + 1));
            for point in points {
                if !finite(&[point.x, point.y]) {
                    return Err(MapInputError::InvalidShape);
                }
                if kept.last() != Some(&point) {
                    // Even without a closing point, this would be one corner too many.
                    if kept.len() > MAX_AREA_POINTS {
                        return Err(MapInputError::InvalidShape);
                    }
                    kept.push(point);
                }
            }
            if kept.len() > 1 && kept.first() == kept.last() {
                kept.pop();
            }
            let fits = (3..=MAX_AREA_POINTS).contains(&kept.len())
                && kept.iter().all(|point| on_image(point.x, point.y))
                && spans_a_pixel(&kept)
                && !on_one_line(&kept);
            fits.then_some(AreaShape::Polygon { points: kept })
        }
        AreaShape::Rectangle {
            x,
            y,
            width: w,
            height: h,
        } => (finite(&[x, y, w, h]) && w >= 1.0 && h >= 1.0 && on_image(x, y) && on_image(x + w, y + h))
            .then_some(AreaShape::Rectangle {
                x,
                y,
                width: w,
                height: h,
            }),
        AreaShape::Circle { x, y, radius } => (finite(&[x, y, radius])
            && radius >= 0.5
            && on_image(x - radius, y - radius)
            && on_image(x + radius, y + radius))
        .then_some(AreaShape::Circle { x, y, radius }),
    };
    valid.ok_or(MapInputError::InvalidShape)
}

/// Whether the points' bounding box is at least 1 px wide and 1 px high.
fn spans_a_pixel(points: &[MapPoint]) -> bool {
    let span = |value: fn(&MapPoint) -> f64| {
        let (low, high) = points
            .iter()
            .map(value)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), coordinate| {
                (low.min(coordinate), high.max(coordinate))
            });
        high - low >= 1.0
    };
    span(|point| point.x) && span(|point| point.y)
}

/// Whether every point lies on the line through the first two, by the exact cross product
/// `(b.x − a.x)·(p.y − a.y) − (b.y − a.y)·(p.x − a.x) == 0`, with no tolerance (the web app
/// computes the same expression in the same order).
fn on_one_line(points: &[MapPoint]) -> bool {
    let [a, b, rest @ ..] = points else {
        return true;
    };
    rest.iter()
        .all(|p| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) == 0.0)
}

impl AreaShape {
    /// The shape once the base image is replaced by one of another size, `old` → `new` pixels
    /// (ADR-134). Like pins, it assumes the new image shows the same area. Polygons and rectangles
    /// scale exactly; a circle's centre scales on each axis and its radius by √(fx·fy). The result
    /// is then clamped onto the new image (a circle's radius to `min(r, x, y, W−x, H−y)`), so that
    /// rounding never leaves it just off an edge, where the next edit would be refused. Stored
    /// shapes aren't held to the minimum size again (ADR-074).
    pub fn rescaled(&self, old: (u32, u32), new: (u32, u32)) -> Self {
        let factor = |new: u32, old: u32| f64::from(new) / f64::from(old.max(1));
        let (fx, fy) = (factor(new.0, old.0), factor(new.1, old.1));
        let (w, h) = (f64::from(new.0), f64::from(new.1));
        let at = |x: f64, y: f64| ((x * fx).clamp(0.0, w), (y * fy).clamp(0.0, h));
        match self {
            Self::Polygon { points } => Self::Polygon {
                points: points
                    .iter()
                    .map(|point| {
                        let (x, y) = at(point.x, point.y);
                        MapPoint { x, y }
                    })
                    .collect(),
            },
            Self::Rectangle { x, y, width, height } => {
                let (x, y) = at(*x, *y);
                Self::Rectangle {
                    x,
                    y,
                    width: fit(x, width * fx, w),
                    height: fit(y, height * fy, h),
                }
            }
            Self::Circle { x, y, radius } => {
                let (x, y) = at(*x, *y);
                let radius = (radius * (fx * fy).sqrt()).min(x).min(y);
                Self::Circle {
                    x,
                    y,
                    radius: fit(x, fit(y, radius, h), w),
                }
            }
        }
    }
}

/// `size`, or the largest size below it that keeps `start + size` within `max` as computed in
/// floating point (`max − start` can round up). `start` is already in `0..=max`.
fn fit(start: f64, size: f64, max: f64) -> f64 {
    if start + size <= max {
        return size.max(0.0);
    }
    let mut size = (max - start).max(0.0);
    while start + size > max {
        size = size.next_down();
    }
    size
}

/// A default view: a point on the base image and a zoom between −8 (far out) and 4 (close in).
pub fn parse_view(view: MapViewport, width: u32, height: u32) -> Result<MapViewport, MapInputError> {
    check_position(view.x, view.y, width, height).map_err(|_| MapInputError::InvalidView)?;
    if !view.zoom.is_finite() || !(-8.0..=4.0).contains(&view.zoom) {
        return Err(MapInputError::InvalidView);
    }
    Ok(view)
}
