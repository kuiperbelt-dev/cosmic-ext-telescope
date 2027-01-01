//! Where the remote picture lies in the widget, and what a pointer position means in it.

/// How the remote picture is sized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// One remote pixel is one screen pixel, centered; what does not fit is cut off.
    #[default]
    Match,
    /// The whole picture, smoothly scaled into the widget.
    Fit,
    /// One remote pixel is one screen pixel, with scrollbars.
    Actual,
}

/// A rectangle in screen pixels (or, for the widget's bounds, logical units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The picture's place on the screen, in screen pixels, for a widget at `bounds` (logical units)
/// on a display with `scale` screen pixels to the logical unit.
pub fn place(mode: Mode, bounds: Area, scale: f32, remote: (u32, u32)) -> Area {
    let (bx, by) = (bounds.x * scale, bounds.y * scale);
    let (bw, bh) = (bounds.width * scale, bounds.height * scale);
    let (mut w, mut h) = (remote.0 as f32, remote.1 as f32);
    if mode == Mode::Fit && w > 0.0 && h > 0.0 {
        let k = (bw / w).min(bh / h);
        (w, h) = ((w * k).round(), (h * k).round());
    }
    // A whole pixel, so that every remote pixel lands on exactly one of the screen's.
    Area {
        x: (bx + (bw - w) / 2.0).round(),
        y: (by + (bh - h) / 2.0).round(),
        width: w,
        height: h,
    }
}

/// Whether the logical point lies on the picture.
pub fn on_picture(picture: Area, scale: f32, point: (f32, f32)) -> bool {
    let (x, y) = (point.0 * scale, point.1 * scale);
    x >= picture.x
        && y >= picture.y
        && x < picture.x + picture.width
        && y < picture.y + picture.height
}

/// The remote pixel under the logical point; a point outside the picture gives the nearest one.
pub fn remote_pixel(
    picture: Area,
    scale: f32,
    remote: (u32, u32),
    point: (f32, f32),
) -> (u32, u32) {
    let axis = |point: f32, start: f32, length: f32, remote: u32| {
        // Wayland places the pointer in steps of 1/256 logical unit, so a position on the edge
        // of a pixel can arrive a hair short of it.
        let v = (point * scale - start + 0.01) * remote as f32 / length.max(1.0);
        (v.floor().max(0.0) as u32).min(remote.saturating_sub(1))
    };
    (
        axis(point.0, picture.x, picture.width, remote.0),
        axis(point.1, picture.y, picture.height, remote.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_lands_on_the_right_remote_pixel_at_100_125_150() {
        let widget = |width, height| Area {
            x: 0.0,
            y: 40.0,
            width,
            height,
        };
        // Widget of 1000x600 logical, 40 below the top; a 800x500 remote picture.
        // At 100 %: picture starts at (100, 90).
        let p = place(Mode::Match, widget(1000.0, 600.0), 1.0, (800, 500));
        assert_eq!((p.x, p.y), (100.0, 90.0));
        assert_eq!(remote_pixel(p, 1.0, (800, 500), (100.0, 90.0)), (0, 0));
        assert_eq!(remote_pixel(p, 1.0, (800, 500), (500.5, 340.5)), (400, 250));
        // At 125 %: 1250x750 screen pixels from y 50, picture at (225, 175).
        let p = place(Mode::Match, widget(1000.0, 600.0), 1.25, (800, 500));
        assert_eq!((p.x, p.y), (225.0, 175.0));
        assert_eq!(remote_pixel(p, 1.25, (800, 500), (180.0, 140.0)), (0, 0));
        assert_eq!(
            remote_pixel(p, 1.25, (800, 500), (500.0, 340.0)),
            (400, 250)
        );
        // Screen pixel 226 arrives as 180.80078125 (steps of 1/256): remote pixel 1.
        assert_eq!(
            remote_pixel(p, 1.25, (800, 500), (180.80078, 140.0)),
            (1, 0)
        );
        // At 150 %: 1500x900 from y 60, picture at (350, 260).
        let p = place(Mode::Match, widget(1000.0, 600.0), 1.5, (800, 500));
        assert_eq!((p.x, p.y), (350.0, 260.0));
        assert_eq!(remote_pixel(p, 1.5, (800, 500), (500.0, 340.0)), (400, 250));
        // Fit: 1600x1200 into 1000x600 is 800x600 at x 100, half size.
        let p = place(Mode::Fit, widget(1000.0, 600.0), 1.0, (1600, 1200));
        assert_eq!((p.x, p.width, p.height), (100.0, 800.0, 600.0));
        assert_eq!(
            remote_pixel(p, 1.0, (1600, 1200), (500.0, 340.0)),
            (800, 600)
        );
        // Outside stays inside the picture.
        assert_eq!(
            remote_pixel(p, 1.0, (1600, 1200), (-20.0, 900.0)),
            (0, 1199)
        );
    }
}
