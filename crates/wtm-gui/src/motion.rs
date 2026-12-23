//! The one place that decides whether, how long and how often the window
//! moves by itself.
//!
//! Motion only ever changes geometry and opacity. Numbers, labels and chart
//! samples are never interpolated: every reading shown was measured. Each
//! movement ends by itself, so a still window draws no extra frames; the
//! live map is the only page that keeps moving, while it is open.
//!
//! State lives under the caller's id and is never dropped, so ids must come
//! from a fixed set, never from processes or rows.

use eframe::egui::{Context, Id};
use std::time::Duration;

/// Something the user did: a page opens, the current page changes.
pub const QUICK: f32 = 0.18;
/// A new sample arrives: gauges glide to it, the newest point beats once.
pub const SAMPLE: f32 = 0.35;

const SMOOTH: Duration = Duration::from_millis(16);
/// Movement that follows the once-a-second samples draws about 30 frames a
/// second: smooth enough for a gauge, at a fraction of the cost.
const CALM: Duration = Duration::from_millis(33);

fn system_id() -> Id {
    Id::unique("system-animations")
}

/// Remembers whether Windows itself animates; `true` if that changed.
pub fn set_system(ctx: &Context, wanted: bool) -> bool {
    ctx.data_mut(|d| {
        let last = d.get_temp_mut_or(system_id(), true);
        std::mem::replace(last, wanted) != wanted
    })
}

/// "Animation effects" in Windows' own settings; on in tests, whatever the
/// PC that runs them says.
pub fn windows_animates() -> bool {
    cfg!(test) || wtm_sys::window::animations_wanted()
}

pub fn system_wants(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(system_id())).unwrap_or(true)
}

/// Whether anything may move: not with "Reduce interface animation" on, with
/// Windows' own animations off, or in a minimized window.
pub fn on(ctx: &Context) -> bool {
    ctx.global_style().animation_time > 0.0 && !ctx.input(|i| i.viewport().minimized == Some(true))
}

/// Movement that comes with every sample is only for the window in use:
/// RustWTM must not cost more just because it is open on another screen.
fn follows_samples(ctx: &Context) -> bool {
    on(ctx) && ctx.input(|i| i.viewport().focused.unwrap_or(true))
}

/// Fast at first, then settling.
pub fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// 0..=1 since `key` last changed; 1 at rest, and the first time it is seen.
fn since(ctx: &Context, id: Id, key: u64, seconds: f32, moves: bool, frame: Duration) -> f32 {
    let now = ctx.input(|i| i.time);
    let started = ctx.data_mut(|d| {
        let state: &mut (u64, f64) = d.get_temp_mut_or(id, (key, f64::NEG_INFINITY));
        if state.0 != key {
            *state = (key, now);
        }
        if !moves {
            state.1 = f64::NEG_INFINITY;
        }
        state.1
    });
    let t = ((now - started) / f64::from(seconds)).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ctx.request_repaint_after(frame);
    }
    t
}

/// How far something the user just switched to has come in.
pub fn enter(ctx: &Context, id: Id, key: u64) -> f32 {
    ease(since(ctx, id, key, QUICK, on(ctx), SMOOTH))
}

/// One beat per sample: 0..1 while it lasts, `None` at rest.
pub fn beat(ctx: &Context, id: Id, sample: u64) -> Option<f32> {
    let t = since(ctx, id, sample, SAMPLE, follows_samples(ctx), CALM);
    (t < 1.0).then_some(t)
}

fn glide_with(
    ctx: &Context,
    id: Id,
    target: f32,
    seconds: f32,
    moves: bool,
    frame: Duration,
) -> f32 {
    if !target.is_finite() {
        return target;
    }
    let now = ctx.input(|i| i.time);
    let (value, moving) = ctx.data_mut(|d| {
        // From, to, and when it set off.
        let state: &mut (f32, f32, f64) =
            d.get_temp_mut_or(id, (target, target, f64::NEG_INFINITY));
        let at = |s: &(f32, f32, f64)| {
            let t = ((now - s.2) / f64::from(seconds)).clamp(0.0, 1.0) as f32;
            (s.0 + (s.1 - s.0) * ease(t), t < 1.0)
        };
        if !moves {
            *state = (target, target, f64::NEG_INFINITY);
        } else if state.1 != target {
            *state = (at(state).0, target, now);
        }
        at(state)
    });
    if moving {
        ctx.request_repaint_after(frame);
        value
    } else {
        target
    }
}

