use serde::{Deserialize, Serialize};

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Zoom {
    #[default]
    Fit,
    Scale(f32),
}

impl Zoom {
    pub fn scale(self, fit_scale: f32) -> f32 {
        match self {
            Self::Fit => fit_scale,
            Self::Scale(scale) => scale,
        }
    }

    pub fn step(self, fit_scale: f32, inward: bool) -> Self {
        let current = self.scale(fit_scale);
        let factor = if inward { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
        Self::Scale((current * factor).clamp(MIN_ZOOM, MAX_ZOOM))
    }
}

/// Returns the offset needed to keep an image-space point under the same viewport point.
pub fn anchored_offset(
    old_offset: f32,
    anchor: f32,
    old_image_start: f32,
    new_image_start: f32,
    scale_ratio: f32,
    max_offset: f32,
) -> f32 {
    (new_image_start + (old_offset + anchor - old_image_start) * scale_ratio - anchor)
        .clamp(0.0, max_offset.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_has_limits_and_fit_is_distinct() {
        assert_eq!(Zoom::Scale(8.0).step(1.0, true), Zoom::Scale(8.0));
        assert_eq!(Zoom::Scale(0.1).step(1.0, false), Zoom::Scale(0.1));
        assert_eq!(Zoom::Fit.scale(0.5), 0.5);
        assert_eq!(Zoom::Fit.step(0.5, true), Zoom::Scale(0.6));
    }

    #[test]
    fn anchoring_tracks_image_space_and_clamps_at_edges() {
        assert_eq!(anchored_offset(100.0, 50.0, 0.0, 0.0, 2.0, 1000.0), 250.0);
        assert_eq!(anchored_offset(0.0, 50.0, 25.0, 0.0, 0.5, 100.0), 0.0);
        assert_eq!(anchored_offset(100.0, 50.0, 0.0, 0.0, 2.0, 200.0), 200.0);
    }
}
