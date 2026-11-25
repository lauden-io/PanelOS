//! The dark screen: while the backlight is off nothing is drawn.
//!
//! The screensaver keeps the screen dark with its "Screen off" style, or after Screen off in the quick shade. Once the
//! backlight has faded out, the UI shows its dark picture (`screen-dark` in `app.slint`: black, the screensaver's clock
//! not built, so none of its timers or animations run) and the event loop draws that one frame and then nothing
//! (`platform::set_dark`), so the CPU clock's dark cap holds. The moment the screen is to light again (a touch, an
//! approach, a ring, the voice, Home Assistant showing something, a style that shows a clock) the UI draws again at
//! once, the current picture before the backlight comes up (its level follows at the next half-second tick), and the
//! frame left on the screen meanwhile is the black one. Everything else (alarms, timers, voice, music, Home Assistant,
//! notifications, the approach and touch wake, the clock's time) runs as before.

use std::cell::Cell;

use slint::ComponentHandle;

use crate::{AppWindow, UiState};

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// Whether the screen is dark now (nothing drawn).
pub fn on() -> bool {
    ON.with(|d| d.get())
}

/// The screensaver keeps the screen dark: its "Screen off" style, or Screen off from the quick shade.
pub fn saver_keeps_dark(s: &UiState) -> bool {
    s.screensaver && (s.settings.screensaver_style == "black" || s.screen_off)
}

/// The dark screen's next state: on once the backlight is off while the screensaver wants the screen dark, off as soon
/// as the screen is to light (`wanted` false).
fn next(on: bool, wanted: bool, backlight_off: bool) -> bool {
    wanted && (on || backlight_off)
}

/// UI thread (the half-second tick, a wake): the dark screen on or off as the state says.
pub fn follow(ui: &AppWindow, s: &UiState) {
    let wanted = saver_keeps_dark(s) && s.brightness_target <= 0.0;
    let now = next(on(), wanted, s.backlight.off_at(s.brightness));
    if ON.with(|d| d.replace(now)) == now {
        return;
    }
    eprintln!("nspanel-app: dark screen: {}", if now { "nothing drawn" } else { "drawn again" });
    crate::platform::set_dark(now);
    ui.set_screen_dark(now);
    ui.window().request_redraw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_once_the_backlight_is_off_and_lit_at_once() {
        // the screensaver wants it dark: drawn while the backlight still fades out, then dark
        assert!(!next(false, true, false));
        assert!(next(false, true, true));
        // dark, it stays so while it is wanted
        assert!(next(true, true, true));
        // a wake (or a style that shows a clock): drawn again at once, whatever the backlight is still at
        assert!(!next(true, false, true));
        assert!(!next(false, false, true));
    }
}
