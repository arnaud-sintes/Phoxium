//! Slot `lcd` (linear light, tube -> tube, between `screen` and `wear`): the handheld LCD panel (`shaders/lcd.comp`,
//! parameters `params/lcd.toml`, oracle `crt_model::lcd`, CPU side `crate::lcd`, tests `tests/stage_lcd.rs`; TODO "a
//! handheld LCD look").
//!
//! With `lcd_enable` the beam stage `screen` is replaced by the nearest resample of its input ([`Stage::replaced`]: the
//! tube image then holds the colour of the source pixel under each host pixel, one amplifier sample per source pixel),
//! and this slot draws the panel from it: the cells' openings and black matrix, the colour stripes, the black level and
//! the lag of the liquid crystal. The slot is an exact identity, and skipped, while the panel is off.
//!
//! The lag needs the previous frame: the stage's own output image, which the pipeline keeps from frame to frame, is read
//! back by the shader as the history (the grid is the same every frame, so lagging the result lags the light). The
//! history is not valid on the first frame the slot runs, after a size change (the image is new) or a history clear
//! (a new source): the output is then the target itself, as the persistence stage primes its history.

use ash::vk;
use crt_model::lcd::response_coefficient;

use super::{ComputePass, Domain, Registration, Stage};
use crate::gpu::{Context, FrameConstants};
use crate::params::Params;
use crate::Res;

const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/lcd.comp.spv"));

/// Registration of the slot (see [`super::CHAIN`]).
pub(in crate::gpu) const SLOT: Registration = Registration {
    name: "lcd",
    input: Domain::Tube,
    output: Domain::Tube,
    new,
};

fn new() -> Box<dyn Stage> {
    Box::<LcdStage>::default()
}

/// The push constants of `lcd.comp` (std430, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::gpu) struct Push {
    /// Share of the way to the target covered in one frame when the light rises.
    pub rise: f32,
    /// The same when the light falls.
    pub fall: f32,
    /// 0: the history is valid, 1: it is not (the output is the target).
    pub mode: u32,
    pub pad: u32,
}

/// The push constants for a frame of `dt_ms` with the response times of `params`, and whether the history is valid.
pub(in crate::gpu) fn push_for(params: &Params, dt_ms: f32, history_valid: bool) -> Push {
    Push {
        rise: response_coefficient(f64::from(dt_ms), f64::from(params.lcd_response_rise_ms)) as f32,
        fall: response_coefficient(f64::from(dt_ms), f64::from(params.lcd_response_fall_ms)) as f32,
        mode: u32::from(!history_valid),
        pad: 0,
    }
}

/// Whether the stage's output image holds the previous frame's panel: the pure bookkeeping of the history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct History {
    /// The slot ran in the last frame, at `size`.
    valid: bool,
    size: [i32; 2],
    /// `valid` and `size` before the frame being prepared (restored when it is abandoned).
    before: Option<(bool, [i32; 2])>,
}

impl History {
    /// The frame about to be recorded: `runs` when the slot runs in it, at `size`. Returns whether the history is
    /// valid for it (the slot ran in the frame before at the same size).
    fn next(&mut self, runs: bool, size: [i32; 2]) -> bool {
        self.before = Some((self.valid, self.size));
        if runs {
            let valid = self.valid && self.size == size;
            self.valid = true;
            self.size = size;
            valid
        } else {
            // Not run in this frame: the image no longer follows the picture.
            self.valid = false;
            false
        }
    }

    /// A new source (a history clear): the next frame primes.
    fn clear(&mut self) {
        self.valid = false;
    }

    /// The frame last prepared is abandoned: back to what it was before.
    fn abandon(&mut self) {
        if let Some((valid, size)) = self.before.take() {
            self.valid = valid;
            self.size = size;
        }
    }
}

/// The LCD stage (see the module documentation).
#[derive(Default)]
struct LcdStage {
    pass: ComputePass,
    push: Push,
    history: History,
}

