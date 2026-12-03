//! Handheld LCD panel oracle (TODO "a handheld LCD look"; GPU side `shaders/lcd.comp`, `src/gpu/stages/lcd.rs`).
//!
//! A second display model beside the tube: every source pixel is a **cell** of the panel with an **opening** (the part
//! that lets light through) and a black matrix around it; the colour handhelds split the opening into three vertical
//! **stripes**, one per channel; the darkest pixel is lifted by the finite **contrast**; and the liquid crystal follows
//! the signal with a first-order **lag** (rise and fall times), which is the ghosting. Written straight from these
//! definitions; the numbers of the handheld models are estimates (`src/lcd.rs`).
//!
//! Space: the **cell frame** has one unit per cell on both axes, a cell is [k, k + 1) x [m, m + 1), the host pixel is a
//! box of `dx` x `dy` cells centred at (`fx`, `fy`) (its size is the native pixels per host pixel: below 1 when the
//! cells are bigger than the host pixels). The light a host pixel gets is the **area average** of the panel over its
//! box, so the picture is exact whatever the size of the cell against the host pixel, as the beam and the mask are.

/// A cell's geometry: the opening's share of the area, the softness of its edges and the stripes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// Opening area over cell area, in (0, 1]; the opening is a centred rectangle, `sqrt(aperture)` on each side.
    pub aperture: f64,
    /// Width of the edge blur in cell units (0 = sharp): the host pixel's box is widened to
    /// `sqrt(dx^2 + softness^2)` (the same variance as a box of `dx` blurred by a box of `softness`).
    pub softness: f64,
    /// Three vertical stripes (red, green, blue, from left to right) instead of one opening: each channel is lit only
    /// through its own stripe.
    pub stripes: bool,
    /// Extra blur of the stripes' edges along the row, in cell units (0 = razor sharp; only with `stripes`): the box
    /// along x is widened to `sqrt(dx^2 + softness^2 + stripe_softness^2)`.
    pub stripe_softness: f64,
}

/// Length of the part of `[a, b]` inside the periodic pattern of period 1 whose open interval is `[lo, hi]` within
/// every period, from 0 to `t` (the integral of the pattern from 0 to `t`, any real `t`).
fn periodic_integral(t: f64, lo: f64, hi: f64) -> f64 {
    let whole = t.floor();
    let rest = t - whole;
    whole * (hi - lo) + (rest - lo).clamp(0.0, hi - lo)
}

/// Average of the periodic opening `[lo, hi]` (per unit period) over the box of width `w` centred at `x`.
fn axis_coverage(x: f64, w: f64, lo: f64, hi: f64) -> f64 {
    if w <= 1e-9 {
        // A point: inside the opening or not.
        let r = x - x.floor();
        return f64::from(r >= lo && r < hi);
    }
    (periodic_integral(x + 0.5 * w, lo, hi) - periodic_integral(x - 0.5 * w, lo, hi)) / w
}

impl Cell {
    /// The opening on each axis: its side in cell units.
    fn side(&self) -> f64 {
        self.aperture.clamp(1e-6, 1.0).sqrt()
    }

    /// The share of the cell's channel `channel` (0 red, 1 green, 2 blue; ignored without stripes) that the host pixel's
    /// box covers, normalised so that the mean over a whole cell is 1: a pixel of light `x` gives `x` on average whatever
    /// the aperture and the stripes. `fx`, `fy` is the centre of the box in cell units, `dx`, `dy` its size.
    pub fn coverage(&self, channel: usize, fx: f64, fy: f64, dx: f64, dy: f64) -> f64 {
        let side = self.side();
        let (wx, wy) = (
            (dx * dx + self.softness * self.softness).sqrt(),
            (dy * dy + self.softness * self.softness).sqrt(),
        );
        let (ylo, yhi) = (0.5 - 0.5 * side, 0.5 + 0.5 * side);
        let cy = axis_coverage(fy, wy, ylo, yhi) / side;
        let cx = if self.stripes {
            // Stripe c lies in [c / 3, (c + 1) / 3) and its opening is `side` of that third, centred in it.
            let c = channel.min(2) as f64;
            let (lo, hi) = ((c + 0.5 - 0.5 * side) / 3.0, (c + 0.5 + 0.5 * side) / 3.0);
            let wsx = (wx * wx + self.stripe_softness * self.stripe_softness).sqrt();
            axis_coverage(fx, wsx, lo, hi) / (side / 3.0)
        } else {
            axis_coverage(fx, wx, 0.5 - 0.5 * side, 0.5 + 0.5 * side) / side
        };
        cx * cy
    }
}

