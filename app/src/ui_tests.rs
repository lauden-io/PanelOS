//! The compiled UI driven as a finger would drive it: the software renderer, a window of the panel's size and a clock
//! of the test's own (timers and animations run only when the test moves it on).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc, Rgb8Pixel, VecModel};

use crate::{AppWindow, WifiNet};

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.with(|n| n.get())
    }
}

/// The app's window on a 480 × 480 software window, past the boot splash, paired.
fn start() -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform { window: window.clone() })).expect("one platform per test thread");
    let ui = AppWindow::new().expect("app window");
    ui.window().set_size(slint::PhysicalSize::new(480, 480));
    ui.set_intro_visible(false);
    ui.set_paired(true);
    run(50);
    (ui, window)
}

/// Moves the clock on by `ms` in frames of 16 ms, running the timers and animations due.
fn run(ms: u64) {
    let mut left = ms;
    while left > 0 {
        let step = left.min(16);
        NOW.with(|n| n.set(n.get() + Duration::from_millis(step)));
        slint::platform::update_timers_and_animations();
        left -= step;
    }
}

fn finger(ui: &AppWindow, event: WindowEvent) {
    ui.window().dispatch_event(event);
    slint::platform::update_timers_and_animations();
}

fn down(ui: &AppWindow, x: f32, y: f32) {
    finger(ui, WindowEvent::PointerPressed { position: LogicalPosition::new(x, y), button: PointerEventButton::Left });
}

fn slide(ui: &AppWindow, x: f32, y: f32) {
    finger(ui, WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
}

/// The finger lifts as the panel's touch screen reports it: a release, then the pointer leaves.
fn up(ui: &AppWindow, x: f32, y: f32) {
    finger(ui, WindowEvent::PointerReleased { position: LogicalPosition::new(x, y), button: PointerEventButton::Left });
    finger(ui, WindowEvent::PointerExited);
}

/// The frame as the screen would show it now (RGB rows of 480 pixels).
fn frame(window: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    let mut buffer = vec![Rgb8Pixel::default(); 480 * 480];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, 480);
    });
    buffer
}

/// With PANELOS_UI_SHOTS set to a folder: the frame as a PNG there (for a look at what a test saw).
fn keep(buffer: &[Rgb8Pixel], name: &str) {
    let Some(dir) = std::env::var_os("PANELOS_UI_SHOTS") else { return };
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    let Ok(file) = std::fs::File::create(&path) else { return };
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 480, 480);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    if let Ok(mut writer) = encoder.write_header() {
        let _ = writer.write_image_data(&data);
    }
}

// ---------------------------------------------------------------- the full keyboard (Wi-Fi password screen)

// The keyboard sits 16 px in from both sides at y 224; a row's ten keys share 448 px with 5 px between them.
const KEY_W: f32 = (448.0 - 9.0 * 5.0) / 10.0;
const ROW1_Y: f32 = 224.0 + 22.0;
fn row1_key_x(i: usize) -> f32 {
    16.0 + i as f32 * (KEY_W + 5.0) + KEY_W / 2.0
}
// Holding "e" (third key) shows é ë è ê above it: 42 px cells from x 16 + 22.75 + 4, the row's middle at y 193.
fn e_option_x(i: usize) -> f32 {
    16.0 + 22.75 + 4.0 + 42.0 * i as f32 + 21.0
}
const OPTION_Y: f32 = 193.0;

fn password_screen() -> (AppWindow, Rc<RefCell<Vec<String>>>) {
    let (ui, _window) = start();
    ui.set_wifi_ssid("Test".into());
    ui.set_wifi_password_open(true);
    let typed = Rc::new(RefCell::new(Vec::new()));
    let sink = typed.clone();
    ui.on_wifi_password_key(move |k| sink.borrow_mut().push(k.to_string()));
    run(50);
    (ui, typed)
}

fn take(typed: &RefCell<Vec<String>>) -> Vec<String> {
    std::mem::take(&mut *typed.borrow_mut())
}

#[test]
fn a_tap_on_a_letter_types_it() {
    let (ui, typed) = password_screen();
    let x = row1_key_x(2);
    down(&ui, x, ROW1_Y);
    run(100);
    up(&ui, x, ROW1_Y);
    assert_eq!(take(&typed), ["e"]);
}

