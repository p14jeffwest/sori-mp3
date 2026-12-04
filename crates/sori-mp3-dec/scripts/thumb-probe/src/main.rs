//! Size probe: a bare-metal image that decodes a stream with the heap-free build of
//! `sori-mp3-dec` (no `alloc`), so that the linker keeps exactly what an MCU application
//! would link. It is never run; `measure.sh` reads the section sizes of the ELF.

#![no_std]
#![no_main]

use core::hint::black_box;
use core::panic::PanicInfo;

use sori_mp3_dec::stream::{Decoder, DecoderOptions, Event};

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {}
}

/// Stand-in for the application's input (e.g. a file on flash).
static INPUT: [u8; 1024] = [0; 1024];

/// Entry point named to the linker (`-e probe_main`).
#[no_mangle]
pub extern "C" fn probe_main() -> ! {
    let mut dec = Decoder::new(DecoderOptions::default());
    let mut rest: &[u8] = black_box(&INPUT);
    let mut acc = 0.0f32;
    loop {
        if rest.is_empty() {
            dec.finish();
        } else {
            let n = dec.push_some(rest).unwrap_or(0);
            rest = &rest[n..];
        }
        while let Some(ev) = dec.next_event() {
            if let Event::Pcm(a) = ev {
                acc += a.pcm.iter().sum::<f32>();
            }
        }
        black_box(acc);
    }
}
