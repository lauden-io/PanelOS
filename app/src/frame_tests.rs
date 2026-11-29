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
    /// The tinted copies the GPU renderer would make, counted at each frame drawn (`tints`).
    tints: Option<Rc<tints::TintCounts>>,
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
        Self { ui, window, pixels: vec![Rgb565Pixel::default(); 480 * 480], each_second: None, tints: None }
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
            if let (true, Some(t)) = (drawn, &self.tints) {
                tints::count(&self.ui, t);
            }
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

/// Pixels that differ clearly (by more than a quarter of a channel's range) between two pictures of the screen.
fn clearly_different(a: &[Rgb565Pixel], b: &[Rgb565Pixel]) -> usize {
    let channels = |p: &Rgb565Pixel| [((p.0 >> 11) & 31) as i32 * 2, ((p.0 >> 5) & 63) as i32, (p.0 & 31) as i32 * 2];
    a.iter().zip(b).filter(|(x, y)| channels(x).iter().zip(channels(y)).any(|(c, d)| (c - d).abs() > 16)).count()
}

/// The dark screen (the screensaver keeps the screen dark and the backlight is off, `dark.rs`): one black frame, then
/// no frame, no timer and no animation, also with the wandering screensaver clock that draws 60 frames a second; lit
/// again it draws at once, and the clock face built again shows the time of that moment from its first frame.
#[test]
fn a_dark_screen_draws_nothing_and_its_clock_comes_back_current() {
    let mut screen = Screen::new();
    // the wandering screensaver clock over a clock page with its seconds
    screen.clock_page(0, 20.0, true);
    screen.ui.set_saver_style(6);
    screen.ui.set_saver_seconds(true);
    screen.ui.set_screensaver_on(true);
    let saver = screen.rate(3, 5);
    eprintln!("wandering screensaver clock: {saver:.1} frames/s");
    assert!(saver > 55.0, "{saver}");
    screen.ui.set_screen_dark(true);
    let last = screen.run(Duration::from_millis(100));
    assert_eq!(last, 1, "the dark picture: one frame");
    assert!(screen.pixels.iter().all(|p| p.0 == 0), "the dark picture is not black");
    let dark = screen.run(Duration::from_secs(10));
    eprintln!("dark screen: {dark} frames in 10 s");
    assert_eq!(dark, 0);
    assert!(!screen.window.has_active_animations(), "an animation runs on the dark screen");
    assert!(slint::platform::duration_until_next_timer_update().is_none(), "a timer runs on the dark screen");
    // meanwhile a face with its seconds line is chosen; lit again (the screensaver stays: a style that shows a clock)
    screen.ui.set_saver_style(1);
    screen.run(Duration::from_secs(1));
    screen.ui.set_screen_dark(false);
    slint::platform::update_timers_and_animations();
    let pixels = &mut screen.pixels;
    let drawn = screen.window.draw_if_needed(|renderer| {
        renderer.render(pixels.as_mut_slice(), 480);
    });
    assert!(drawn, "lit again: no frame at once");
    let first = screen.pixels.clone();
    assert!(first.iter().any(|p| p.0 != 0), "lit again: still black");
    // a breath later (the seconds have moved 1/20 s, the line by a third of a pixel): the same picture, or the first
    // frame showed the seconds as 0 (the line empty and the minute's full line over it)
    screen.run(Duration::from_millis(50));
    let moved = clearly_different(&first, &screen.pixels);
    eprintln!("lit again: {moved} pixels clearly changed in the first 50 ms");
    assert!(moved < 40, "{moved}");
    let lit = screen.rate(0, 5);
    eprintln!("lit again, face 1 with seconds: {lit:.1} frames/s");
    assert!(lit > 20.0, "{lit}");
}

