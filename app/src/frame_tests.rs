//! The frames a screen asks for, counted on the PC: app.slint on a window the software renderer draws, on a clock the
//! test moves, turned like the panel's event loop turns (after a frame the next refresh, 60 a second; an animation asks
//! for the next refresh; otherwise it sleeps until the next timer). What the panel draws is the same UI, so the counts
//! say how often each screen draws there (the Skia renderer's own redraws after a move are not part of it).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{AppWindow, ClockInst, Glide, PageSlot};

thread_local! {
    /// The test's clock.
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

fn now() -> Duration {
    NOW.with(|n| n.get())
}

struct TestScreen {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TestScreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        now()
    }
}

/// One refresh of the panel's display.
const REFRESH: Duration = Duration::from_micros(16_667);

struct Screen {
    ui: AppWindow,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<Rgb565Pixel>,
}

impl Screen {
    /// The UI after the start-up picture, paired and connected, on the pages.
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        // (each test runs on its own thread, which has no platform yet)
        let _ = slint::platform::set_platform(Box::new(TestScreen { window: window.clone() }));
        let ui = AppWindow::new().unwrap();
        window.set_size(slint::PhysicalSize::new(480, 480));
        ui.show().unwrap();
        ui.set_intro_visible(false);
        ui.set_paired(true);
        Self { ui, window, pixels: vec![Rgb565Pixel::default(); 480 * 480] }
    }

    /// A clock page of `style` (6: the wandering clock) as the only page.
    fn clock_page(&self, style: i32, speed: f32, seconds: bool) {
        self.ui.set_pages(ModelRc::new(VecModel::from(vec![PageSlot { kind: "clock".into(), variant: style, ..Default::default() }])));
        self.ui.set_clock_inst(ModelRc::new(VecModel::from(vec![ClockInst { weight: 600, width: 1.0, seconds, speed, ..Default::default() }])));
        self.ui.set_page(0);
    }

    /// Turns the loop for `span` of the test clock; the frames drawn in it.
    fn run(&mut self, span: Duration) -> u32 {
        let end = now() + span;
        let mut frames = 0;
        while now() < end {
            slint::platform::update_timers_and_animations();
            let pixels = &mut self.pixels;
            let drawn = self.window.draw_if_needed(|renderer| {
                renderer.render(pixels.as_mut_slice(), 480);
            });
            frames += drawn as u32;
            let refresh = if drawn || self.window.has_active_animations() { REFRESH } else { Duration::MAX };
            let timer = slint::platform::duration_until_next_timer_update().unwrap_or(Duration::MAX).max(Duration::from_millis(1));
            let step = refresh.min(timer).min(end - now());
            NOW.with(|n| n.set(n.get() + step));
        }
        frames
    }

    /// Frames a second over `secs` seconds, after `settle` seconds for what the change started.
    fn rate(&mut self, settle: u64, secs: u64) -> f32 {
        self.run(Duration::from_secs(settle));
        self.run(Duration::from_secs(secs)) as f32 / secs as f32
    }
}

#[test]
fn a_still_clock_page_draws_once_a_second() {
    let mut screen = Screen::new();
    screen.clock_page(0, 20.0, false);
    let fps = screen.rate(2, 10);
    eprintln!("still clock page: {fps:.1} frames/s");
    assert!(fps <= 1.5, "{fps}");
}

#[test]
fn the_wandering_clock_takes_steps_of_glide_step() {
    let mut screen = Screen::new();
    // at 1/8 px every refresh is needed from 7.5 px/s up: the clock page at 20 px/s draws them all
    screen.clock_page(6, 20.0, false);
    let every = screen.rate(2, 10);
    eprintln!("wandering clock, 20 px/s, step 1/8 px: {every:.1} frames/s");
    assert!(every > 55.0, "{every}");
    // a step of 2/3 px: every second refresh (30 a second), and every one around the bounces
    screen.ui.global::<Glide>().set_step(2.0 / 3.0);
    let half = screen.rate(2, 20);
    eprintln!("wandering clock, 20 px/s, step 2/3 px: {half:.1} frames/s");
    assert!(half > 28.0 && half < 36.0, "{half}");
    // 5 px/s at 1/2 px: every sixth refresh (10 a second)
    screen.clock_page(6, 5.0, false);
    screen.ui.global::<Glide>().set_step(0.5);
    let slow = screen.rate(2, 20);
    eprintln!("wandering clock, 5 px/s, step 1/2 px: {slow:.1} frames/s");
    assert!(slow > 9.0 && slow < 14.0, "{slow}");
}

#[test]
fn the_screensaver_draws_only_its_clock() {
    let mut screen = Screen::new();
    // an animated page under it: the wandering clock page
    screen.clock_page(6, 20.0, false);
    screen.ui.set_saver_style(0);
    screen.ui.set_saver_seconds(false);
    screen.ui.set_screensaver_on(true);
    let fps = screen.rate(3, 10);
    eprintln!("screensaver, still clock face over a moving page: {fps:.1} frames/s");
    assert!(fps <= 1.5, "{fps}");
}

#[test]
fn nothing_under_the_dashboard_draws() {
    let mut screen = Screen::new();
    screen.clock_page(6, 20.0, false);
    let pages = screen.rate(2, 5);
    eprintln!("wandering clock page: {pages:.1} frames/s");
    assert!(pages > 55.0, "{pages}");
    // the dashboard over it (no loading screen, no web frames: what is left is what the pages ask for)
    screen.ui.set_web_loading(false);
    screen.ui.set_web_overlay(false);
    screen.ui.set_web_active(true);
    screen.ui.set_dashboard_mode(true);
    let dashboard = screen.rate(2, 10);
    eprintln!("dashboard over the wandering clock page: {dashboard:.1} frames/s");
    assert!(dashboard <= 1.5, "{dashboard}");
    // and back: the page moves again
    screen.ui.set_dashboard_mode(false);
    let back = screen.rate(2, 5);
    assert!(back > 55.0, "{back}");
}
