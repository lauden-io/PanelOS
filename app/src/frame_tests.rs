//! The frames a screen asks for, counted on the PC: app.slint on a window the software renderer draws, on a clock the
//! test moves, turned like the panel's event loop turns (after a frame the next refresh, 60 a second; an animation asks
//! for the next refresh; otherwise it sleeps until the next timer). What the panel draws is the same UI, so the counts
//! say how often each screen draws there (the Skia renderer's own redraws after a move are not part of it). The same
//! screens are walked element by element: a still screen keeps every element it has (a new model makes a `for` build all
//! its rows again, at the cost of a frame's work each time).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, WindowAdapter};
use i_slint_core::item_tree::{ItemRc, ItemTreeRc};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{AppWindow, ClockInst, Glide, HomeInst, HomeItem, PageSlot, TimerInfo, WeatherData, WeatherDay, WeatherHour};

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
    /// What the app changes every second (at the test clock's whole seconds).
    each_second: Option<Box<dyn Fn(&AppWindow, u64)>>,
}

impl Screen {
    /// The UI after the start-up picture, paired and connected, on the pages.
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        // (each test runs on its own thread, which has no platform yet)
        let _ = slint::platform::set_platform(Box::new(TestScreen { window: window.clone() }));
        let ui = crate::new_window().unwrap();
        window.set_size(slint::PhysicalSize::new(480, 480));
        ui.show().unwrap();
        ui.set_intro_visible(false);
        ui.set_paired(true);
        Self { ui, window, pixels: vec![Rgb565Pixel::default(); 480 * 480], each_second: None }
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
            let second = now().as_secs();
            slint::platform::update_timers_and_animations();
            let pixels = &mut self.pixels;
            let drawn = self.window.draw_if_needed(|renderer| {
                renderer.render(pixels.as_mut_slice(), 480);
            });
            frames += drawn as u32;
            let refresh = if drawn || self.window.has_active_animations() { REFRESH } else { Duration::MAX };
            let timer = slint::platform::duration_until_next_timer_update().unwrap_or(Duration::MAX).max(Duration::from_millis(1));
            let mut step = refresh.min(timer).min(end - now());
            if self.each_second.is_some() {
                step = step.min(Duration::from_secs(second + 1) - now());
            }
            NOW.with(|n| n.set(n.get() + step));
            if let (Some(f), true) = (&self.each_second, now().as_secs() != second) {
                f(&self.ui, now().as_secs());
            }
        }
        frames
    }

    /// The panel's own page list (home, weather, music, timers) with weather, the home page's default widgets and
    /// background `theme` (8: the synthwave scene, with its pictures).
    fn home(&self, theme: i32) {
        let ui = &self.ui;
        let accent = slint::Color::from_rgb_u8(0xe5, 0x39, 0x35);
        let hours: Vec<WeatherHour> =
            (0..12).map(|h| WeatherHour { label: format!("{:02}", 8 + h).into(), temp: 10.0 + h as f32 * 0.5, ..Default::default() }).collect();
        let days: Vec<WeatherDay> = (0..7).map(|d| WeatherDay { label: format!("D{d}").into(), high: 14.0, low: 5.0, ..Default::default() }).collect();
        let weather = WeatherData {
            temperature: "12°".into(),
            condition: "Sunny".into(),
            high_low: "H 15° · L 7°".into(),
            hours: ModelRc::new(VecModel::from(hours)),
            days: ModelRc::new(VecModel::from(days)),
            theme,
            wind_kmh: 12.0,
            gust_kmh: 18.0,
            sun_el: 20.0,
            ..Default::default()
        };
        let (clock, _) = crate::pages::clock_data(&weather, "Dentist", &Default::default(), 1.0);
        ui.set_pages(ModelRc::new(VecModel::from(crate::pages::page_slots(None))));
        ui.set_weather(weather);
        ui.set_clock(clock);
        ui.set_home_items(ModelRc::new(VecModel::from(crate::pages::home_items(None, accent))));
        ui.set_weather_items(ModelRc::new(VecModel::from(crate::pages::weather_items(accent))));
        ui.set_home_inst(ModelRc::new(VecModel::from(vec![HomeInst::default()])));
        ui.set_home_music_pos(ModelRc::new(VecModel::from(vec![0.0f32])));
        if theme == 8 {
            let pic = |view: &str, floor: bool| crate::quick::picture(&format!("home/fl/fl-0-{view}{}.png", if floor { "-floor" } else { "" }));
            ui.set_home_fl_back_a(pic("day", false));
            ui.set_home_fl_floor_a(pic("day", true));
            ui.set_home_fl_back_b(pic("night", false));
            ui.set_home_fl_floor_b(pic("night", true));
        }
        ui.set_page(0);
    }

    /// Two timers counting down: their rows change in place every second, as the app changes them (`update_rows`).
    fn counting_timers(&mut self) {
        fn rows(t: u64) -> Vec<TimerInfo> {
            [("Pasta", 600u64), ("Tea", 300)]
                .iter()
                .enumerate()
                .map(|(i, (label, total))| {
                    let left = total.saturating_sub(t);
                    let text = format!("{}:{:02}", left / 60, left % 60);
                    TimerInfo { label: (*label).into(), text: text.into(), fr: left as f32 / *total as f32, index: i as i32, ..Default::default() }
                })
                .collect()
        }
        self.ui.set_timers(ModelRc::new(VecModel::from(rows(0))));
        self.each_second = Some(Box::new(|ui: &AppWindow, t: u64| {
            if let Some(m) = crate::pages::update_rows(&ui.get_timers(), rows(t)) {
                ui.set_timers(m);
            }
        }));
    }

    /// Every element instance in the window now (each `for` row and each `if` that holds is one; walking the tree
    /// builds what is due), held so that no new one can take the place of one that went.
    fn instances(&self) -> Vec<ItemTreeRc> {
        fn walk(item: ItemRc, out: &mut Vec<ItemTreeRc>) {
            if item.is_root() {
                out.push(item.item_tree().clone());
            }
            let mut child = item.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                walk(c, out);
            }
        }
        let mut out = Vec::new();
        walk(ItemRc::new_root(i_slint_core::window::WindowInner::from_pub(self.ui.window()).component()), &mut out);
        out
    }

    /// The elements built during `span` seconds of the test clock (after `settle` seconds for what a change started):
    /// the instances in the window at the end that were not there at the start.
    fn built(&mut self, settle: u64, span: u64) -> usize {
        self.run(Duration::from_secs(settle));
        let before = self.instances();
        self.run(Duration::from_secs(span));
        self.instances().iter().filter(|t| !before.iter().any(|b| ItemTreeRc::ptr_eq(b, t))).count()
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

#[test]
fn a_still_screen_builds_no_element_again() {
    let mut screen = Screen::new();
    screen.home(8);
    // the timer chips over the page, counting
    screen.counting_timers();
    let n = screen.built(3, 3);
    eprintln!("synthwave home page, two timers counting: {n} elements built in 3 s");
    assert_eq!(n, 0, "home page");
    // every clock widget style on the home page, with its seconds
    let accent = slint::Color::from_rgb_u8(0xe5, 0x39, 0x35);
    for style in 0..=10 {
        let clock = HomeItem { kind: 0, col: 0, row: 0, w: 4, h: 2, style, accent, weight: 600, tap: true, neon: true, opts: 1, card: 0 };
        screen.ui.set_home_items(ModelRc::new(VecModel::from(vec![clock])));
        let n = screen.built(2, 3);
        eprintln!("home clock widget style {style} with seconds: {n} elements built in 3 s");
        assert_eq!(n, 0, "clock widget style {style}");
    }
    // every screensaver face, with and without its seconds
    screen.each_second = None;
    screen.ui.set_timers(ModelRc::default());
    screen.ui.set_screensaver_on(true);
    for style in 0..=10 {
        for seconds in [false, true] {
            screen.ui.set_saver_style(style);
            screen.ui.set_saver_seconds(seconds);
            let n = screen.built(2, 3);
            eprintln!("screensaver face {style}, seconds {seconds}: {n} elements built in 3 s");
            assert_eq!(n, 0, "screensaver face {style}, seconds {seconds}");
        }
    }
}