/// A wandering clock page out of sight (another page shown, under the screensaver, under the dark screen) keeps no
/// animation running: on the panel the GPU window draws a frame at every refresh while one runs, even when nothing
/// visible changes.
#[test]
fn a_wandering_clock_out_of_sight_runs_no_animation() {
    let mut screen = Screen::new();
    let slots = vec![
        PageSlot { kind: "clock".into(), variant: 0, n: 0, ..Default::default() },
        PageSlot { kind: "clock".into(), variant: 6, n: 1, ..Default::default() },
    ];
    let clock = ClockInst { weight: 600, width: 1.0, seconds: false, speed: 20.0, ..Default::default() };
    screen.ui.set_pages(ModelRc::new(VecModel::from(slots)));
    screen.ui.set_clock_inst(ModelRc::new(VecModel::from(vec![clock.clone(), clock])));
    screen.ui.set_page(1);
    let wandering = screen.rate(2, 5);
    assert!(wandering > 55.0, "{wandering}");
    assert!(screen.window.has_active_animations());
    // the still clock page shown, the wandering one beside it
    screen.ui.set_page(0);
    let beside = screen.rate(3, 5);
    eprintln!("still clock page, a wandering one beside it: {beside:.1} frames/s");
    assert!(beside <= 1.5, "{beside}");
    assert!(!screen.window.has_active_animations(), "the wandering clock beside the page keeps an animation running");
    // a still screensaver face over it, then the dark screen
    screen.ui.set_page(1);
    screen.run(Duration::from_secs(1));
    screen.ui.set_saver_style(0);
    screen.ui.set_saver_seconds(false);
    screen.ui.set_screensaver_on(true);
    screen.run(Duration::from_secs(3));
    assert!(!screen.window.has_active_animations(), "the wandering clock under the screensaver keeps an animation running");
    screen.ui.set_screen_dark(true);
    screen.run(Duration::from_secs(2));
    assert!(!screen.window.has_active_animations(), "the wandering clock under the dark screen keeps an animation running");
    // back on screen it wanders on
    screen.ui.set_screen_dark(false);
    screen.ui.set_screensaver_on(false);
    let back = screen.rate(2, 5);
    assert!(back > 55.0, "{back}");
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

/// The start-up picture opening onto the synthwave home page (StartHandover, after the app's steps under the still
/// picture, `handover::Intro`): every page is drawn under the picture first, also when the first frames are slow (as
/// the GPU's are: on the panel the old clock-bound steps drew 1 of 8 pages); then every frame of the opening with its
/// time on the PC's software renderer (whole frames, as the panel's GPU draws them), and the elements built meanwhile
/// (a page built during the opening costs frames).
#[test]
fn the_start_up_picture_opens_without_building_a_page() {
    use crate::handover::{Intro, IntroStep};
    use std::time::Instant;
    let mut screen = Screen::new();
    screen.home(8);
    let ui = screen.ui.clone_strong();
    assert!(crate::handover::set_layers(&ui));
    ui.set_intro_visible(true);
    ui.set_intro(true);
    let t0 = Instant::now();
    let mut intro = Intro::new(t0);
    let mut waited = 0;
    let mut frames = 0u64;
    let mut warmed = std::collections::BTreeSet::new();
    // the first frame takes 2 s (on the panel: 2 s between the start-up picture and the first frame on the screen)
    NOW.with(|n| n.set(n.get() + Duration::from_secs(2)));
    while intro.step(&ui, t0 + now(), frames, false, true) != IntroStep::Opens {
        warmed.insert(ui.get_warm_page());
        // each page's first frame takes 150 ms
        let drawn = screen.run(Duration::from_millis(20)) as u64;
        if drawn > 0 {
            NOW.with(|n| n.set(n.get() + Duration::from_millis(150)));
        }
        frames += drawn;
        waited += 20;
        assert!(waited < 10_000, "it never opened");
    }
    let pages = slint::Model::row_count(&ui.get_pages()) as i32;
    // every page drawn under the picture (the one shown is drawn in its place: warm page -1)
    assert!((0..pages).all(|k| k == ui.get_page() || warmed.contains(&k)), "pages drawn under the picture: {warmed:?} of {pages}");
    let before = screen.instances();
    let mut frames: Vec<(u64, f64)> = Vec::new();
    let opened = now();
    while now() < opened + Duration::from_millis(1700) {
        slint::platform::update_timers_and_animations();
        let pixels = &mut screen.pixels;
        let t = Instant::now();
        let drawn = screen.window.draw_if_needed(|renderer| {
            renderer.render(pixels.as_mut_slice(), 480);
        });
        if drawn {
            frames.push(((now() - opened).as_millis() as u64, t.elapsed().as_secs_f64() * 1000.0));
        }
        NOW.with(|n| n.set(n.get() + REFRESH));
    }
    let built: Vec<_> = screen.instances().into_iter().filter(|t| !before.iter().any(|b| ItemTreeRc::ptr_eq(b, t))).collect();
    assert!(built.is_empty(), "{} elements built during the opening", built.len());
    // a frame for every refresh of the opening (300 + 1100 ms)
    let opening: Vec<&(u64, f64)> = frames.iter().filter(|(at, _)| *at <= 1400).collect();
    assert!(opening.len() >= 80 && opening.windows(2).all(|w| w[1].0 - w[0].0 <= 17), "a refresh without a frame during the opening");
    // the page alone, for comparison
    ui.set_intro_visible(false);
    let mut page = Vec::new();
    for _ in 0..30 {
        screen.window.request_redraw();
        let pixels = &mut screen.pixels;
        let t = Instant::now();
        screen.window.draw_if_needed(|renderer| {
            renderer.render(pixels.as_mut_slice(), 480);
        });
        page.push(t.elapsed().as_secs_f64() * 1000.0);
        NOW.with(|n| n.set(n.get() + REFRESH));
    }
    page.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let ms: Vec<String> = frames.iter().map(|(at, ms)| format!("{at}:{ms:.1}")).collect();
    eprintln!(
        "opening after {waited} ms of steps ({} pages drawn under the picture): {} frames, {} elements built; frame at ms: render ms: {}",
        warmed.len(),
        frames.len(),
        built.len(),
        ms.join(" ")
    );
    eprintln!("the page alone: median {:.1} ms, max {:.1} ms", page[page.len() / 2], page[page.len() - 1]);
}

/// Still pages under the start-up picture: each step that puts a page under it asks for a frame, so the picture does
/// not wait for something on the page to move before it goes on (it waited up to its 5 s limit).
#[test]
fn still_pages_do_not_hold_the_start_up_picture() {
    use crate::handover::{Intro, IntroStep};
    use std::time::Instant;
    let mut screen = Screen::new();
    let slots: Vec<PageSlot> = (0..4).map(|n| PageSlot { kind: "todo".into(), n, cfg: n, ..Default::default() }).collect();
    screen.ui.set_pages(ModelRc::new(VecModel::from(slots)));
    screen.ui.set_page(0);
    let ui = screen.ui.clone_strong();
    assert!(crate::handover::set_layers(&ui));
    ui.set_intro_visible(true);
    ui.set_intro(true);
    screen.run(Duration::from_secs(2));
    assert_eq!(screen.run(Duration::from_secs(2)), 0, "the covered screen is not still: the test says nothing");
    let t0 = Instant::now();
    let mut intro = Intro::new(t0);
    let (mut frames, mut waited) = (0u64, 0u64);
    while intro.step(&ui, t0 + now(), frames, false, true) != IntroStep::Opens {
        frames += screen.run(Duration::from_millis(20)) as u64;
        waited += 20;
        assert!(waited < 10_000, "it never opened");
    }
    eprintln!("4 still pages: opened after {waited} ms of steps, {frames} frames");
    assert!(waited <= 600, "the start-up picture waited {waited} ms over still pages");
    assert!(!ui.get_start_waiting(), "a waiting light over a short wait");
}

/// Brightness of the rows of the start-up picture's name (the sum of the 5-6-5 channels).
fn name_light(screen: &Screen) -> u64 {
    let y = screen.ui.get_start_name_y() as usize;
    let h = screen.ui.get_start_name().size().height as usize;
    screen.pixels[y * 480..(y + h) * 480].iter().map(|p| ((p.0 >> 11) & 31) as u64 + ((p.0 >> 5) & 63) as u64 / 2 + (p.0 & 31) as u64).sum()
}

/// A warm-up longer than 1 s under the still start-up picture: the waiting light runs on the name (it dims), and it
/// fades out (200 ms) before the picture opens; a short one shows none.
#[test]
fn a_long_warm_up_runs_the_waiting_light_and_lets_it_fade_before_the_opening() {
    use crate::handover::{Intro, IntroStep};
    use std::time::Instant;
    let mut screen = Screen::new();
    screen.home(8);
    let ui = screen.ui.clone_strong();
    assert!(crate::handover::set_layers(&ui));
    ui.set_intro_visible(true);
    ui.set_intro(true);
    screen.window.request_redraw();
    screen.run(Duration::from_millis(50));
    let full = name_light(&screen);
    let t0 = Instant::now();
    let mut intro = Intro::new(t0);
    let (mut frames, mut first) = (0u64, None);
    let (mut on_at, mut off_at, mut dimmest) = (None, None, full);
    loop {
        let at = now();
        let step = intro.step(&ui, t0 + at, frames, false, true);
        let since = at - *first.get_or_insert(at);
        if ui.get_start_waiting() && on_at.is_none() {
            on_at = Some(since);
        }
        if !ui.get_start_waiting() && on_at.is_some() && off_at.is_none() {
            off_at = Some(since);
        }
        if step == IntroStep::Opens {
            let off = off_at.expect("the light never went off");
            assert!(since >= off + Duration::from_millis(200), "opened {} ms after the light went off", (since - off).as_millis());
            break;
        }
        // each page's first frame takes 500 ms: the warm-up lasts well over 1 s
        let drawn = screen.run(Duration::from_millis(20)) as u64;
        if drawn > 0 && ui.get_warm_page() >= 0 {
            NOW.with(|n| n.set(n.get() + Duration::from_millis(500)));
        }
        frames += drawn;
        if on_at.is_some_and(|on| since >= on + Duration::from_millis(500)) && off_at.is_none() {
            dimmest = dimmest.min(name_light(&screen));
        }
        assert!(since < Duration::from_secs(10), "it never opened");
    }
    let on = on_at.expect("no waiting light during a long warm-up");
    assert!(on >= Duration::from_secs(1) && on < Duration::from_millis(1600), "the light came {} ms after the first step", on.as_millis());
    // dimmed: the name at 60 % outside the band
    assert!(dimmest * 10 < full * 9, "the name did not dim under the light: {dimmest} of {full}");
    eprintln!("long warm-up: light on at {} ms, off at {} ms; name brightness {dimmest} of {full} while it ran", on.as_millis(), off_at.unwrap().as_millis());
}

/// A long next event, as a calendar gives it.
const LONG_EVENT: &str = "Last days to hand in the photos for the yearbook [Family]";
/// A next event wider than the screen.
const ENDLESS_EVENT: &str = "Last days to hand in the photos for the yearbook, the class list and the signed forms for the trip [Family]";
/// The longest date the panel writes (the longest weekday and month).
const LONG_DATE: &str = "Wednesday, 30 September";
/// A short date.
const SHORT_DATE: &str = "Sunday, 8 May";
/// The next event's icon.
const NEXT_ICON: &str = "\u{F00ED}";
/// The faces with the date · weather line and the next event line centred under the clock.
const CENTRED_FACES: [i32; 7] = [1, 2, 4, 7, 8, 9, 10];

/// A text element on the screen: its edges in the window, its font size and the width its whole text needs.
#[derive(Clone, Copy, Debug)]
struct Span {
    from: f32,
    to: f32,
    size: f32,
    needs: f32,
}

impl Span {
    fn mid(&self) -> f32 {
        (self.from + self.to) / 2.0
    }

    /// Shown whole, not cut short with "…" (the layout rounds the width it needs up to a whole pixel).
    fn whole(&self) -> bool {
        self.to - self.from >= self.needs - 1.0
    }
}

/// The wandering clock's box (260 px): its lines are at most as wide, centred on it.
const WANDER_BOX: f32 = 260.0;

/// The wandering clock as the screen shows it: the clock's middle (its colon's, at 12:34), its digits from the first to
/// the last, and its lines from edge to edge: the next event from its icon, the date · weather line from the date to
/// the temperature.
#[derive(Clone, Copy, Debug)]
struct Wander {
    clock: f32,
    digits: (f32, f32),
    next: (f32, f32),
    next_whole: bool,
    info: (f32, f32),
    info_whole: bool,
    weather_whole: bool,
}

impl Wander {
    /// Each line at most as wide as the clock's box, centred on the clock and on the screen; whole when it is not wider
    /// than the box (at its own width), else as wide as the box and cut (on the date · weather line only the date; the
    /// weather stays whole).
    fn check(&self, what: &str, next_needs: f32, info_needs: f32) {
        for (line, (from, to), whole, needs) in [("next event", self.next, self.next_whole, next_needs), ("date and weather", self.info, self.info_whole, info_needs)] {
            let w = to - from;
            assert!(from >= -0.5 && to <= 480.5, "{what}: the {line} line runs from {from} to {to}");
            assert!(((from + to) / 2.0 - self.clock).abs() < 1.5, "{what}: the {line} line is not centred on the clock: {self:?}");
            if needs <= WANDER_BOX {
                assert!(whole && (w - needs).abs() < 1.5, "{what}: the {line} line ({needs} px) is not whole at its width: {self:?}");
            } else {
                assert!(!whole && (w - WANDER_BOX).abs() < 1.0, "{what}: the {line} line ({needs} px) is not cut at the clock's box: {self:?}");
            }
        }
        assert!(self.weather_whole, "{what}: the weather is cut: {self:?}");
    }
}

impl Screen {
    /// The screensaver face `style` (wandering at 20 px/s) with the clock at 12:34, `date`, the weather (12°) and `next`,
    /// all of them shown.
    fn saver_with(&self, style: i32, date: &str, next: &str) {
        let weather = WeatherData {
            icon: "\u{F0599}".into(),
            temperature: "12°".into(),
            condition: "Sunny".into(),
            high_low: "H 15° · L 7°".into(),
            ..Default::default()
        };
        let (mut clock, _) = crate::pages::clock_data(&weather, next, &Default::default(), 1.0);
        clock.hh = "12".into();
        clock.th = "12".into();
        clock.mm = "34".into();
        clock.ampm = "".into();
        clock.date = date.into();
        self.ui.set_clock(clock);
        self.ui.set_saver_style(style);
        self.ui.set_saver_speed(20.0);
        self.ui.set_saver_seconds(false);
        self.ui.set_saver_next(true);
        self.ui.set_saver_date(true);
        self.ui.set_saver_weather(true);
        self.ui.set_screensaver_on(true);
    }

    /// Another next event, the rest of the clock's data as it is.
    fn next_event(&self, next: &str) {
        let mut clock = self.ui.get_clock();
        clock.next = next.into();
        self.ui.set_clock(clock);
    }

    /// Every text element on the screen showing `text` (none inside an element switched invisible).
    fn text_spans(&self, text: &str) -> Vec<Span> {
        use i_slint_core::items::{Clip, ComplexText, Item, SimpleText};
        use i_slint_core::layout::Orientation;
        use i_slint_core::window::{WindowAdapterRc, WindowInner};
        fn walk(item: ItemRc, text: &str, adapter: &WindowAdapterRc, out: &mut Vec<Span>) {
            if item.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().is_visibility_clip() && c.as_pin_ref().clip()) {
                return;
            }
            let shown = item
                .downcast::<SimpleText>()
                .map(|t| {
                    let t = t.as_pin_ref();
                    (t.text(), t.font_size().get(), t.layout_info(Orientation::Horizontal, -1.0, adapter, &item).preferred)
                })
                .or_else(|| {
                    item.downcast::<ComplexText>().map(|t| {
                        let t = t.as_pin_ref();
                        (t.text(), t.font_size().get(), t.layout_info(Orientation::Horizontal, -1.0, adapter, &item).preferred)
                    })
                });
            if let Some((shown, size, needs)) = shown {
                if shown.as_str() == text {
                    let g = item.geometry();
                    let at = item.map_to_window(g.origin);
                    out.push(Span { from: at.x, to: at.x + g.width(), size, needs });
                }
            }
            let mut child = item.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                walk(c, text, adapter, out);
            }
        }
        let window = WindowInner::from_pub(self.ui.window());
        let adapter = window.window_adapter();
        let mut out = Vec::new();
        walk(ItemRc::new_root(window.component()), text, &adapter, &mut out);
        out
    }

    /// The one element on the screen showing `text`.
    fn span(&self, text: &str) -> Span {
        let spans = self.text_spans(text);
        assert_eq!(spans.len(), 1, "{text}: {spans:?}");
        spans[0]
    }

    /// The wandering clock with `next` and `date` (see `saver_with`).
    fn wander(&self, next: &str, date: &str) -> Wander {
        let colons: Vec<Span> = self.text_spans(":").into_iter().filter(|s| s.size == 84.0).collect();
        assert_eq!(colons.len(), 1, "the wandering clock's colon: {colons:?}");
        let digit = |d: &str| self.text_spans(d).into_iter().filter(|s| s.size == 84.0).fold((f32::MAX, f32::MIN), |(a, b), s| (a.min(s.from), b.max(s.to)));
        let (icon, event) = (self.span(NEXT_ICON), self.span(next));
        let (date, temperature) = (self.span(date), self.span("12°"));
        Wander {
            clock: colons[0].mid(),
            digits: (digit("1").0, digit("4").1),
            next: (icon.from, event.to),
            next_whole: event.whole(),
            info: (date.from, temperature.to),
            info_whole: date.whole(),
            weather_whole: temperature.whole(),
        }
    }

    /// The widths the whole lines of the wandering clock need: the next event (its icon, the gap and the text) and the
    /// date · weather line.
    fn wander_needs(&self, next: &str, date: &str) -> (f32, f32) {
        let (icon, event) = (self.span(NEXT_ICON), self.span(next));
        let (date, temperature) = (self.span(date), self.span("12°"));
        (event.from - icon.from + event.needs, temperature.to - date.to + date.needs)
    }
}