#[test]
fn a_long_press_let_go_on_the_key_types_the_plain_letter_once() {
    let (ui, typed) = password_screen();
    let x = row1_key_x(2);
    down(&ui, x, ROW1_Y);
    run(600);
    // the finger trembles a little on the key
    slide(&ui, x + 2.0, ROW1_Y + 3.0);
    run(100);
    up(&ui, x + 2.0, ROW1_Y + 3.0);
    assert_eq!(take(&typed), ["e"]);
    // the next tap types as usual
    down(&ui, x, ROW1_Y);
    run(80);
    up(&ui, x, ROW1_Y);
    assert_eq!(take(&typed), ["e"]);
}

#[test]
fn a_long_press_types_only_the_accented_form_picked() {
    let (ui, typed) = password_screen();
    let x = row1_key_x(2);
    down(&ui, x, ROW1_Y);
    run(600);
    slide(&ui, x, ROW1_Y - 30.0);
    slide(&ui, e_option_x(3), OPTION_Y);
    run(100);
    up(&ui, e_option_x(3), OPTION_Y);
    assert_eq!(take(&typed), ["ê"]);
    // the first form, at the popup's left end
    down(&ui, x, ROW1_Y);
    run(600);
    slide(&ui, e_option_x(0), OPTION_Y);
    up(&ui, e_option_x(0), OPTION_Y);
    assert_eq!(take(&typed), ["é"]);
}

#[test]
fn back_on_the_key_after_the_popup_types_the_plain_letter() {
    let (ui, typed) = password_screen();
    let x = row1_key_x(2);
    down(&ui, x, ROW1_Y);
    run(600);
    slide(&ui, e_option_x(2), OPTION_Y);
    slide(&ui, x, ROW1_Y);
    up(&ui, x, ROW1_Y);
    assert_eq!(take(&typed), ["e"]);
}

#[test]
fn a_long_press_taken_away_types_nothing() {
    let (ui, typed) = password_screen();
    let x = row1_key_x(2);
    down(&ui, x, ROW1_Y);
    run(600);
    slide(&ui, e_option_x(1), OPTION_Y);
    // a second finger comes: the pointer leaves without a release
    finger(&ui, WindowEvent::PointerExited);
    run(50);
    assert!(take(&typed).is_empty());
    down(&ui, row1_key_x(0), ROW1_Y);
    up(&ui, row1_key_x(0), ROW1_Y);
    assert_eq!(take(&typed), ["q"]);
}

// ---------------------------------------------------------------- the Wi-Fi list

fn networks(n: usize) -> ModelRc<WifiNet> {
    let list: Vec<WifiNet> =
        (0..n).map(|i| WifiNet { ssid: format!("Network {i}").into(), strength: 4 - (i % 4) as i32, secure: true, saved: false }).collect();
    ModelRc::new(VecModel::from(list))
}

/// The header's logo at the top left (x 16 … 56 under the 16 px padding; the list box starts below y 60).
fn logo_rows(buffer: &[Rgb8Pixel]) -> Vec<Rgb8Pixel> {
    (0..60).flat_map(|y| (16..56).map(move |x| buffer[y * 480 + x])).collect()
}

#[test]
fn the_wifi_header_is_in_its_place_while_the_first_scan_runs() {
    let (ui, window) = start();
    ui.set_wifi_setup(true);
    ui.set_wifi_scanning(true);
    ui.set_wifi_networks(networks(0));
    run(50);
    let scanning = frame(&window);
    keep(&scanning, "wifi-scanning");
    ui.set_wifi_scanning(false);
    ui.set_wifi_networks(networks(12));
    run(50);
    let listed = frame(&window);
    keep(&listed, "wifi-listed");
    assert!(ui.get_wifi_networks().row_count() == 12);
    assert!(logo_rows(&scanning) == logo_rows(&listed), "the header moved when the list came");
    // a short list keeps it there too
    ui.set_wifi_networks(networks(2));
    run(50);
    assert!(logo_rows(&frame(&window)) == logo_rows(&listed), "the header moved with a short list");
}

// ---------------------------------------------------------------- synthwave timers

fn timer(label: &str, left: f32, total: f32) -> crate::TimerItem {
    crate::TimerItem { label: label.into(), remaining: left, total, running: true, tint: slint::Color::from_rgb_u8(255, 255, 255) }
}

fn timers_inst(list: Vec<crate::TimerItem>) -> ModelRc<crate::TimersInst> {
    ModelRc::new(VecModel::from(vec![crate::TimersInst {
        ready: true,
        list: ModelRc::new(VecModel::from(list)),
        mode: 1,
        colourful: true,
        alarm_on: true,
        timer_on: true,
        watch_on: true,
        ..Default::default()
    }]))
}

