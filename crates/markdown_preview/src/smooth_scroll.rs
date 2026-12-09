use std::time::{Duration, Instant};

use gpui::{Pixels, ScrollHandle, point, px};

/// After this long about 63% of the remaining distance is covered. The same feel as
/// Lenis with `lerp: 0.12` (1 / (60 × 0.12) s).
const TIME_CONSTANT: Duration = Duration::from_millis(140);
/// The first frame of an animation has no previous frame to measure from.
const FIRST_FRAME: Duration = Duration::from_millis(16);
const SNAP_DISTANCE: Pixels = px(0.5);

/// Eases a scroll handle's vertical offset towards a target, one frame at a time.
#[derive(Debug, Default)]
pub(crate) struct SmoothScroll {
    target: Option<Pixels>,
    last_frame: Option<Instant>,
    /// The offset the animation set last. Finding another offset means something else
    /// (the scrollbar, the keyboard, a trackpad) scrolled, which stops the animation.
    last_offset: Option<Pixels>,
}

impl SmoothScroll {
    /// Moves the target by `delta`, so that quick wheel notches add up.
    pub fn scroll_by(&mut self, delta: Pixels, scroll_handle: &ScrollHandle) {
        let base = self.target.unwrap_or_else(|| scroll_handle.offset().y);
        self.scroll_to(base + delta, scroll_handle);
    }

    pub fn scroll_to(&mut self, target: Pixels, scroll_handle: &ScrollHandle) {
        if self.target.is_none() {
            self.last_frame = None;
            self.last_offset = Some(scroll_handle.offset().y);
        }
        self.target = Some(clamp_offset(target, scroll_handle));
    }

    pub fn stop(&mut self) {
        *self = Self::default();
    }

    /// Moves the scroll handle one frame towards the target. Returns whether another
    /// frame is needed.
    pub fn advance(&mut self, now: Instant, scroll_handle: &ScrollHandle) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        let offset = scroll_handle.offset();
        if self
            .last_offset
            .is_some_and(|last_offset| (offset.y - last_offset).abs() > SNAP_DISTANCE)
        {
            self.stop();
            return false;
        }

        // The content may have changed height since the target was set.
        let target = clamp_offset(target, scroll_handle);
        let elapsed = self.last_frame.map_or(FIRST_FRAME, |last_frame| {
            now.saturating_duration_since(last_frame)
        });
        let progress = 1. - (-elapsed.as_secs_f32() / TIME_CONSTANT.as_secs_f32()).exp();
        let mut y = offset.y + (target - offset.y) * progress;
        let done = (target - y).abs() < SNAP_DISTANCE;
        if done {
            y = target;
        }
        scroll_handle.set_offset(point(offset.x, y));

        if done {
            self.stop();
        } else {
            self.target = Some(target);
            self.last_frame = Some(now);
            self.last_offset = Some(y);
        }
        !done
    }
}

fn clamp_offset(y: Pixels, scroll_handle: &ScrollHandle) -> Pixels {
    y.clamp(-scroll_handle.max_offset().y, Pixels::ZERO)
}
