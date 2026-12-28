//! The framebuffer UEFI already set up, as handed over by Limine.
//!
//! There is no mode setting and no driver here: the firmware picked a video
//! mode, the bootloader told us where the pixels are and how they are packed,
//! and this module turns that description into a `Surface` the renderer can
//! draw on.

use abi::surface::{Channel, PixelFormat, Surface};

/// The layout of the framebuffer, exactly as the bootloader reports it.
#[repr(C)]
pub struct RawFramebuffer {
    pub address: *mut u8,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    pub unused: [u8; 7],
    pub edid_size: u64,
    pub edid: *const u8,
    pub mode_count: u64,
    pub modes: *const u8,
    pub upright_rotation: u64,
}

/// The one memory model Limine can report for a linear framebuffer.
const RGB: u8 = 1;

pub fn surface_from(raw: &RawFramebuffer) -> Option<Surface> {
    // 32 bits per pixel is the only layout supported for now, and the one
    // every UEFI machine hands over in practice.
    if raw.bpp != 32 || raw.memory_model != RGB {
        return None;
    }

    let format = PixelFormat {
        red: Channel::new(raw.red_mask_shift, raw.red_mask_size),
        green: Channel::new(raw.green_mask_shift, raw.green_mask_size),
        blue: Channel::new(raw.blue_mask_shift, raw.blue_mask_size),
        bytes_per_pixel: 4,
    };

    Some(Surface::new(
        raw.address,
        raw.width as usize,
        raw.height as usize,
        raw.pitch as usize,
        format,
    ))
}
