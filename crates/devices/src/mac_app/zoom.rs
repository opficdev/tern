//! How big the mirrored window's picture is drawn: fitted to the space, or
//! at the window's own size, point for point.

use crate::device::fit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Zoom {
    /// As big as fits the space, and never bigger than the window, so a
    /// small window stays sharp.
    #[default]
    Fit,
    /// Point for point, scrolled when it does not fit.
    Actual,
}

/// The picture's size in points, for a window `window` points wide and tall
/// in a space `space` points wide and tall.
pub fn picture_size(zoom: Zoom, window: (f64, f64), space: (f32, f32)) -> (f32, f32) {
    let (width, height) = (window.0 as f32, window.1 as f32);
    if width <= 0. || height <= 0. {
        return (0., 0.);
    }
    match zoom {
        Zoom::Actual => (width, height),
        Zoom::Fit => {
            let (fitted, _) = fit(width / height, space.0, space.1);
            let scale = (fitted / width).min(1.);
            (width * scale, height * scale)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_big_window_fits_the_space_in_its_shape() {
        assert_eq!(
            picture_size(Zoom::Fit, (1600., 1000.), (800., 800.)),
            (800., 500.)
        );
        assert_eq!(
            picture_size(Zoom::Fit, (1000., 1600.), (800., 800.)),
            (500., 800.)
        );
    }

    #[test]
    fn a_small_window_is_never_enlarged() {
        assert_eq!(
            picture_size(Zoom::Fit, (400., 300.), (800., 800.)),
            (400., 300.)
        );
    }

    #[test]
    fn actual_size_is_the_windows_own_whatever_the_space() {
        assert_eq!(
            picture_size(Zoom::Actual, (1600., 1000.), (800., 800.)),
            (1600., 1000.)
        );
        assert_eq!(
            picture_size(Zoom::Actual, (0., 10.), (800., 800.)),
            (0., 0.)
        );
    }
}
