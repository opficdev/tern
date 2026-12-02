//! Which files the file panel shows as a picture, as upstream's
//! `isWorkspaceImagePreviewPath` decides, and how big it rasterizes one.
//!
//! The panel gets a file as text from the server, so of upstream's image
//! extensions only SVG, which is text, can be drawn from what it gets.

use std::path::Path;

/// The most bytes of an SVG the panel draws, as many as the server sends
/// before it cuts a file short (upstream's `PROJECT_READ_FILE_MAX_BYTES`).
pub const MAX_PICTURE_BYTES: usize = 1024 * 1024;

/// The longest side, in pixels, the panel rasterizes a picture at. A
/// larger one is drawn smaller, so a huge canvas does not take hundreds of
/// megabytes.
pub const MAX_RASTER_SIDE: f32 = 4096.;

/// How many pixels a picture's point takes, so it stays sharp on Retina
/// screens.
const RASTER_SCALE: f32 = 2.;

/// The room left around a picture on each side, upstream's `p-4`.
pub const FIT_MARGIN: f32 = 16.;

/// How the panel first shows a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    /// As its text: it is not a picture.
    Source,
    /// As a picture, with its text a toggle away.
    Picture,
    /// As its text, though it is a picture, saying why.
    Unavailable(Unavailable),
}

/// Why a picture shows as its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// The server sent only its start.
    CutShort,
    /// It is more than [`MAX_PICTURE_BYTES`].
    TooLarge,
    /// Its text is not a picture that can be drawn.
    Broken,
}

/// Whether the file at `path` is a picture the panel can draw from its
/// text.
pub fn is_picture(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

/// How the panel first shows the file at `path`, `len` bytes long as read,
/// and cut short by the server when `truncated`.
pub fn preview(path: &str, len: usize, truncated: bool) -> Preview {
    if !is_picture(path) {
        Preview::Source
    } else if truncated {
        Preview::Unavailable(Unavailable::CutShort)
    } else if len > MAX_PICTURE_BYTES {
        Preview::Unavailable(Unavailable::TooLarge)
    } else {
        Preview::Picture
    }
}

/// The pixels a picture `natural` points big is rasterized at: twice its
/// size, with the longest side at most [`MAX_RASTER_SIDE`], and never
/// zero. `None` when its size is not a real size.
pub fn raster_size(natural: (f32, f32)) -> Option<(u32, u32)> {
    let (width, height) = natural;
    if !(width.is_finite() && height.is_finite() && width > 0. && height > 0.) {
        return None;
    }
    let scale = RASTER_SCALE.min(MAX_RASTER_SIDE / width.max(height));
    let side = |length: f32| ((length * scale).round() as u32).max(1);
    Some((side(width), side(height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_svg_files_are_pictures() {
        assert!(is_picture("assets/logo.svg"));
        assert!(is_picture("/tmp/ICON.SVG"));
        assert!(!is_picture("logo.png"));
        assert!(!is_picture("logo.svgz"));
        assert!(!is_picture("svg"));
        assert!(!is_picture("notes.svg.md"));
    }

    #[test]
    fn a_picture_shows_as_text_when_it_cannot_be_drawn_whole() {
        assert_eq!(preview("main.rs", 10, false), Preview::Source);
        assert_eq!(preview("main.rs", 10, true), Preview::Source);
        assert_eq!(preview("logo.svg", 10, false), Preview::Picture);
        assert_eq!(
            preview("logo.svg", MAX_PICTURE_BYTES, false),
            Preview::Picture
        );
        assert_eq!(
            preview("logo.svg", 10, true),
            Preview::Unavailable(Unavailable::CutShort)
        );
        assert_eq!(
            preview("logo.svg", MAX_PICTURE_BYTES + 1, false),
            Preview::Unavailable(Unavailable::TooLarge)
        );
    }

    #[test]
    fn a_picture_rasterizes_at_twice_its_size_up_to_the_cap() {
        assert_eq!(raster_size((24., 16.)), Some((48, 32)));
        assert_eq!(raster_size((10_000., 5_000.)), Some((4096, 2048)));
        assert_eq!(raster_size((5_000., 0.1)), Some((4096, 1)));
        assert_eq!(raster_size((0., 10.)), None);
        assert_eq!(raster_size((f32::NAN, 10.)), None);
        assert_eq!(raster_size((f32::INFINITY, 10.)), None);
    }
}
