//! The split view's second preset (preset B, `compare_position_b` below 1): a second [`Pipeline`] with its own chain,
//! history and images draws the whole frame with preset B's parameters into an offscreen image per frame slot, in a
//! submission of its own that precedes the main frame's; the main frame (the look in force, preset A) copies the columns
//! right of the second divider over its output between `encode` and the UI ([`Pipeline::set_compose`]). The source
//! reaches both pipelines the same way (a CPU frame is staged twice, a shared texture imported twice, each with its own
//! hold). Everything here exists only while a second preset is asked for.

use ash::vk;

use super::context::Context;
use super::headless::GpuImage;
use super::pipeline::{Compose, Pipeline, Target};
use super::{Settings, FRAMES_IN_FLIGHT};
use crate::params::Params;
use crate::scaling::View;
use crate::Res;

/// The second chain and its offscreen images.
pub(super) struct CompareB {
    pub pipeline: Pipeline,
    /// One image per frame slot of the main pipeline (a slot's image is read by the main frame of that slot).
    images: [GpuImage; FRAMES_IN_FLIGHT],
    extent: vk::Extent2D,
    format: vk::Format,
}

/// The columns of the target the second preset covers (`from_x` on) for the main frame's `params` (all of them in the compare slot,
/// `compare_swap`), `None` when there is
/// no second preset in this frame (the split view off, a turned tube, or the second divider at the right edge). They
/// start two pixels past the divider, which `encode` draws.
pub(super) fn from_x(view: View, settings: &Settings, params: &Params, extent: vk::Extent2D) -> Option<u32> {
    // The compare slot (`compare_swap`): the second preset over the whole picture.
    if params.compare_swap {
        return Some(0);
    }
    if !params.compare_split
        || params.source_rotation != crate::params::SOURCE_ROTATION_OFF
        || params.compare_position_b.is_nan()
        || params.compare_position_b >= 1.0
    {
        return None;
    }
    let placed = crate::gpu::FrameConstants::placed(
        view.native,
        (extent.width, extent.height),
        settings.integer_scale,
        params,
    )
    .with_skirt_margin(params);
    let left = placed.tube_rect_px[0] + placed.raster_margin[0] as f32;
    let width = placed.tube_rect_px[2] - placed.raster_margin[0] as f32 - left;
    let (p1, p2) = (params.compare_position.max(0.0), params.compare_position_b.max(0.0));
    let split_b = (left + p1.max(p2) * width + 0.5).floor();
    Some((split_b + 2.0).clamp(0.0, extent.width as f32) as u32)
}

impl CompareB {
    /// # Safety
    /// `ctx` is live; the owner destroys the result with [`CompareB::destroy`] after the GPU is done with it.
    pub unsafe fn new(ctx: &Context) -> Res<CompareB> {
        Ok(CompareB {
            pipeline: Pipeline::new(ctx)?,
            images: Default::default(),
            extent: vk::Extent2D::default(),
            format: vk::Format::UNDEFINED,
        })
    }

    /// The target of the frame in main slot `slot` for `extent` and `format`, the images made again when the size or
    /// the format changed (the device is idled first: an image may still be read by a frame in flight).
    ///
    /// # Safety
    /// `ctx` is the context of [`CompareB::new`].
    pub unsafe fn target(
        &mut self,
        ctx: &Context,
        slot: usize,
        extent: vk::Extent2D,
        format: vk::Format,
    ) -> Res<Target> {
        if self.extent != extent || self.format != format {
            ctx.device.device_wait_idle()?;
            for i in &mut self.images {
                i.destroy(&ctx.device);
                *i = GpuImage::default();
            }
            self.extent = extent;
            self.format = format;
        }
        let image = &mut self.images[slot % FRAMES_IN_FLIGHT];
        if image.image == vk::Image::null() {
            *image = GpuImage::create(
                ctx,
                extent,
                format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            )?;
        }
        Ok(Target {
            image: image.image,
            view: image.view,
            extent,
            format,
        })
    }

    /// What the main pipeline copies from the target of `slot`, from column `from_x`.
    pub fn compose(&self, slot: usize, from_x: u32) -> Compose {
        Compose {
            image: self.images[slot % FRAMES_IN_FLIGHT].image,
            from_x,
        }
    }

    /// # Safety
    /// The GPU has finished every use of the objects (device idle).
    pub unsafe fn destroy(&mut self, ctx: &Context) {
        for i in &mut self.images {
            i.destroy(&ctx.device);
        }
        self.pipeline.destroy(ctx);
    }
}
