// Copy to crates/glass/examples/backdrop.rs to run it: `cargo test` builds every
// example, and this one resolves the glass crate differently under the workspace
// build than under `cargo build -p lubb-glass`, so it is kept out of the tree.

//! Bakes one backdrop to a file, so a scene can be looked at without booting.
//!
//!     cargo run --release -p lubb-glass --example backdrop --target x86_64-unknown-linux-gnu -- horizon /tmp/horizon.ppm
//!
//! The scenes are procedural and cost nothing to render here, and what comes out
//! is byte for byte what the kernel paints into its backplate: same function,
//! same surface, same order.

use gfx::surface::{Channel, PixelFormat, Surface};
use glass::backdrop::{self, Backdrop};

fn format() -> PixelFormat {
    PixelFormat {
        red: Channel::new(0, 8),
        green: Channel::new(8, 8),
        blue: Channel::new(16, 8),
        bytes_per_pixel: 4,
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_else(|| "dunes".to_string());
    let path = args.next().unwrap_or_else(|| format!("/tmp/{}.ppm", name));

    let (width, height) = (1280usize, 800usize);
    let mut pixels = vec![0u32; width * height];
    let screen = Surface::from_buffer(pixels.as_mut_ptr(), width, height, format());

    // Through the same entry point the compositor uses, so the example cannot
    // render a scene the desktop does not have.
    backdrop::set_backdrop(match name.as_str() {
        "detail" => Backdrop::Detail,
        "horizon" => Backdrop::Horizon,
        _ => Backdrop::Dunes,
    });
    backdrop::paint_scene(&screen, screen.bounds());

    let mut out = Vec::with_capacity(width * height * 3 + 16);
    out.extend_from_slice(format!("P6\n{} {}\n255\n", width, height).as_bytes());
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let colour = screen.read(x, y);
            out.extend_from_slice(&[colour.r, colour.g, colour.b]);
        }
    }
    std::fs::write(&path, out).expect("write the scene");
    println!("{}: {} ({}x{})", name, path, width, height);
}
