//! Liquid glass, as pixels. The app grabs what is behind a window, hands the
//! grab to [`Backdrop`], and asks [`render`] for one surface's picture (a
//! "plate"): the backdrop blurred and lifted, a paper scrim measured so text
//! always reads, a clear band at the rim where the picture bends as it does
//! through thick glass, one light on the edge, and a soft shadow in the
//! margin around the shape. Slint draws the plate under the surface's
//! content, pixel for pixel.
//!
//! Nothing here touches the OS, a window or a clock: the same inputs give the
//! same bytes, which is what the tests and the CI screenshots rely on.
//!
//! How it stays cheap: the grab is shrunk four times once; everything smooth
//! (blur, saturation, scrim, sheen) is worked out on that small picture and
//! stretched back a row at a time; only the band at the rim and the corners
//! are worked out pixel by pixel.

#![forbid(unsafe_code)]

mod blur;
mod plate;
mod shrink;
pub mod wcag;

pub use plate::{
    plate_size, reach, render, render_into, render_plain_into, render_with, text_inset, Behind,
    Kind, Plain, Plate, Spec, Workspace,
};
pub use shrink::Backdrop;

/// The paper the glass is tinted with (Theme.base).
pub const PAPER: [u8; 3] = [255, 246, 241];
/// The ink that text on the glass is written in (Theme.label).
pub const INK: [u8; 3] = [62, 52, 56];
/// The faintest text colour used on glass (Theme.label-3). The scrim is
/// measured against this one: what holds for it holds for the ink.
pub const LABEL_3: [u8; 3] = [94, 111, 126];

/// A backdrop cell is this many device pixels on a side.
pub const CELL: usize = 4;