/// The next event's line stays on the screen in every screensaver face, also a long one: whole and centred under the
/// clock on the faces with the lines under it (12 px from the edges at most); on the wandering clock, wherever it is,
/// centred on it and at most as wide as its box, a longer one cut there (the date and weather line too).
#[test]
fn the_next_event_line_stays_on_the_screen() {
    let mut screen = Screen::new();
    for style in 0..=10 {
        screen.saver_with(style, LONG_DATE, LONG_EVENT);
        // the wandering clock: across the screen and back
        for _ in 0..if style == 6 { 60 } else { 1 } {
            screen.run(Duration::from_millis(400));
            let (icon, event) = (screen.span(NEXT_ICON), screen.span(LONG_EVENT));
            let right = if style == 6 { 480.5 } else { 468.5 };
            assert!(icon.from >= -0.5 && event.to <= right, "face {style}: the line runs from {} to {}", icon.from, event.to);
            if CENTRED_FACES.contains(&style) {
                assert!(event.whole(), "face {style}: the line is cut: {event:?}");
                let mid = (icon.from + event.to) / 2.0;
                assert!((mid - 240.0).abs() < 1.0, "face {style}: the line's middle is at {mid}");
            }
            if style == 6 {
                let (next_needs, info_needs) = screen.wander_needs(LONG_EVENT, LONG_DATE);
                assert!(next_needs > WANDER_BOX, "the long event fits the clock's box: {next_needs}");
                screen.wander(LONG_EVENT, LONG_DATE).check("long event", next_needs, info_needs);
            }
        }
    }
}

