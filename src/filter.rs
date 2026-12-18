//! Bandlimited interpolation follows Julius O. Smith III, Digital Audio
//! Resampling (CCRMA). <https://ccrma.stanford.edu/~jos/resample/>

use core::f64::consts::PI;

const BETA: f64 = 9.0;
const ZERO_CROSSINGS: f64 = 32.0;
const NYQUIST_FRACTION: f64 = 0.95;

pub(crate) struct Kernel {
    bandwidth: f64,
    radius: i32,
    window_scale: f64,
}

impl Kernel {
    pub(crate) fn new(up: u32, down: u32) -> Self {
        let bandwidth = NYQUIST_FRACTION * f64::from(up.min(down)) / f64::from(down);
        Self {
            bandwidth,
            radius: libm::ceil(ZERO_CROSSINGS / bandwidth) as i32,
            window_scale: bessel_i0(BETA).recip(),
        }
    }

    pub(crate) fn first_offset(&self) -> i32 {
        1 - self.radius
    }

    pub(crate) fn tap_count(&self) -> u32 {
        (2 * self.radius) as u32
    }

    pub(crate) fn weight(&self, tap: u32, fraction: f64) -> f64 {
        let distance = f64::from(self.first_offset() + tap as i32) - fraction;
        let scaled = self.bandwidth * distance;
        let window_position = scaled / ZERO_CROSSINGS;
        // `f64::abs` is not available in `core` at the declared minimum Rust version.
        if libm::fabs(window_position) >= 1.0 {
            return 0.0;
        }
        let angle = PI * scaled;
        let sinc = if angle == 0.0 {
            1.0
        } else {
            libm::sin(angle) / angle
        };
        let window = bessel_i0(BETA * libm::sqrt(1.0 - window_position * window_position));
        self.bandwidth * sinc * window * self.window_scale
    }
}

fn bessel_i0(x: f64) -> f64 {
    let square = x * x * 0.25;
    let (mut total, mut term, mut order) = (1.0, 1.0, 1.0);
    loop {
        term *= square / (order * order);
        let next = total + term;
        if next == total {
            return total;
        }
        total = next;
        order += 1.0;
    }
}
