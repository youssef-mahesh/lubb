//! The fixed address-space layout.
//!
//! ```text
//! 0xFFFF_FFFF_FFFF_FFFF  +--------------------------+
//!                        |  kernel, top 2 GiB       |
//! 0xFFFF_FFFF_8000_0000  +--------------------------+
//!                        |  direct physical map     |
//! 0xFFFF_8000_0000_0000  +--------------------------+
//!                        |  non-canonical hole      |
//! 0x0000_8000_0000_0000  +--------------------------+
//!                        |  user program            |
//! 0x0000_0000_0000_0000  +--------------------------+
//! ```
//!
//! The direct map means the kernel can reach any physical frame by adding
//! [`DIRECT_MAP_OFFSET`], which is what lets the frame allocator store its
//! links inside free frames and the paging code walk tables it only knows by
//! physical address.

use crate::arch::{KERNEL_BASE, USER_TOP};

/// Top of the user half. The user program lives below this.
pub const USER_LIMIT: usize = USER_TOP;

/// Bottom of the kernel image, which occupies the top 2 GiB.
pub const KERNEL_TOP: usize = 0xFFFF_FFFF_FFFF_FFFF;
pub const KERNEL_IMAGE_BASE: usize = 0xFFFF_FFFF_8000_0000;

/// Bottom of the direct physical map.
pub const DIRECT_MAP_BASE: usize = KERNEL_BASE;

/// Add this to a physical address to get the address the kernel reads it at.
pub const DIRECT_MAP_OFFSET: usize = DIRECT_MAP_BASE;

pub const fn direct_map(phys: usize) -> usize {
    phys.wrapping_add(DIRECT_MAP_OFFSET)
}

pub const fn is_user(virt: usize) -> bool {
    virt < USER_LIMIT
}

pub const fn is_kernel(virt: usize) -> bool {
    virt >= KERNEL_BASE
}

pub const fn is_hole(virt: usize) -> bool {
    !is_user(virt) && !is_kernel(virt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_bands_do_not_overlap() {
        assert!(is_user(0));
        assert!(is_user(USER_LIMIT - 1));
        assert!(is_hole(USER_LIMIT));
        assert!(is_hole(KERNEL_BASE - 1));
        assert!(is_kernel(KERNEL_BASE));
        assert!(is_kernel(KERNEL_TOP));
        assert!(!is_user(KERNEL_BASE) && !is_kernel(USER_LIMIT));
    }

    #[test]
    fn the_kernel_image_sits_in_the_top_two_gibibytes() {
        assert_eq!(KERNEL_TOP - KERNEL_IMAGE_BASE + 1, 2 * 1024 * 1024 * 1024);
        assert!(is_kernel(KERNEL_IMAGE_BASE));
        assert!(DIRECT_MAP_BASE < KERNEL_IMAGE_BASE);
    }

    #[test]
    fn the_direct_map_offset_turns_physical_into_kernel_addresses() {
        assert_eq!(direct_map(0), DIRECT_MAP_BASE);
        assert!(is_kernel(direct_map(0x1000)));
        assert!(is_kernel(direct_map(0x1_0000_0000)));
    }
}
