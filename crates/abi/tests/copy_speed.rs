//! What a framebuffer blit costs, and what the two ways of writing it cost.
//!
//! The compositor copies damaged rectangles to the screen with
//! `copy_nonoverlapping` over bytes, which in a no_std kernel is the compiler's
//! memcpy: a scalar loop. This measures that against a word-at-a-time loop, on
//! the host, so the emulator can be separated from the code afterwards.

use std::time::Instant;

const PIXELS: usize = 455_520;

#[test]
fn a_blit_costs() {
    let source: Vec<u32> = (0..PIXELS).map(|i| i as u32).collect();
    let mut destination = vec![0u32; PIXELS];
    let rounds = 40;

    let start = Instant::now();
    for _ in 0..rounds {
        let bytes = PIXELS * 4;
        unsafe {
            std::ptr::copy_nonoverlapping(
                source.as_ptr() as *const u8,
                destination.as_mut_ptr() as *mut u8,
                bytes,
            )
        };
    }
    let memcpy = start.elapsed().as_secs_f64() / rounds as f64;

    let start = Instant::now();
    for _ in 0..rounds {
        let words = PIXELS / 2;
        unsafe {
            let from = source.as_ptr() as *const u64;
            let to = destination.as_mut_ptr() as *mut u64;
            for index in 0..words {
                to.add(index).write_unaligned(from.add(index).read_unaligned());
            }
        }
    }
    let words64 = start.elapsed().as_secs_f64() / rounds as f64;

    println!(
        "{PIXELS} px: memcpy {:.3} ms ({:.1} ns/px), u64 loop {:.3} ms ({:.1} ns/px)",
        memcpy * 1e3,
        memcpy * 1e9 / PIXELS as f64,
        words64 * 1e3,
        words64 * 1e9 / PIXELS as f64
    );
    assert!(destination[PIXELS - 1] == source[PIXELS - 1]);
}
