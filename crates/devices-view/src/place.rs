//! Where the picture of a screen is drawn. A device's screen or a mirrored
//! window can show in the panel, in the floating player or in a window of
//! its own, and each place measures its space and places input by itself.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

/// Asks to float the screen a panel shows over the conversation.
pub struct Float;

/// Asks to show the screen a panel shows in a window of its own.
pub struct OpenWindow;

/// One place a screen is drawn in.
#[derive(Clone, Default)]
pub struct Place {
    /// The space the picture can take, as last laid out.
    pub area: Rc<Cell<Size<Pixels>>>,
    /// Where the picture was last drawn, in its window's coordinates.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Place {
    /// A canvas over its parent that measures the space. A new size lays
    /// out `entity` again, and nothing else.
    pub fn measure(&self, entity: EntityId) -> impl IntoElement {
        let area = self.area.clone();
        canvas(
            move |bounds, _, cx| {
                if area.replace(bounds.size) != bounds.size {
                    cx.notify(entity);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// A canvas over the picture that keeps where it was drawn.
    pub fn track(&self) -> impl IntoElement {
        let bounds = self.bounds.clone();
        canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }
}
