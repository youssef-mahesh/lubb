//! A surface: a rectangle of pixels with a stride and a pixel format.
//!
//! Everything in the renderer draws onto a `Surface`, whether that is the
//! screen or an off-screen buffer (the blur scratch space uses one). A surface
//! does not own its pixels; it is a view over memory somebody else provided,
//! which is what lets the same drawing code paint the screen, a layer, or a
//! downsampled copy.


use crate::color::Color;

/// One colour channel's position inside a pixel.
#[derive(Clone, Copy)]
pub struct Channel {
    pub shift: u8,
    pub max: u32,
}

impl Channel {
    pub const fn new(shift: u8, bits: u8) -> Self {
        Self {
            shift,
            max: if bits == 0 { 0 } else { (1u32 << bits) - 1 },
        }
    }

    /// 8-bit colour component to this channel's value.
    pub fn encode(self, component: u8) -> u32 {
        (component as u32 * self.max + 127) / 255
    }

    /// This channel's value back to an 8-bit colour component.
    pub fn decode(self, pixel: u32) -> u8 {
        let value = (pixel >> self.shift) & self.max;
        ((value * 255 + self.max / 2) / self.max.max(1)) as u8
    }
}

/// How the bits of one pixel are divided up. UEFI hands us a 32-bit RGB
/// layout; the mask sizes and shifts come from the firmware rather than being
/// assumed.
#[derive(Clone, Copy)]
pub struct PixelFormat {
    pub red: Channel,
    pub green: Channel,
    pub blue: Channel,
    pub bytes_per_pixel: usize,
}

impl PixelFormat {
    /// Whether every channel is eight bits, packed in the order every UEFI
    /// machine hands over. When it is, decoding is a shift and a mask rather
    /// than three integer divisions, which is most of the cost of blending a
    /// pixel.
    pub fn is_rgb888(&self) -> bool {
        self.bytes_per_pixel == 4
            && self.red.shift == 0
            && self.green.shift == 8
            && self.blue.shift == 16
            && self.red.max == 255
            && self.green.max == 255
            && self.blue.max == 255
    }

    pub fn encode(&self, color: Color) -> u32 {
        if self.is_rgb888() {
            return color.r as u32 | (color.g as u32) << 8 | (color.b as u32) << 16;
        }
        (self.red.encode(color.r) << self.red.shift)
            | (self.green.encode(color.g) << self.green.shift)
            | (self.blue.encode(color.b) << self.blue.shift)
    }

    pub fn decode(&self, pixel: u32) -> Color {
        if self.is_rgb888() {
            return Color {
                r: pixel as u8,
                g: (pixel >> 8) as u8,
                b: (pixel >> 16) as u8,
                a: 255,
            };
        }
        Color {
            r: self.red.decode(pixel),
            g: self.green.decode(pixel),
            b: self.blue.decode(pixel),
            a: 255,
        }
    }
}

/// An axis-aligned rectangle in pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// A rect with no pixels in it.
    pub const EMPTY: Rect = Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    pub const NOTHING: Rect = Rect::new(0, 0, 0, 0);

    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn inset(self, by: i32) -> Self {
        Rect::new(self.x + by, self.y + by, self.w - 2 * by, self.h - 2 * by)
    }

    /// The overlap of two rectangles, or an empty rectangle if they miss.
    pub fn intersect(self, other: Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        Rect::new(x, y, (right - x).max(0), (bottom - y).max(0))
    }

    /// The smallest rectangle containing both.
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }

    pub fn overlaps(self, other: Rect) -> bool {
        !self.intersect(other).is_empty()
    }

    /// Whether a point is inside the rectangle. The right and bottom edges are
    /// exclusive, so two adjacent rectangles never both claim a pixel.
    pub fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
}

pub struct Surface {
    base: *mut u8,
    pub width: usize,
    pub height: usize,
    /// Where this surface's (0, 0) sits in the space its callers draw in.
    /// The screen's is (0, 0); a layer's is the panel's top-left, which lets
    /// one drawing routine paint a panel and the screen it belongs to with the
    /// same coordinates.
    pub origin_x: i32,
    pub origin_y: i32,
    /// Bytes from the start of one row to the start of the next. Hardware
    /// likes to pad rows, so this is not always `width * bytes_per_pixel`.
    stride: usize,
    pub format: PixelFormat,
}

impl Surface {
    /// A second surface onto the same pixels: what `present` composes a frame
    /// in before copying it out, so the per-pixel work happens in memory and
    /// the framebuffer only ever takes whole rows.
    pub fn view(&self) -> Surface {
        Surface {
            base: self.base,
            width: self.width,
            height: self.height,
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            stride: self.stride,
            format: self.format,
        }
    }

