//! Which virtual display the Mac is asked for.

use telescope_session::Desktop;

use crate::proto::messages::DisplayRequest;

/// The most pixels a Mac's virtual display has.
const MOST: (u32, u32) = DisplayRequest::MAX_BACKING;
const LEAST: (u32, u32) = (640, 360);

/// A Mac draws only at whole scales. Above a desktop scale of 100 % it is asked for the window's
/// logical size at 2x, so that things are as large as everywhere here and sharp, and the picture
/// is shrunk to the window. Where that is more pixels than a Mac gives, it is asked for the same
/// logical size at 1x: the right size, a little soft. At 100 % it is the window's own pixels.
/// A window larger than the most a Mac gives gets that most, in the window's shape.
pub fn display_for(desktop: Desktop) -> DisplayRequest {
    let scale = desktop.scale_percent.clamp(50, 500);
    let logical = |px: u32| {
        (u64::from(px) * 100)
            .div_ceil(u64::from(scale))
            .min(1 << 20) as u32
    };
    let (mut width, mut height) = (logical(desktop.width), logical(desktop.height));
    let sharp = scale > 100 && width <= MOST.0 / 2 && height <= MOST.1 / 2;
    if !sharp && (width > MOST.0 || height > MOST.1) {
        let fit = (f64::from(MOST.0) / f64::from(width)).min(f64::from(MOST.1) / f64::from(height));
        width = (f64::from(width) * fit) as u32;
        height = (f64::from(height) * fit) as u32;
    }
    let factor = if sharp { 2 } else { 1 };
    let even = |v: u32, least: u32, most: u32| (v.clamp(least, most / factor)) & !1;
    DisplayRequest {
        width: even(width, LEAST.0, MOST.0),
        height: even(height, LEAST.1, MOST.1),
        scale: f64::from(factor),
    }
}