/// Pixels of the second synthwave ring's colour (the first scene's yellow) in the second ring's place.
fn yellow_in_place(buffer: &[Rgb8Pixel]) -> usize {
    let is = |p: &Rgb8Pixel| p.r > 150 && p.g > 120 && p.b < 110 && (p.r as i32 - p.g as i32).abs() < 90;
    (100..330).flat_map(|y| (250..480).map(move |x| (x, y))).filter(|&(x, y)| is(&buffer[y * 480 + x])).count()
}

#[test]
fn a_full_synthwave_ring_stays_in_its_place() {
    let (ui, window) = start();
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("timers", 3)])));
    ui.set_page(0);
    // two timers, the second one a second in: its ring nearly full
    ui.set_timers_inst(timers_inst(vec![timer("Timer", 1789.0, 1800.0), timer("Timer", 899.0, 900.0)]));
    // (the page is made when it is first drawn; its entrance runs for a second from then)
    frame(&window);
    run(2000);
    let nearly = frame(&window);
    keep(&nearly, "ring-nearly-full");
    let reference = yellow_in_place(&nearly);
    assert!(reference > 1000, "no second ring ({reference} pixels)");
    // the same ring full, as a new timer is until its first second has passed (the arc glides there in 1 s)
    let row = ui.get_timers_inst().row_data(0).unwrap();
    row.list.set_row_data(1, timer("Timer", 900.0, 900.0));
    run(1200);
    for i in 0..10 {
        run(40);
        let f = frame(&window);
        keep(&f, &format!("ring-full-{i}"));
        let now = yellow_in_place(&f);
        assert!(now * 10 >= reference * 9, "the full ring is not in its place ({now} of {reference} pixels)");
    }
}

// ---------------------------------------------------------------- the pages a ring visits (#92)

/// The app's state as at the start, without Home Assistant, settings or hardware.
fn test_state() -> crate::UiState {
    let shared = std::sync::Arc::new(crate::ha::Shared::default());
    let (device_notify, _) = std::sync::mpsc::channel::<()>();
    crate::UiState {
        config: None,
        auth: None,
        device: shared.device.clone(),
        shared,
        commands: None,
        settings: crate::settings::Settings::default(),
        states: Default::default(),
        pairing_started: false,
        dashboards: Vec::new(),
        connected: true,
        ever_connected: true,
        offline_since: None,
        offline_text: String::new(),
        screensaver: false,
        saver_auto: false,
        statuses: Vec::new(),
        critical: None,
        alert_strip: false,
        backlight: crate::hw::Backlight::open(),
        light: crate::hw::LightSensor::open(),
        proximity: crate::hw::ProximityWake::default(),
        proximity_test: None,
        brightness: 600.0,
        brightness_target: 600.0,
        lux: None,
        dark: None,
        theme_pending: None,
        device_notify,
        last_reported_lux: None,
        last_report: std::time::Instant::now(),
        soc_temp_avg: None,
        wifi_avg: None,
        web: None,
        web_swipe: None,
        touch_test: false,
        touch_test_step: 0,
        touch_test_manual: false,
        touch_offsets: Vec::new(),
        touch_result: None,
        touch_close_at: None,
        touch_started: None,
        touch_from_settings: false,
        touch_test_down: None,
        web_pull: None,
        web_pulled: None,
        timers: Default::default(),
        timer_seq: 0,
        dismissed_timers: Default::default(),
        laps: Vec::new(),
        lap_at: 0.0,
        ringing: None,
        snooze: None,
        ringing_alarm: None,
        ringing_flag: Default::default(),
        ring_tone: String::new(),
        looping: None,
        music_asked: None,
        mic_muted: Default::default(),
        wake_words: Default::default(),
        player: std::sync::Arc::new(crate::voice::Player::new()),
        voice_hide_at: None,
        panel_config: None,
        linked_at: None,
        held_states: Default::default(),
        forecast_hourly: Vec::new(),
        forecast_daily: Vec::new(),
        wake_phrase: String::new(),
        wake_hint: Default::default(),
        wake_hint_at: None,
        muted_hint: String::new(),
        theme_mode_seen: None,
        arts: Default::default(),
        art_tx: None,
        show_until: None,
        show_held: None,
        show_back: false,
        strip_until: None,
        last_lux_report: std::time::Instant::now(),
        music_hold: None,
        music_skip: None,
        digits: Default::default(),
        prev_digits: Default::default(),
        flip_at: None,
        weather_refreshed: std::time::Instant::now(),
        dev_screens: false,
        dnd: None,
        dev_config: None,
        temp_page: None,
        alarm_edit: None,
        alarm_minute: 0,
        screen_off: false,
        weather_key: String::new(),
        wx_cond: String::new(),
        island_seen: Vec::new(),
        island_urgent: Vec::new(),
        vol_before_mute: 0,
        dev_wx: None,
    }
}