impl Stage for LcdStage {
    fn pass(&self) -> Option<&ComputePass> {
        Some(&self.pass)
    }

    unsafe fn create(&mut self, d: &ash::Device) -> Res<()> {
        self.pass.create(d, SPV, size_of::<Push>() as u32)
    }

    /// The shader reads the previous frame's output as the lag's history: the pipeline keeps its contents.
    fn keeps_output(&self) -> bool {
        true
    }

    /// The panel is off: the exact identity, the pipeline skips the slot.
    fn is_identity(&self, params: &Params, _fc: &FrameConstants) -> bool {
        !params.lcd_enable
    }

    unsafe fn prepare(&mut self, _ctx: &Context, fc: &FrameConstants, params: &Params, runs: bool) -> Res<()> {
        let valid = self.history.next(runs, fc.tube_size);
        if runs {
            self.push = push_for(params, fc.frame_time_ms, valid);
        }
        Ok(())
    }

    fn clear_history(&mut self) {
        self.history.clear();
    }

    fn abandon(&mut self) {
        self.history.abandon();
    }

    unsafe fn record(&self, d: &ash::Device, cb: vk::CommandBuffer, set: vk::DescriptorSet, size: (u32, u32)) {
        // SAFETY: `Push` is `#[repr(C)]` plain data of four four-byte fields, no padding.
        let bytes = std::slice::from_raw_parts((&self.push as *const Push).cast::<u8>(), size_of::<Push>());
        self.pass.dispatch(d, cb, set, bytes, size);
    }

    unsafe fn destroy(&mut self, d: &ash::Device) {
        self.pass.destroy(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The push block is 16 bytes and the shader declares the same fields.
    #[test]
    fn the_push_layout_matches_the_shader() {
        assert_eq!(size_of::<Push>(), 16);
        let glsl = include_str!("../../../../../shaders/lcd.comp").replace("\r\n", "\n");
        assert!(glsl.contains("vec2 a;") && glsl.contains("uint mode;") && glsl.contains("uint pad;"));
    }

    /// The coefficients follow the frame time and the times of the panel; an invalid history primes the output.
    #[test]
    fn the_push_follows_the_frame_time_and_the_history() {
        let p = Params {
            lcd_response_rise_ms: 100.0,
            lcd_response_fall_ms: 0.0,
            ..Params::default()
        };
        let push = push_for(&p, 20.0, true);
        assert!(
            (f64::from(push.rise) - (1.0 - (-0.2_f64).exp())).abs() < 1e-6,
            "{push:?}"
        );
        assert_eq!((push.fall, push.mode), (1.0, 0), "no fall time is instant");
        assert_eq!(push_for(&p, 20.0, false).mode, 1);
        assert_eq!(push_for(&p, 0.0, true).rise, 0.0, "no time has passed");
    }

    /// The history is valid from the second frame the slot runs in a row at one size; a skipped frame, a size change or a
    /// clear primes it again; an abandoned frame leaves it as it was.
    #[test]
    fn the_history_is_valid_after_one_frame_at_the_same_size() {
        let mut h = History::default();
        let (a, b) = ([64, 48], [128, 96]);
        assert!(!h.next(true, a), "the first frame primes");
        assert!(h.next(true, a), "the second follows");
        assert!(!h.next(true, b), "a size change primes");
        assert!(h.next(true, b));
        assert!(!h.next(false, b), "a frame the slot does not run");
        assert!(!h.next(true, b), "and the next one primes");
        assert!(h.next(true, b));
        h.clear();
        assert!(!h.next(true, b), "a clear primes");
        // An abandoned frame is undone: the history is as before it.
        assert!(h.next(true, b));
        assert!(!h.next(true, a));
        h.abandon();
        assert!(!h.next(true, a), "the abandoned size change is still to prime");
        let mut g = History::default();
        assert!(!g.next(true, a));
        g.abandon();
        assert!(!g.next(true, a), "an abandoned first frame primes again");
    }
}
