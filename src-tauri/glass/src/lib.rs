//! Liquid glass, as pixels. The app grabs what is behind a window, hands the
//! grab to [`Backdrop`], and asks [`render`] for one surface's picture (a
//! "plate"): the backdrop blurred, in one of two tones (light glass or dark,
//! by how bright what is behind is), held inside the bounds where the page's
//! faintest text still reads, a band at the rim where the picture bends as it
//! does through thick glass, one light on the edge, and a soft shadow in the
//! margin around the shape. Slint draws the plate under the surface's
//! content, pixel for pixel.
//!
//! Nothing here touches the OS, a window or a clock: the same inputs give the
//! same bytes, which is what the tests and the CI screenshots rely on.
//!
//! How it stays cheap: the grab is shrunk four times once; everything smooth
//! (blur, saturation, tone, sheen) is worked out on that small picture and
//! stretched back a row at a time; only the band at the rim and the corners
//! are worked out pixel by pixel.

#![forbid(unsafe_code)]

mod blur;
mod plate;
mod shrink;
pub mod wcag;

pub use plate::{
    plate_size, reach, render, render_into, render_plain_into, render_with, text_inset, Behind,
    Colours, Kind, Plain, Plate, Spec, Tone, Workspace,
};
pub use shrink::Backdrop;

/// The paper the light glass is tinted with (Theme.base).
pub const PAPER: [u8; 3] = [255, 246, 241];

/// A backdrop cell is this many device pixels on a side.
pub const CELL: usize = 4;
