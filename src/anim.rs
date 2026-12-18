//! Easing functions ported from `lib/Drawing/Easing.vala`, and the animation
//! progress helpers used by the renderer.

use std::time::{Duration, Instant};

/// Linear easing.
pub fn linear(t: f64) -> f64 {
    t.clamp(0.0, 1.0)
}

/// `EASE_IN_CUBIC`
pub fn ease_in_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

/// `EASE_OUT_CUBIC`
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    t * t * t + 1.0
}

/// Smooth acceleration out of the start and into the stop. Used for motion
/// that should glide, such as the bar's blob between workspaces.
pub fn ease_in_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = -2.0 * t + 2.0;
        1.0 - f * f * f / 2.0
    }
}

/// Plank's `easing_bounce()`:
///
/// ```text
/// |sin(n * PI * t / d) * min(1, (1 - t/d) * (2n) / (2n - 1))|
/// ```
pub fn easing_bounce(t: f64, d: f64, n: f64) -> f64 {
    if d <= 0.0 {
        return 0.0;
    }
    let p = (t / d).clamp(0.0, 1.0);
    let decay = ((1.0 - p) * (2.0 * n) / (2.0 * n - 1.0)).min(1.0);
    (n * std::f64::consts::PI * p).sin().abs() * decay
}

/// Milliseconds since `start`.
pub fn elapsed_ms(now: Instant, start: Instant) -> f64 {
    now.saturating_duration_since(start).as_secs_f64() * 1000.0
}

/// Progress of an animation that started at `start` and lasts `duration_ms`.
/// Returns 1.0 once the duration has elapsed.
pub fn progress(now: Instant, start: Instant, duration_ms: f64) -> f64 {
    if duration_ms <= 0.0 {
        return 1.0;
    }
    (elapsed_ms(now, start) / duration_ms).clamp(0.0, 1.0)
}

/// True while `now` is within `duration_ms` of `start`.
pub fn running(now: Instant, start: Instant, duration_ms: f64) -> bool {
    now.saturating_duration_since(start)
        < Duration::from_secs_f64((duration_ms / 1000.0).max(0.0))
}