/// The app with these pages (none of them a timers page), on page `at`.
fn pager(kinds: &[&str], at: i32) -> AppWindow {
    let (ui, _window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    let slots: Vec<crate::PageSlot> = kinds.iter().map(|k| crate::pages::plain_slot(k, 0)).collect();
    ui.set_pages(ModelRc::new(VecModel::from(slots)));
    ui.set_page(at);
    run(50);
    ui
}

fn kinds(ui: &AppWindow) -> Vec<String> {
    ui.get_pages().iter().map(|p| p.kind.to_string()).collect()
}

/// A timer rings: the ringing screen is the timers page's (a temporary one here).
fn ring(ui: &AppWindow) {
    crate::with_state(|s| s.ringing = Some(std::time::Instant::now()));
    ui.set_timers_ringing(true);
    crate::visit_page(ui, "timers", crate::visit::Hold::Ring);
    run(100);
}

#[test]
fn after_a_ring_on_a_temporary_page_stop_goes_back_and_the_page_goes() {
    let ui = pager(&["home", "music", "weather"], 1);
    ring(&ui);
    assert_eq!(kinds(&ui), ["home", "music", "timers", "weather"]);
    assert_eq!(ui.get_page(), 2);
    assert!(ui.get_dots_hidden());
    // a menu opened on the ringing page
    ui.set_timers_settings(true);
    crate::stop_ringing(&ui, "tap");
    run(500);
    assert_eq!(ui.get_page(), 1);
    assert_eq!(kinds(&ui), ["home", "music", "weather"]);
    assert!(!ui.get_dots_hidden());
    assert!(!ui.get_timers_settings());
    assert!(crate::with_state(|s| s.temp_page.is_none()));
}

#[test]
fn after_a_ring_from_the_only_page_stop_goes_back_and_the_page_goes() {
    let ui = pager(&["home"], 0);
    ring(&ui);
    assert_eq!(kinds(&ui), ["home", "timers"]);
    assert_eq!(ui.get_page(), 1);
    crate::stop_ringing(&ui, "voice");
    run(500);
    assert_eq!(ui.get_page(), 0);
    assert_eq!(kinds(&ui), ["home"]);
    assert!(!ui.get_dots_hidden());
}

#[test]
fn a_page_swiped_to_during_a_ring_stays_after_stop() {
    let ui = pager(&["home", "music", "weather"], 0);
    ring(&ui);
    assert_eq!(ui.get_page(), 1);
    // a swipe to the weather (its handler: the temporary page goes once off screen)
    ui.set_page(3);
    crate::leave_temporary_page(&ui, 3);
    run(500);
    assert_eq!(kinds(&ui), ["home", "music", "weather"]);
    assert_eq!(ui.get_page(), 2);
    crate::stop_ringing(&ui, "tap");
    run(500);
    assert_eq!(ui.get_page(), 2);
    assert_eq!(kinds(&ui), ["home", "music", "weather"]);
}

#[test]
fn a_temporary_ring_page_the_panel_left_without_a_swipe_goes_at_stop() {
    let ui = pager(&["home", "music"], 1);
    ring(&ui);
    assert_eq!(kinds(&ui), ["home", "music", "timers"]);
    // the panel shows another page without a swipe (no page-changed): the visit counts it as paged
    ui.set_page(0);
    run(50);
    crate::stop_ringing(&ui, "tap");
    run(500);
    assert_eq!(ui.get_page(), 0);
    assert_eq!(kinds(&ui), ["home", "music"]);
    assert!(!ui.get_dots_hidden());
}

#[test]
fn a_settings_change_during_a_ring_keeps_the_last_temporary_page_on_screen() {
    let (ui, _window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    crate::with_state(|s| s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "music" }] })));
    crate::apply_panel_config(&ui);
    ui.set_page(1);
    run(50);
    ring(&ui);
    assert_eq!(kinds(&ui), ["home", "music", "timers"]);
    assert_eq!(ui.get_page(), 2);
    crate::apply_panel_config(&ui);
    run(50);
    assert_eq!(ui.get_page(), 2);
    crate::stop_ringing(&ui, "tap");
    run(500);
    assert_eq!(ui.get_page(), 1);
    assert_eq!(kinds(&ui), ["home", "music"]);
}