/// The wandering clock turns where its box meets the screen's edge, whatever its lines: they are never wider than the
/// box (a shorter one at its own width, a longer one cut at the box's width, the date before the weather), so the clock
/// wanders the whole way. The box reaches about 20 px past the digits on each side.
#[test]
fn the_wandering_clock_turns_where_its_box_meets_the_edge() {
    let mut screen = Screen::new();
    // short lines; a next event a bit wider than the clock; a long one; one wider than the screen; a date line wider
    // than the clock's box
    for (next, date) in [
        ("Dentist", SHORT_DATE),
        ("Dentist check-up for both of the children [Family]", SHORT_DATE),
        (LONG_EVENT, LONG_DATE),
        (ENDLESS_EVENT, SHORT_DATE),
        ("Dentist", "Wednesday, 30 September, week 40 of 52"),
    ] {
        screen.saver_with(6, date, next);
        screen.run(Duration::from_millis(400));
        let (next_needs, info_needs) = screen.wander_needs(next, date);
        // over its whole way and back (220 px each way at 20 px/s)
        let (mut left, mut right) = (f32::MAX, f32::MIN);
        for _ in 0..500 {
            screen.run(Duration::from_millis(50));
            let w = screen.wander(next, date);
            w.check(&format!("{next} / {date}"), next_needs, info_needs);
            left = left.min(w.clock);
            right = right.max(w.clock);
        }
        let w = screen.wander(next, date);
        let (past, off) = ((WANDER_BOX - (w.digits.1 - w.digits.0)) / 2.0, (w.digits.0 + w.digits.1) / 2.0 - w.clock);
        eprintln!("{next} / {date}: lines {next_needs} / {info_needs} px; the clock's middle went from {left} to {right}; the box reaches {past} px past the digits");
        assert!((left - WANDER_BOX / 2.0).abs() < 1.5 && (right - (480.0 - WANDER_BOX / 2.0)).abs() < 1.5, "{next} / {date}: from {left} to {right}");
        assert!(past > 16.0 && past < 28.0 && off.abs() < 6.0, "{next} / {date}: the digits {:?} in the box around {}", w.digits, w.clock);
    }
}