/// The panel's black level over its white, `1 / contrast`.
///
/// # Panics
/// If `contrast` is not finite and at least 1.
pub fn black_level(contrast: f64) -> f64 {
    assert!(
        contrast.is_finite() && contrast >= 1.0,
        "contrast must be >= 1, got {contrast}"
    );
    1.0 / contrast
}

/// The light a host pixel shows for a pixel of light `x` (the source's linear light of that channel, white = 1): the
/// opening's coverage times the pixel's light lifted by the black level, scaled by the panel's white level `white`
/// (a share of the output's white, 1 = the full white): `white coverage (b + (1 - b) x)`.
// The cell, the channel, the pixel's light, the host pixel's box (centre and size), the contrast and the white level: a struct would only repeat them.
#[allow(clippy::too_many_arguments)]
pub fn light(
    cell: &Cell,
    channel: usize,
    x: f64,
    fx: f64,
    fy: f64,
    dx: f64,
    dy: f64,
    contrast: f64,
    white: f64,
) -> f64 {
    let b = black_level(contrast);
    white * cell.coverage(channel, fx, fy, dx, dy) * (b + (1.0 - b) * x)
}

/// The share of the distance to the target that a first-order lag of time constant `tau_ms` covers in `dt_ms`:
/// `1 - exp(-dt / tau)`, 1 for a lag of 0 (instant).
pub fn response_coefficient(dt_ms: f64, tau_ms: f64) -> f64 {
    if tau_ms.is_nan() || tau_ms <= 0.0 {
        return 1.0;
    }
    if dt_ms.is_nan() || dt_ms <= 0.0 {
        return 0.0;
    }
    1.0 - (-dt_ms / tau_ms).exp()
}

