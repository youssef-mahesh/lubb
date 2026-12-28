//! A colour: the only way a value reaches a pixel.
//!
//! Straight alpha, eight bits a channel. The blend itself is not here - that
//! needs the sRGB transfer tables, which belong to the rasteriser - so this
//! file is data and nothing else.

/// A colour with straight (not premultiplied) alpha.
///
/// Comparable and printable: a realisation that carries a colour has to be
/// both, or a panel that comes back the wrong colour cannot be tested and
/// cannot be printed when it goes wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// 0 is invisible, 255 is solid.
    pub a: u8,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// The same colour at `fraction` of its alpha, where `fraction` is out of
    /// `samples`. Used to turn edge coverage into opacity.
    pub fn scaled_alpha(self, covered: u32, samples: u32) -> Self {
        Self {
            a: (self.a as u32 * covered / samples) as u8,
            ..self
        }
    }
}