/// A next event of another width never moves the wandering clock (its block stays its box): it goes on as it went,
/// without a jump, near an edge too, its lines centred on it.
#[test]
fn a_line_of_another_width_leaves_the_wandering_clock_on_its_way() {
    let mut screen = Screen::new();
    screen.saver_with(6, SHORT_DATE, "Dentist");
    screen.run(Duration::from_millis(400));
    // on the right, moving right (the clock's box reaches 480 at 350)
    let mut last = screen.wander("Dentist", SHORT_DATE).clock;
    for _ in 0..2000 {
        screen.run(REFRESH);
        let now = screen.wander("Dentist", SHORT_DATE).clock;
        let going_right = now > last;
        last = now;
        if now > 335.0 && going_right {
            break;
        }
    }
    assert!(last > 335.0, "the clock never came to the right: {last}");
    for next in [LONG_EVENT, ENDLESS_EVENT, "Dentist"] {
        screen.next_event(next);
        for frame in 0..30 {
            screen.run(REFRESH);
            let w = screen.wander(next, SHORT_DATE);
            // (1/3 px a refresh at 20 px/s; two steps when a refresh drew nothing)
            assert!((w.clock - last).abs() < 1.0, "{next}, frame {frame}: the clock moved from {last} to {}", w.clock);
            assert!(((w.next.0 + w.next.1) / 2.0 - w.clock).abs() < 1.5 && w.next.0 >= -0.5 && w.next.1 <= 480.5, "{next}, frame {frame}: the line {w:?}");
            last = w.clock;
        }
    }
}

/// The GPU renderer's cache of tinted copies (vendor/i-slint-renderer-skia), compiled here for its tests.
#[path = "../vendor/i-slint-renderer-skia/panelos_tint.rs"]
mod panelos_tint;

/// Tinted pictures (`colorize`) on the GPU: the Skia renderer makes an image element's picture again whenever a
/// property it reads (source, fit, colour) is marked changed, and a tinted one used to be a new copy each time. The
/// Skia renderer does not run on the PC, so a probe walks the window as it does (i-slint-core's own traversal, with its
/// clips, opacity groups and cached layers) at every frame drawn, keeps its per-element picture cache and its cache of
/// tinted copies (`panelos_tint.rs`, the very code the GPU build uses) and counts: `remade` the pictures made again with
/// a colour (upstream's renderer makes a new tinted copy for each), `made` the copies made.
mod tints {
    use super::*;
    use super::panelos_tint::{TintCache, TintSource, MAX_BYTES, MAX_ENTRIES};
    use i_slint_core::graphics::euclid::{Point2D, Size2D};
    use i_slint_core::graphics::{ImageCacheKey, ImageInner};
    use i_slint_core::item_rendering::{
        render_component_items, render_item_children, render_layer, CachedRenderingData, ItemCache, ItemRenderer, LayerRenderer,
        RenderBorderRectangle, RenderImage, RenderRectangle, RenderText,
    };
    use i_slint_core::items::{BoxShadow, Layer, Opacity, Path, RenderingResult, TextInput};
    use i_slint_core::lengths::{LogicalBorderRadius, LogicalPoint, LogicalRect, LogicalSize, LogicalVector, PhysicalPx, ScaleFactor};
    use i_slint_core::window::WindowInner;
    use i_slint_core::Brush;
    use std::pin::Pin;