/// One frame of the panel's response: from `prev` toward `target` over `dt_ms`, with the rise time when the target is
/// above `prev` and the fall time when it is below.
pub fn response(prev: f64, target: f64, dt_ms: f64, rise_ms: f64, fall_ms: f64) -> f64 {
    let tau = if target > prev { rise_ms } else { fall_ms };
    prev + (target - prev) * response_coefficient(dt_ms, tau)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::close;

    const GRID: Cell = Cell {
        aperture: 0.8,
        softness: 0.0,
        stripes: false,
        stripe_softness: 0.0,
    };

    /// The mean of the coverage over a whole cell is 1, for every aperture, softness, stripe setting and channel, and
    /// for host pixels smaller and larger than the cell: the panel's white keeps the source's white.
    #[test]
    fn a_cell_keeps_its_light_on_average() {
        for aperture in [0.3, 0.6, 0.8, 1.0] {
            for softness in [0.0, 0.1, 0.3] {
                for (stripes, stripe_softness) in [(false, 0.0), (true, 0.0), (true, 0.12)] {
                    let cell = Cell {
                        aperture,
                        softness,
                        stripes,
                        stripe_softness,
                    };
                    for channel in 0..3 {
                        for d in [0.05, 0.25, 1.0, 3.0] {
                            let n = 400;
                            let mean: f64 = (0..n)
                                .flat_map(|i| (0..n).map(move |j| (i, j)))
                                .map(|(i, j)| {
                                    cell.coverage(
                                        channel,
                                        (i as f64 + 0.5) / n as f64,
                                        (j as f64 + 0.5) / n as f64,
                                        d,
                                        d,
                                    )
                                })
                                .sum::<f64>()
                                / (n * n) as f64;
                            assert!(
                                close(mean, 1.0, 2e-3 * (1.0 + d)),
                                "aperture {aperture} softness {softness} stripes {stripes} channel {channel} box {d}: {mean}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A small host pixel is fully inside the opening at the centre of the cell, in the black matrix at its edge, and
    /// the opening's width is the square root of the aperture on each axis.
    #[test]
    fn the_opening_and_the_matrix() {
        let centre = GRID.coverage(0, 0.5, 0.5, 0.01, 0.01);
        assert!(close(centre, 1.0 / GRID.aperture, 1e-9), "{centre}");
        assert_eq!(
            GRID.coverage(0, 0.0, 0.5, 0.01, 0.01),
            0.0,
            "the matrix between two cells"
        );
        assert_eq!(GRID.coverage(0, 0.5, 0.99, 0.01, 0.01), 0.0);
        // The opening edge at 0.5 + side / 2 on x: just inside and just outside.
        let side = 0.8_f64.sqrt();
        assert!(GRID.coverage(0, 0.5 + 0.5 * side - 0.01, 0.5, 0.005, 0.005) > 0.0);
        assert_eq!(GRID.coverage(0, 0.5 + 0.5 * side + 0.01, 0.5, 0.005, 0.005), 0.0);
        // The pattern is periodic: a cell further along is the same.
        assert!(close(
            GRID.coverage(0, 3.3, -2.7, 0.2, 0.2),
            GRID.coverage(0, 0.3, 0.3, 0.2, 0.2),
            1e-9
        ));
        // Softness spreads the edge: a point at the edge of the opening is partly lit.
        let soft = Cell { softness: 0.2, ..GRID };
        let edge = 0.5 + 0.5 * side;
        let c = soft.coverage(0, edge, 0.5, 0.01, 0.01);
        assert!(c > 0.0 && c < soft.coverage(0, 0.5, 0.5, 0.01, 0.01), "{c}");
    }

    /// With stripes each channel is lit through its own third of the cell only.
    #[test]
    fn stripes_light_one_channel_each() {
        let cell = Cell {
            aperture: 0.8,
            softness: 0.0,
            stripes: true,
            stripe_softness: 0.0,
        };
        for channel in 0..3 {
            for stripe in 0..3 {
                let x = (stripe as f64 + 0.5) / 3.0;
                let c = cell.coverage(channel, x, 0.5, 0.01, 0.01);
                if channel == stripe {
                    assert!(c > 1.0, "channel {channel} in its own stripe: {c}");
                } else {
                    assert_eq!(c, 0.0, "channel {channel} in stripe {stripe}");
                }
            }
        }
    }

    /// The stripe softness blurs the stripes along the row only: the centre of a stripe gets dimmer, its neighbour's
    /// stripe gets some light (the crosstalk), the rows (y) and a cell without stripes are untouched, and 0 changes
    /// nothing.
    #[test]
    fn the_stripe_softness_blurs_the_stripes_along_the_row() {
        let sharp = Cell {
            aperture: 0.72,
            softness: 0.05,
            stripes: true,
            stripe_softness: 0.0,
        };
        let soft = Cell {
            stripe_softness: 0.12,
            ..sharp
        };
        // The red stripe is open on [0.025, 0.308] (centre 1/6, a third of a cell, 0.72 of it open). A small host pixel
        // just inside its edge loses light, one just outside gets some (the crosstalk), the centre is flat either way.
        let red = |c: &Cell, x: f64| c.coverage(0, x, 0.5, 0.01, 0.01);
        assert!(red(&soft, 0.29) < red(&sharp, 0.29), "the edge is dimmer");
        assert!(red(&soft, 0.36) > red(&sharp, 0.36), "some light leaks past the edge");
        assert_eq!(red(&sharp, 0.36), 0.0);
        assert!(
            close(red(&soft, 1.0 / 6.0), red(&sharp, 1.0 / 6.0), 1e-9),
            "the flat top is the same"
        );
        // The rows: unchanged by the stripe softness.
        let (y_sharp, y_soft) = (
            sharp.coverage(1, 0.5, 0.1, 0.3, 0.2) / sharp.coverage(1, 0.5, 0.5, 0.3, 0.2),
            soft.coverage(1, 0.5, 0.1, 0.3, 0.2) / soft.coverage(1, 0.5, 0.5, 0.3, 0.2),
        );
        assert!(y_sharp > 0.1 && y_sharp < 0.9, "a real ratio: {y_sharp}");
        assert!(
            close(y_sharp, y_soft, 1e-9),
            "the ratio along y is the same: {y_sharp} {y_soft}"
        );
        // Without stripes the value is not read.
        let plain = Cell {
            stripes: false,
            ..sharp
        };
        let plain_soft = Cell { stripes: false, ..soft };
        assert_eq!(
            plain.coverage(0, 0.3, 0.4, 0.2, 0.2),
            plain_soft.coverage(0, 0.3, 0.4, 0.2, 0.2)
        );
    }

    /// The black level lifts the darkest pixel, white stays white, and a flat field keeps its mean.
    #[test]
    fn the_contrast_lifts_the_blacks() {
        assert!(close(black_level(8.0), 0.125, 1e-12));
        let (fx, fy, d) = (0.5, 0.5, 1.0);
        let white = light(&GRID, 0, 1.0, fx, fy, d, d, 8.0, 1.0);
        let black = light(&GRID, 0, 0.0, fx, fy, d, d, 8.0, 1.0);
        assert!(close(white, 1.0, 1e-9) && close(black, 0.125, 1e-9), "{white} {black}");
        assert!(close(light(&GRID, 0, 0.5, fx, fy, d, d, 8.0, 1.0), 0.5625, 1e-9));
    }

    /// The white level scales the whole light, black included, and 1 changes nothing.
    #[test]
    fn the_white_level_scales_the_light() {
        let (fx, fy, d) = (0.5, 0.5, 1.0);
        let half = light(&GRID, 0, 1.0, fx, fy, d, d, 8.0, 0.5);
        let black = light(&GRID, 0, 0.0, fx, fy, d, d, 8.0, 0.5);
        assert!(close(half, 0.5, 1e-9) && close(black, 0.0625, 1e-9), "{half} {black}");
    }

    #[test]
    #[should_panic(expected = "contrast")]
    fn a_contrast_under_one_panics() {
        black_level(0.5);
    }

    /// The lag: no time constant is instant, a time constant covers 1 - 1/e of the way in one tau, the rise and the
    /// fall have their own, and a long enough frame reaches the target.
    #[test]
    fn the_response_is_a_first_order_lag() {
        assert_eq!(response_coefficient(16.7, 0.0), 1.0);
        assert!(close(response_coefficient(80.0, 80.0), 1.0 - (-1.0_f64).exp(), 1e-12));
        assert!(
            close(response(0.2, 0.9, 16.7, 0.0, 100.0), 0.9, 1e-12),
            "a rise with no lag"
        );
        let up = response(0.0, 1.0, 16.7, 100.0, 50.0);
        let down = response(1.0, 0.0, 16.7, 100.0, 50.0);
        assert!(close(up, 1.0 - (-0.167_f64).exp(), 1e-12), "{up}");
        assert!(close(1.0 - down, 1.0 - (-16.7_f64 / 50.0).exp(), 1e-12), "{down}");
        assert!(up < 1.0 - down, "the rise (100 ms) is slower than the fall (50 ms)");
        assert!(close(response(0.0, 1.0, 5000.0, 80.0, 80.0), 1.0, 1e-9));
        // Steady: nothing moves.
        assert_eq!(response(0.4, 0.4, 16.7, 80.0, 80.0), 0.4);
        // The frames converge to the target (60 Hz, 80 ms): 30 frames leave under 1 %.
        let mut y = 0.0;
        for _ in 0..30 {
            y = response(y, 1.0, 1000.0 / 60.0, 80.0, 80.0);
        }
        assert!(1.0 - y < 0.01, "{y}");
    }
}