/// Where a gauge or bar is drawn on its way to `target`.
pub fn glide(ctx: &Context, id: Id, target: f32) -> f32 {
    glide_with(ctx, id, target, SAMPLE, follows_samples(ctx), CALM)
}

/// Where a marker is drawn on its way to what the user chose.
pub fn slide(ctx: &Context, id: Id, target: f32) -> f32 {
    glide_with(ctx, id, target, QUICK, on(ctx), SMOOTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    /// One frame at `time`; returns `f`'s result and the wished repaint.
    fn frame<R>(ctx: &Context, time: f64, mut f: impl FnMut(&Context) -> R) -> (R, Duration) {
        let mut result = None;
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| result = Some(f(ui.ctx())));
        out.textures_delta.clear();
        let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (result.unwrap(), delay)
    }

    fn moving() -> Context {
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.1);
        // egui asks for repaints of its own at first.
        for t in 0..4 {
            frame(&ctx, f64::from(t) * 0.1, |_| ());
        }
        ctx
    }

    #[test]
    fn a_gauge_glides_to_its_reading_and_then_rests() {
        let ctx = moving();
        let id = Id::unique("gauge");
        let at = |time, value| frame(&ctx, time, |c| glide(c, id, value));
        // Nothing to come from: it starts at its reading.
        assert_eq!(at(1.0, 20.0).0, 20.0);
        let (first, wait) = at(2.0, 80.0);
        assert_eq!(first, 20.0);
        assert!(wait <= CALM);
        let (middle, _) = at(2.1, 80.0);
        assert!((20.0..80.0).contains(&middle) && middle > first);
        // A new reading on the way starts from where the gauge is.
        assert_eq!(at(2.1, 30.0).0, middle);
        let (end, wait) = at(3.0, 30.0);
        assert_eq!(end, 30.0);
        assert!(wait > Duration::from_secs(1), "no frames at rest: {wait:?}");
        assert!(at(4.0, f32::NAN).0.is_nan());
    }

    #[test]
    fn a_page_comes_in_once_and_each_sample_beats_once() {
        let ctx = moving();
        let id = Id::unique("page");
        let page = |time, key: u64| frame(&ctx, time, |c| enter(c, id, key)).0;
        assert_eq!(page(1.0, 7), 1.0);
        assert_eq!(page(2.0, 8), 0.0);
        assert!((0.1..1.0).contains(&page(2.05, 8)));
        assert_eq!(page(3.0, 8), 1.0);
        let id = Id::unique("beat");
        let beats = |time, sample| frame(&ctx, time, |c| beat(c, id, sample)).0;
        assert_eq!(beats(4.0, 1), None);
        assert_eq!(beats(5.0, 2), Some(0.0));
        assert_eq!(beats(6.0, 2), None);
    }

    #[test]
    fn nothing_moves_when_motion_is_reduced() {
        let ctx = moving();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let (gauge, page) = (Id::unique("gauge"), Id::unique("page"));
        for (time, value) in [(1.0, 10.0), (2.0, 90.0)] {
            let ((v, p, b), wait) = frame(&ctx, time, |c| {
                (
                    glide(c, gauge, value),
                    enter(c, page, value as u64),
                    beat(c, page.with("beat"), value as u64),
                )
            });
            assert_eq!((v, p, b), (value, 1.0, None));
            assert!(wait > Duration::from_secs(1));
        }
        // Switched back on, nothing that already happened is replayed.
        ctx.all_styles_mut(|s| s.animation_time = 0.1);
        assert_eq!(frame(&ctx, 3.0, |c| glide(c, gauge, 90.0)).0, 90.0);
    }

    #[test]
    fn windows_own_setting_is_remembered() {
        let ctx = Context::default();
        assert!(system_wants(&ctx));
        assert!(!set_system(&ctx, true));
        assert!(set_system(&ctx, false));
        assert!(!system_wants(&ctx));
    }
}