    /// What the renderer keeps from frame to frame, and the counts.
    #[derive(Default)]
    pub(super) struct TintCounts {
        images: ItemCache<()>,
        layers: ItemCache<Option<(Point2D<f32, PhysicalPx>, ())>>,
        copies: TintCache<Pic, ()>,
        remade: Cell<u32>,
        made: Cell<u32>,
    }

    impl TintCounts {
        /// The counts since the last call.
        fn take(&self) -> (u32, u32) {
            (self.remade.take(), self.made.take())
        }
    }

    /// A picture as the renderer finds it again: one with an image cache key is the same Skia image while the cache
    /// holds it; one without (made from pixels, an SVG) is a new Skia image each time.
    #[derive(Clone)]
    struct Pic(Option<ImageCacheKey>);

    impl TintSource for Pic {
        fn same(&self, other: &Self) -> bool {
            self.0.is_some() && self.0 == other.0
        }
    }

    #[derive(Clone, Copy)]
    struct State {
        /// Where the item's origin is on the target.
        offset: LogicalVector,
        /// The clip on the target.
        clip: LogicalRect,
        alpha: f32,
        /// Under a rotation or a scale (nothing is taken as clipped there).
        free: bool,
    }

    struct Probe<'a> {
        counts: &'a TintCounts,
        window: &'a WindowInner,
        state: State,
        stack: Vec<State>,
    }

    /// One frame of the renderer over the window.
    pub(super) fn count(ui: &AppWindow, counts: &TintCounts) {
        let window = WindowInner::from_pub(ui.window());
        let screen = LogicalRect::from_size(LogicalSize::new(480.0, 480.0));
        let state = State { offset: LogicalVector::zero(), clip: screen, alpha: 1.0, free: false };
        let mut probe = Probe { counts, window, state, stack: Vec::new() };
        render_component_items(&window.component(), &mut probe, LogicalPoint::default(), &window.window_adapter());
    }

    impl<'a> ItemRenderer for Probe<'a> {
        fn draw_rectangle(&mut self, _: Pin<&dyn RenderRectangle>, _: &ItemRc, _: LogicalSize, _: &CachedRenderingData) {}
        fn draw_border_rectangle(&mut self, _: Pin<&dyn RenderBorderRectangle>, _: &ItemRc, _: LogicalSize, _: &CachedRenderingData) {}
        fn draw_window_background(&mut self, _: Pin<&dyn RenderRectangle>, _: &ItemRc, _: LogicalSize, _: &CachedRenderingData) {}
        /// As the Skia renderer's `draw_image_impl`: the element's picture is made again only when what it read changed.
        fn draw_image(&mut self, image: Pin<&dyn RenderImage>, item: &ItemRc, size: LogicalSize, _: &CachedRenderingData) {
            if size.is_empty() {
                return;
            }
            let counts = self.counts;
            counts.images.get_or_update_cache_entry(item, || {
                let source = image.source();
                let _ = image.image_fit();
                let inner: &ImageInner = (&source).into();
                if matches!(inner, ImageInner::None) {
                    return;
                }
                let brush = image.colorize();
                if brush.is_transparent() {
                    return;
                }
                counts.remade.set(counts.remade.get() + 1);
                let px = source.size();
                let bytes = 2 * 4 * px.width as usize * px.height as usize;
                counts.copies.get_or_make(&Pic(ImageCacheKey::new(inner)), &brush, 1.0, 0, bytes, || {
                    counts.made.set(counts.made.get() + 1);
                    Some(())
                });
            });
        }
        fn draw_text(&mut self, _: Pin<&dyn RenderText>, _: &ItemRc, _: LogicalSize, _: &CachedRenderingData) {}
        fn draw_text_input(&mut self, _: Pin<&TextInput>, _: &ItemRc, _: LogicalSize) {}
        fn draw_path(&mut self, _: Pin<&Path>, _: &ItemRc, _: LogicalSize) {}
        fn draw_box_shadow(&mut self, _: Pin<&BoxShadow>, _: &ItemRc, _: LogicalSize) {}
        /// As the Skia renderer: a faded group of several children is drawn whole (into a layer), then faded.
        fn visit_opacity(&mut self, opacity: Pin<&Opacity>, item: &ItemRc, _: LogicalSize) -> RenderingResult {
            if Opacity::need_layer(item, opacity.opacity()) {
                self.stack.push(self.state);
                self.state.alpha = 1.0;
                let adapter = self.window.window_adapter();
                render_item_children(self, item.item_tree(), item.index() as isize, &adapter);
                self.state = self.stack.pop().unwrap();
                RenderingResult::ContinueRenderingWithoutChildren
            } else {
                self.apply_opacity(opacity.opacity());
                RenderingResult::ContinueRenderingChildren
            }
        }
        /// As the Skia renderer: a cached layer draws its children again only when what they read changed.
        fn visit_layer(&mut self, layer: Pin<&Layer>, item: &ItemRc, _: LogicalSize) -> RenderingResult {
            if layer.cache_rendering_hint() && !layer.wraps_backdrop_blur() {
                render_layer(self, item);
                RenderingResult::ContinueRenderingWithoutChildren
            } else {
                self.counts.layers.release(item);
                RenderingResult::ContinueRenderingChildren
            }
        }
        fn combine_clip(&mut self, rect: LogicalRect, _: LogicalBorderRadius) -> bool {
            if self.state.free {
                return true;
            }
            self.state.clip = self.state.clip.intersection(&rect.translate(self.state.offset)).unwrap_or_default();
            !self.state.clip.is_empty()
        }
        fn get_current_clip(&self) -> LogicalRect {
            if self.state.free {
                return LogicalRect::new(LogicalPoint::new(-1e6, -1e6), LogicalSize::new(2e6, 2e6));
            }
            self.state.clip.translate(-self.state.offset)
        }
        fn translate(&mut self, distance: LogicalVector) {
            self.state.offset += distance;
        }
        fn rotate(&mut self, _: f32) {
            self.state.free = true;
        }
        fn scale(&mut self, _: f32, _: f32) {
            self.state.free = true;
        }
        fn apply_opacity(&mut self, opacity: f32) {
            self.state.alpha *= opacity;
        }
        fn global_alpha_transparent(&self) -> bool {
            self.state.alpha == 0.0
        }
        fn save_state(&mut self) {
            self.stack.push(self.state);
        }
        fn restore_state(&mut self) {
            self.state = self.stack.pop().unwrap();
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::new(1.0)
        }
        fn draw_cached_pixmap(&mut self, _: &ItemRc, _: &dyn Fn(&mut dyn FnMut(u32, u32, &[u8]))) {}
        fn draw_string(&mut self, _: &str, _: slint::Color) {}
        fn draw_image_direct(&mut self, _: slint::Image) {}
        fn window(&self) -> &WindowInner {
            self.window
        }
        fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
            None
        }
    }

    impl<'a> LayerRenderer<'a> for Probe<'a> {
        type LayerTarget = ();
        type Image = ();
        fn layer_cache(&self) -> &'a ItemCache<Option<(Point2D<f32, PhysicalPx>, ())>> {
            &self.counts.layers
        }
        fn create_layer_target(&mut self, _: &ItemRc, size: Size2D<f32, PhysicalPx>) -> Option<()> {
            (!size.ceil().is_empty()).then_some(())
        }
        /// As the Skia renderer's sub-renderer: the layer's own target, at full opacity.
        fn render_into_layer(&mut self, _: (), item: &ItemRc, bounds: LogicalRect) {
            self.stack.push(self.state);
            self.state = State { offset: -bounds.origin.to_vector(), clip: LogicalRect::from_size(bounds.size), alpha: 1.0, free: false };
            let adapter = self.window.window_adapter();
            render_item_children(self, item.item_tree(), item.index() as isize, &adapter);
            self.state = self.stack.pop().unwrap();
        }
    }

    impl Screen {
        /// The synthwave home by day in snow: the default widgets and a weather now widget (its living icon), all
        /// in neon letters or all with their rim.
        fn snowy_home(&self, neon: bool) {
            self.home(8);
            let ui = &self.ui;
            let mut weather = ui.get_weather();
            weather.condition = "Snowy".into();
            weather.temperature = "-2°".into();
            ui.set_weather(weather);
            crate::set_wx_frames(ui, "snowy");
            ui.set_home_fl_neon(neon);
            let accent = slint::Color::from_rgb_u8(0xe5, 0x39, 0x35);
            let mut items = crate::pages::home_items(None, accent);
            items.push(HomeItem { kind: 2, col: 0, row: 2, w: 4, h: 1, style: 0, accent, weight: 600, tap: true, neon, opts: 1, card: 0 });
            for it in &mut items {
                it.neon = neon;
            }
            ui.set_home_items(ModelRc::new(VecModel::from(items)));
        }

        /// Pictures made again with a colour and tinted copies made, a second, over `secs` seconds after `settle`; and
        /// the frames a second.
        fn tint_rate(&mut self, settle: u64, secs: u64) -> (f32, f32, f32) {
            let counts = self.tints.get_or_insert_with(Default::default).clone();
            self.run(Duration::from_secs(settle));
            counts.take();
            let frames = self.run(Duration::from_secs(secs));
            let (remade, made) = counts.take();
            let per_s = |n: u32| n as f32 / secs as f32;
            (per_s(remade), per_s(made), per_s(frames))
        }
    }

    /// The synthwave home in snow: the weather now widget's living icon makes its pictures again at every frame (its
    /// frame binding reads the animation clock), and each picture is tinted once per colour, then used again.
    #[test]
    fn the_snowy_weather_icon_tints_each_picture_once() {
        let mut screen = Screen::new();
        for neon in [true, false] {
            screen.snowy_home(neon);
            let (remade, made, fps) = screen.tint_rate(3, 10);
            eprintln!(
                "synthwave home in snow, weather now widget, neon {neon}: {fps:.1} frames/s; pictures made again with a colour \
                 {remade:.1}/s (upstream: each a new tinted copy); tinted copies made {made:.1}/s"
            );
            assert!(remade >= fps, "the icon's pictures are made again at every frame (this test counts nothing): {remade} at {fps} fps");
            assert_eq!(made, 0.0, "neon {neon}");
        }
        // a colour change shows at once (the scene's glow colour, neon letters): a new copy in the next frame, then none
        screen.snowy_home(true);
        let counts = screen.tints.clone().unwrap();
        screen.run(Duration::from_secs(3));
        counts.take();
        screen.ui.set_home_fl_grid(slint::Color::from_rgb_u8(0x22, 0xd3, 0xee));
        screen.run(REFRESH * 2);
        let (remade, made) = counts.take();
        eprintln!("glow colour changed: {remade} pictures made again, {made} tinted copies made in the next two frames");
        assert!(made > 0, "a new colour made no copy");
        let (remade, made, fps) = screen.tint_rate(3, 10);
        eprintln!("after the change: {fps:.1} frames/s; made again {remade:.1}/s; tinted copies made {made:.1}/s");
        assert_eq!(made, 0.0);
        // without the weather now widget nothing is tinted again
        screen.home(8);
        let (remade, made, fps) = screen.tint_rate(3, 10);
        eprintln!("synthwave home without the weather now widget: {fps:.1} frames/s; made again {remade:.1}/s; made {made:.1}/s");
        assert!(made <= remade);
    }

    /// A picture drawn in many frames is tinted once; each new colour (or picture, scale, GPU context) makes a new copy,
    /// and a colour used again is found again while it is kept.
    #[test]
    fn a_tinted_picture_is_made_once_per_colour() {
        #[derive(Clone)]
        struct P(u32);
        impl TintSource for P {
            fn same(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }
        let cache = TintCache::<P, u32>::default();
        let made = Cell::new(0u32);
        let tint = |pic: u32, brush: &Brush, scale: f32, context: usize| {
            cache.get_or_make(&P(pic), brush, scale, context, 1000, || {
                made.set(made.get() + 1);
                Some(made.get())
            })
        };
        let red = Brush::SolidColor(slint::Color::from_argb_u8(255, 229, 57, 53));
        let white = Brush::SolidColor(slint::Color::from_argb_u8(0x73, 255, 255, 255));
        // 600 frames of the same picture and colour: one copy, the same one every time
        for _ in 0..600 {
            assert_eq!(tint(1, &red, 1.0, 7), Some(1));
        }
        assert_eq!(made.get(), 1);
        // another colour (alpha included), picture, scale or context: a new copy each
        assert_eq!(tint(1, &white, 1.0, 7), Some(2));
        assert_eq!(tint(1, &Brush::SolidColor(slint::Color::from_argb_u8(254, 229, 57, 53)), 1.0, 7), Some(3));
        assert_eq!(tint(2, &red, 1.0, 7), Some(4));
        assert_eq!(tint(1, &red, 2.0, 7), Some(5));
        assert_eq!(tint(1, &red, 1.0, 0), Some(6));
        // the colours used before are found again
        assert_eq!(tint(1, &red, 1.0, 7), Some(1));
        assert_eq!(tint(1, &white, 1.0, 7), Some(2));
        assert_eq!(made.get(), 6);
        // a gradient is a brush like a colour: equal stops find the copy, other stops make one
        let gradient = |end: slint::Color| {
            Brush::LinearGradient(i_slint_core::graphics::LinearGradientBrush::new(
                90.0,
                [
                    i_slint_core::graphics::GradientStop { color: slint::Color::from_rgb_u8(0, 0, 0), position: 0.0 },
                    i_slint_core::graphics::GradientStop { color: end, position: 1.0 },
                ],
            ))
        };
        assert_eq!(tint(1, &gradient(slint::Color::from_rgb_u8(255, 0, 0)), 1.0, 7), Some(7));
        assert_eq!(tint(1, &gradient(slint::Color::from_rgb_u8(255, 0, 0)), 1.0, 7), Some(7));
        assert_eq!(tint(1, &gradient(slint::Color::from_rgb_u8(0, 255, 0)), 1.0, 7), Some(8));
        // a copy that could not be made is not kept
        assert_eq!(cache.get_or_make(&P(3), &red, 1.0, 7, 1000, || None), None);
        assert_eq!(cache.kept().0, 8);
        cache.clear();
        assert_eq!(cache.kept(), (0, 0));
        assert_eq!(tint(1, &red, 1.0, 7), Some(9));
    }

    /// The cache keeps at most MAX_ENTRIES copies and MAX_BYTES; the least recently used go first, and a copy bigger
    /// than the whole budget is made each time.
    #[test]
    fn the_tint_cache_stays_within_its_limits() {
        #[derive(Clone)]
        struct P(u32);
        impl TintSource for P {
            fn same(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }
        let red = Brush::SolidColor(slint::Color::from_rgb_u8(229, 57, 53));
        let cache = TintCache::<P, u32>::default();
        let made = Cell::new(0u32);
        let tint = |pic: u32, bytes: usize| {
            cache.get_or_make(&P(pic), &red, 1.0, 0, bytes, || {
                made.set(made.get() + 1);
                Some(pic)
            })
        };
        // small copies: never more than MAX_ENTRIES
        for pic in 0..200 {
            tint(pic, 2 * 4 * 64 * 64);
            // a picture drawn all along stays
            tint(1000, 2 * 4 * 64 * 64);
            assert!(cache.kept().0 <= MAX_ENTRIES, "{:?}", cache.kept());
        }
        assert_eq!(cache.kept().0, MAX_ENTRIES);
        let before = made.get();
        tint(1000, 2 * 4 * 64 * 64);
        tint(199, 2 * 4 * 64 * 64);
        assert_eq!(made.get(), before, "the most recently used were dropped");
        tint(0, 2 * 4 * 64 * 64);
        assert_eq!(made.get(), before + 1, "the least recently used was kept");
        // big copies: never more than MAX_BYTES
        cache.clear();
        let big = 2 * 4 * 300 * 300;
        for pic in 0..50 {
            tint(pic, big);
            let (n, bytes) = cache.kept();
            assert!(bytes <= MAX_BYTES && n * big == bytes, "{n} copies, {bytes} bytes");
        }
        assert_eq!(cache.kept().0, MAX_BYTES / big);
        // bigger than the whole budget: made every time, nothing dropped for it
        let kept = cache.kept();
        let before = made.get();
        for _ in 0..3 {
            assert_eq!(tint(5000, MAX_BYTES + 1), Some(5000));
        }
        assert_eq!(made.get(), before + 3);
        assert_eq!(cache.kept(), kept);
    }
}