    /// Whether two surfaces are the same pixels. `present` uses it to skip a
    /// copy from a surface onto itself, which is what happens once the desktop
    /// draws straight into the framebuffer: copying a buffer onto itself is not
    /// a copy, and `copy_nonoverlapping` on one buffer is undefined.
    pub fn shares_memory_with(&self, other: &Surface) -> bool {
        self.base == other.base
    }

    /// Where this surface's pixels begin, and the distance between rows. The
    /// two facts a caller needs to name the same memory as a memory object and
    /// build a surface over the address a map hands back.
    pub fn base(&self) -> *mut u8 {
        self.base
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn new(
        base: *mut u8,
        width: usize,
        height: usize,
        stride: usize,
        format: PixelFormat,
    ) -> Self {
        Self {
            base,
            width,
            height,
            origin_x: 0,
            origin_y: 0,
            stride,
            format,
        }
    }

    /// Moves the origin: the surface still owns the same pixels, but callers
    /// address them where they sit on screen.
    pub fn with_origin(mut self, x: i32, y: i32) -> Self {
        self.origin_x = x;
        self.origin_y = y;
        self
    }

    /// A surface over a fixed buffer, for off-screen work.
    pub fn from_buffer(
        buffer: *mut u32,
        capacity_width: usize,
        capacity_height: usize,
        format: PixelFormat,
    ) -> Self {
        Self::new(
            buffer as *mut u8,
            capacity_width,
            capacity_height,
            capacity_width * 4,
            format,
        )
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(
            self.origin_x,
            self.origin_y,
            self.width as i32,
            self.height as i32,
        )
    }

    pub fn bytes_per_pixel(&self) -> usize {
        self.format.bytes_per_pixel
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        let local_x = x - self.origin_x;
        let local_y = y - self.origin_y;
        local_x >= 0
            && local_y >= 0
            && (local_x as usize) < self.width
            && (local_y as usize) < self.height
    }

    /// The first pixel, as the fault path and any other caller that has to
    /// keep a surface without a lifetime needs it.
    pub fn base_ptr(&self) -> *mut u8 {
        self.base
    }

    pub fn pointer_at(&self, x: i32, y: i32) -> *mut u32 {
        let local_x = (x - self.origin_x) as usize;
        let local_y = (y - self.origin_y) as usize;
        let offset = local_y * self.stride + local_x * self.format.bytes_per_pixel;
        unsafe { self.base.add(offset) as *mut u32 }
    }

    pub fn read(&self, x: i32, y: i32) -> Color {
        if !self.contains(x, y) {
            return Color::BLACK;
        }
        self.format.decode(unsafe { self.pointer_at(x, y).read_volatile() })
    }

    /// Writes one pixel, ignoring `color.a`.
    pub fn write(&self, x: i32, y: i32, color: Color) {
        if !self.contains(x, y) {
            return;
        }
        let pixel = self.format.encode(color);
        // `write_volatile`: on the screen this memory is a device, not RAM we
        // get to reason about. Volatile keeps the write where we put it.
        unsafe { self.pointer_at(x, y).write_volatile(pixel) };
    }

    /// Writes a raw pixel value, for copies where decoding and re-encoding
    /// would only lose precision.
    pub fn write_raw(&self, x: i32, y: i32, pixel: u32) {
        if !self.contains(x, y) {
            return;
        }
        unsafe { self.pointer_at(x, y).write_volatile(pixel) };
    }

    pub fn read_raw(&self, x: i32, y: i32) -> u32 {
        if !self.contains(x, y) {
            return 0;
        }
        unsafe { self.pointer_at(x, y).read_volatile() }
    }

    /// Source-over blend of `color` at one pixel.
    pub fn copy_rect(&self, destination: Rect, source: &Surface, source_rect: Rect) {
        let area = destination.intersect(self.bounds());
        if area.is_empty() {
            return;
        }
        // Keep the same offset into the source as into the destination.
        let source_x = source_rect.x + (area.x - destination.x);
        let source_y = source_rect.y + (area.y - destination.y);
        let area = area.intersect(Rect::new(
            area.x,
            area.y,
            source_rect.w - (area.x - destination.x),
            source_rect.h - (area.y - destination.y),
        ));

        // The common case is a straight copy of 32-bit pixels between two
        // surfaces of the same format, so copy rows with `copy_nonoverlapping`
        // rather than a pixel at a time through the accessors.
        if self.format.is_rgb888() && source.format.is_rgb888() {
            let bytes = area.w as usize * 4;
            for row in 0..area.h {
                let from = source.pointer_at(source_x, source_y + row) as *const u8;
                let to = self.pointer_at(area.x, area.y + row) as *mut u8;
                unsafe { core::ptr::copy_nonoverlapping(from, to, bytes) };
            }
            return;
        }

        for y in 0..area.h {
            for x in 0..area.w {
                let pixel = source.read_raw(source_x + x, source_y + y);
                self.write_raw(area.x + x, area.y + y, pixel);
            }
        }
    }
}
