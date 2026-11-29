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
    let ui = crate::new_window().expect("app window");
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
        music_default: false,
        music_seen: None,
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
        show_wait: None,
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

/// Screen off from the quick shade: drawn while the backlight fades out, dark (nothing drawn) once it is off, drawn
/// again at once on waking, before the backlight comes up; the same for the screensaver's Screen off style, until a
/// style that shows a clock is chosen.
#[test]
fn a_screen_is_dark_only_while_its_backlight_is_off() {
    let ui = pager(&["clock"], 0);
    crate::with_state(|s| {
        s.screen_off = true;
        crate::start_screensaver(&ui, s);
        // the half-second tick: the backlight's target is 0, the backlight still on its way down
        s.brightness_target = 0.0;
        s.brightness = 300.0;
        crate::dark::follow(&ui, s);
    });
    assert!(!ui.get_screen_dark(), "dark while the backlight still shows the screen");
    crate::with_state(|s| {
        s.brightness = 0.0;
        crate::dark::follow(&ui, s);
    });
    assert!(ui.get_screen_dark() && crate::dark::on());
    // a touch, an approach, a ring, the voice: drawn again at once (the backlight is still off)
    crate::wake(&ui);
    assert!(!ui.get_screen_dark() && !crate::dark::on());
    assert!(!ui.get_screensaver_on());
    crate::with_state(|s| {
        s.settings.screensaver_style = "black".into();
        crate::start_screensaver(&ui, s);
        crate::dark::follow(&ui, s);
    });
    assert!(ui.get_screen_dark());
    crate::with_state(|s| {
        s.settings.screensaver_style = "clock".into();
        crate::dark::follow(&ui, s);
    });
    assert!(!ui.get_screen_dark() && ui.get_screensaver_on());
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

// ---------------------------------------------------------------- the line under a ring's time

/// The text pack's place of the ring line for each alarm look (0 plain … 4 24-hour dial).
const RING_PLACES: [&str; 5] = ["ring.alarm.plain", "ring.alarm.bell", "ring.alarm.sunrise", "ring.alarm.radio", "ring.alarm.dial"];

/// The app on its one timers page, the alarms in the look `look`.
fn ring_page(look: i32) -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let (ui, window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("timers", 0)])));
    ui.set_page(0);
    set_alarm_look(&ui, look);
    run(50);
    (ui, window)
}

fn set_alarm_look(ui: &AppWindow, look: i32) {
    let row = crate::TimersInst { ready: true, mode: 0, alarm_on: true, timer_on: true, watch_on: true, alarm_look: look, ..Default::default() };
    ui.set_timers_inst(ModelRc::new(VecModel::from(vec![row])));
}

/// An alarm (named `label`, on the panel's list) rings as when its minute comes.
fn ring_an_alarm(ui: &AppWindow, label: &str) {
    let alarm = crate::alarms::Alarm { h: 7, m: 0, label: label.into(), ..Default::default() };
    crate::with_state(|s| {
        s.settings.alarms = vec![alarm.clone()];
        crate::ring_alarm(ui, s, alarm.key(), "07:00".into(), alarm.label.clone(), alarm.ring_tone(), 7.0);
    });
    crate::update_clock(ui);
    run(100);
}

fn ring_a_timer(ui: &AppWindow) {
    crate::with_state(|s| crate::ring_timer(ui, s, "Tea".into(), slint::Color::from_rgb_u8(255, 200, 0)));
    crate::update_clock(ui);
    run(100);
}

fn ring_line(ui: &AppWindow) -> String {
    ui.get_timers_ring_line().to_string()
}

/// The ring goes on for `secs` more: the clock's ticks and the frames in between.
fn rings_on(ui: &AppWindow, secs: u64) {
    crate::with_state(|s| s.ringing = Some(ago(secs)));
    crate::update_clock(ui);
    run(500);
}

/// Rows with the ring line's light writing (#ffffffcc) between x 24 and 456.
fn light_rows(buffer: &[Rgb8Pixel], y0: usize, y1: usize) -> usize {
    (y0..y1).filter(|&y| (24..456).any(|x| buffer[y * 480 + x].r > 190 && buffer[y * 480 + x].g > 190 && buffer[y * 480 + x].b > 190)).count()
}

#[test]
fn a_ring_takes_its_line_from_its_place_and_keeps_it_while_it_rings() {
    let (ui, _window) = ring_page(0);
    // an alarm in each look: a line of its look's place, the same one until it stops
    for (look, place) in RING_PLACES.iter().enumerate() {
        set_alarm_look(&ui, look as i32);
        ring_an_alarm(&ui, "");
        let line = ring_line(&ui);
        assert!(crate::texts::list(place).contains(&line), "look {look}: {line:?} is not a line of {place}");
        for secs in [5, 20, 45] {
            rings_on(&ui, secs);
            assert!(ui.get_timers_ringing());
            assert_eq!(ring_line(&ui), line, "look {look}, {secs} s");
        }
        crate::stop_ringing(&ui, "tap");
        run(500);
    }
    // a timer: a line of the timers' place, kept while its overrun counts
    ring_a_timer(&ui);
    let line = ring_line(&ui);
    assert!(crate::texts::list("ring.timer").contains(&line), "{line:?} is not a line of ring.timer");
    for secs in [3, 30, 59] {
        rings_on(&ui, secs);
        assert_eq!(ring_line(&ui), line, "timer, {secs} s");
    }
    crate::stop_ringing(&ui, "tap");
    run(500);
    // a snoozed alarm rings again with a new line of its place, kept again
    set_alarm_look(&ui, 2);
    ring_an_alarm(&ui, "Work");
    let first = ring_line(&ui);
    crate::ring_more(&ui);
    run(500);
    assert!(!ui.get_timers_ringing());
    crate::with_state(|s| {
        if let Some(sn) = s.snooze.as_mut() {
            sn.at = std::time::Instant::now();
        }
    });
    crate::update_clock(&ui);
    run(100);
    assert!(ui.get_timers_ringing() && ui.get_timers_ring_alarm());
    let again = ring_line(&ui);
    assert!(crate::texts::list("ring.alarm.sunrise").contains(&again), "{again:?} is not a line of ring.alarm.sunrise");
    assert_ne!(again, first, "the snoozed ring showed the line of its first ring again");
    rings_on(&ui, 30);
    assert_eq!(ring_line(&ui), again);
    crate::stop_ringing(&ui, "tap");
}

#[test]
fn a_ring_place_shows_every_line_before_one_comes_again() {
    let (ui, _window) = ring_page(0);
    for (place, alarm) in [("ring.timer", false), ("ring.alarm.plain", true)] {
        let all = crate::texts::list(place);
        let ring = |ui: &AppWindow| {
            if alarm {
                ring_an_alarm(ui, "");
            } else {
                ring_a_timer(ui);
            }
            let line = ring_line(ui);
            crate::stop_ringing(ui, "tap");
            run(100);
            line
        };
        let mut seen = Vec::new();
        for _ in 0..all.len() {
            let line = ring(&ui);
            assert!(!seen.contains(&line), "{place}: {line:?} came again after {} of {} lines", seen.len(), all.len());
            seen.push(line);
        }
        assert!(all.iter().all(|l| seen.contains(l)), "{place}: not every line was shown");
        // used up: the next ring starts over with any of them
        assert!(all.contains(&ring(&ui)), "{place}: no line after it was used up");
    }
}

#[test]
fn without_its_place_a_timer_rings_with_times_up_and_an_alarm_with_no_line() {
    crate::texts::TEST_MISSING.with(|m| {
        m.borrow_mut().extend(RING_PLACES.iter().chain(["ring.timer"].iter()).map(|p| p.to_string()));
    });
    let (ui, window) = ring_page(0);
    ring_a_timer(&ui);
    assert_eq!(ring_line(&ui), "Time's up");
    crate::stop_ringing(&ui, "tap");
    run(500);
    for look in 0..5 {
        set_alarm_look(&ui, look);
        ring_an_alarm(&ui, "");
        assert_eq!(ring_line(&ui), "", "look {look}");
        crate::stop_ringing(&ui, "tap");
        run(500);
    }
    // the plain alarm without a label and without a line: nothing under the time
    set_alarm_look(&ui, 0);
    ring_an_alarm(&ui, "");
    frame(&window);
    run(1500);
    let f = frame(&window);
    keep(&f, "ring-plain-no-line");
    assert_eq!(light_rows(&f, 204, 290), 0, "writing under the time");
    crate::stop_ringing(&ui, "tap");
}

#[test]
fn the_plain_alarm_line_moves_up_into_the_label_place_when_there_is_no_label() {
    let (ui, window) = ring_page(0);
    // no label: the line in the label's place (y 214–240), nothing under it
    ring_an_alarm(&ui, "");
    frame(&window);
    run(1500);
    let f = frame(&window);
    keep(&f, "ring-plain-line-up");
    assert!(light_rows(&f, 216, 238) >= 8, "no line in the label's place");
    assert_eq!(light_rows(&f, 252, 290), 0, "writing under the label's place");
    crate::stop_ringing(&ui, "tap");
    run(500);
    // a label: the line under it (y 250–276)
    ring_an_alarm(&ui, "Work");
    frame(&window);
    run(1500);
    let f = frame(&window);
    keep(&f, "ring-plain-line-label");
    assert!(light_rows(&f, 252, 274) >= 8, "no line under the label");
    crate::stop_ringing(&ui, "tap");
}

#[test]
fn an_alarm_without_a_name_rings_with_its_line_in_every_look() {
    let (ui, _window) = ring_page(0);
    for (look, place) in RING_PLACES.iter().enumerate() {
        set_alarm_look(&ui, look as i32);
        // an alarm without a name at this minute, every day (a one-off would save the settings), rung as the clock's
        // tick rings it (the minute may turn once meanwhile)
        let ring = (0..2).find_map(|_| {
            let t = crate::pages::now();
            let hm = |f: &str| crate::pages::local_format(t, f).parse::<i32>().unwrap_or(0);
            let alarm = crate::alarms::Alarm { h: hm("%H"), m: hm("%M"), days: [true; 7], on: true, ..Default::default() };
            crate::with_state(|s| {
                s.settings.alarms = vec![alarm];
                crate::alarms::due(s)
            })
        });
        let r = ring.expect("the alarm of this minute did not ring");
        assert_eq!(r.label, "", "look {look}");
        crate::with_state(|s| crate::ring_alarm(&ui, s, r.alarm, r.time, r.label, r.tone, r.hour));
        run(100);
        assert_eq!(ui.get_timers_ring_label().as_str(), "");
        assert!(crate::texts::list(place).contains(&ring_line(&ui)), "look {look}: no line of {place}");
        crate::stop_ringing(&ui, "tap");
        run(500);
    }
}

/// The pixel on the 24-hour dial's ring (centre 240, `cy`) at hour `h` (0 at the bottom, 6 on the left), `r` px out.
fn on_dial(buffer: &[Rgb8Pixel], cy: f32, h: f32, r: f32) -> Rgb8Pixel {
    let a = (h / 24.0 * 360.0 + 180.0).to_radians();
    let (x, y) = (240.0 + r * a.sin(), cy - r * a.cos());
    buffer[y.round() as usize * 480 + x.round() as usize]
}

fn near(p: Rgb8Pixel, c: (u8, u8, u8)) -> bool {
    (p.r as i32 - c.0 as i32).abs() <= 3 && (p.g as i32 - c.1 as i32).abs() <= 3 && (p.b as i32 - c.2 as i32).abs() <= 3
}

#[test]
fn the_24_hour_dial_night_lies_on_its_ring_and_fades_in_at_its_ends() {
    // the dark theme's day and night on the ring; the sun 7:00 to 16:30 (the app's defaults)
    const DAY: (u8, u8, u8) = (0x1d, 0x1e, 0x22);
    const NIGHT: (u8, u8, u8) = (0x0e, 0x14, 0x24);
    let (ui, window) = ring_page(4);
    ring_an_alarm(&ui, "");
    frame(&window);
    run(1500);
    let f = frame(&window);
    keep(&f, "ring-dial-night");
    // the whole width of the ring: night at midnight (bottom) and 3 o'clock, day at noon (top)
    for r in [104.0, 112.0, 120.0] {
        for h in [0.0, 3.0] {
            let p = on_dial(&f, 200.0, h, r);
            assert!(near(p, NIGHT), "{h} h, {r} px out: {p:?} is not the night");
        }
        let p = on_dial(&f, 200.0, 12.0, r);
        assert!(near(p, DAY), "noon, {r} px out: {p:?} is not the day");
    }
    // after sunset: day, then between the two, then night half an hour later
    assert!(near(on_dial(&f, 200.0, 16.3, 112.0), DAY));
    let p = on_dial(&f, 200.0, 16.75, 112.0);
    assert!(p.r < DAY.0 - 3 && p.r > NIGHT.0 + 3, "no soft step a quarter of an hour after sunset: {p:?}");
    assert!(near(on_dial(&f, 200.0, 17.2, 112.0), NIGHT));
    crate::stop_ringing(&ui, "tap");
}

// ---------------------------------------------------------------- an alarm with music from Music Assistant

const MUSIC_TONE: &str = "ma:library://playlist/198";

fn music_alarm() -> crate::alarms::Alarm {
    crate::alarms::Alarm { h: 7, m: 0, label: "Wake up".into(), tone: MUSIC_TONE.into(), tone_name: "Morning".into(), ..Default::default() }
}

/// The app linked to Home Assistant (its service calls come out of the receiver), the panel's player known to Music
/// Assistant, the music alarm on the panel's list; with the test's turn at the alarm's quiet start (one for the app).
fn music_alarm_app() -> (AppWindow, std::sync::mpsc::Receiver<crate::ha::Command>, std::sync::MutexGuard<'static, ()>) {
    let turn = crate::media::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::media::end_ramp();
    let ui = pager(&["home"], 0);
    let (tx, rx) = std::sync::mpsc::channel();
    crate::with_state(|s| {
        s.commands = Some(tx);
        s.panel_config = Some(serde_json::json!({
            "pages": [{ "kind": "home" }],
            "media_player": "media_player.panel",
            "ma_player": "media_player.panel_ma",
        }));
        s.settings.alarms = vec![music_alarm()];
    });
    (ui, rx, turn)
}

/// The service calls sent since the last look: ("domain.service", entity, data).
fn service_calls(rx: &std::sync::mpsc::Receiver<crate::ha::Command>) -> Vec<(String, String, serde_json::Value)> {
    rx.try_iter()
        .filter_map(|c| match c {
            crate::ha::Command::CallService { domain, service, entity_id, data } => Some((format!("{domain}.{service}"), entity_id, data)),
            _ => None,
        })
        .collect()
}

fn play_music() -> (String, String, serde_json::Value) {
    ("music_assistant.play_media".into(), "media_player.panel_ma".into(), serde_json::json!({ "media_id": "library://playlist/198", "enqueue": "replace" }))
}

fn stop_music() -> (String, String, serde_json::Value) {
    ("media_player.media_stop".into(), "media_player.panel_ma".into(), serde_json::json!({}))
}

/// The music alarm rings as when its minute comes: the clock's tick rings it inside its state, and the same tick
/// starts its sound.
fn ring_music_alarm(ui: &AppWindow) {
    let alarm = music_alarm();
    crate::with_state(|s| crate::ring_alarm(ui, s, alarm.key(), "07:00".into(), alarm.label.clone(), alarm.ring_tone(), 7.0));
    crate::update_clock(ui);
    run(100);
}

fn ago(secs: u64) -> std::time::Instant {
    std::time::Instant::now().checked_sub(Duration::from_secs(secs)).expect("uptime")
}

/// Music Assistant's music reaches the panel through Sendspin (this test's thread only), or not.
fn sendspin_music(on: bool) {
    crate::sendspin::TEST_FLOWING.with(|f| f.set(Some(on)));
}

fn default_sound_rings() -> bool {
    crate::with_state(|s| s.music_default)
}

/// The alarm's music: what its first audio would get now (15 % before it; none after the ring: the player's own
/// volume and mute again).
fn quiet_start_now() -> Option<f32> {
    crate::media::alarm_gain(false)
}

#[test]
fn an_alarm_with_music_asks_music_assistant_and_stop_ends_the_music() {
    let (ui, rx, _turn) = music_alarm_app();
    ring_music_alarm(&ui);
    assert!(ui.get_timers_ringing() && ui.get_timers_ring_alarm());
    assert_eq!(ui.get_timers_ring_label().as_str(), "Wake up");
    assert_eq!(service_calls(&rx), [play_music()]);
    assert!(crate::with_state(|s| s.looping.as_deref() == Some("ring:ma:library://playlist/198|birds") && s.music_asked.is_some()));
    // the music will start quietly
    assert_eq!(quiet_start_now(), Some(0.15));
    // the next ticks while it rings ask nothing more
    crate::update_clock(&ui);
    assert!(service_calls(&rx).is_empty());
    crate::stop_ringing(&ui, "tap");
    run(500);
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert!(!ui.get_timers_ringing());
    assert!(crate::with_state(|s| s.looping.is_none() && s.music_asked.is_none() && s.ringing.is_none() && !s.music_default));
    // music after the ring plays at the player's own volume
    assert_eq!(quiet_start_now(), None);
}

#[test]
fn a_snoozed_alarm_with_music_ends_the_music_and_brings_it_back_when_it_rings_again() {
    let (ui, rx, _turn) = music_alarm_app();
    ring_music_alarm(&ui);
    assert_eq!(service_calls(&rx), [play_music()]);
    crate::ring_more(&ui);
    run(500);
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert!(!ui.get_timers_ringing());
    assert_eq!(quiet_start_now(), None);
    assert_eq!(crate::with_state(|s| s.snooze.as_ref().map(|sn| sn.tone.clone())).as_deref(), Some(MUSIC_TONE));
    // its 9 minutes are over: the clock's tick rings it again, with its music, quiet again at first
    crate::with_state(|s| {
        if let Some(sn) = s.snooze.as_mut() {
            sn.at = std::time::Instant::now();
        }
    });
    crate::update_clock(&ui);
    run(100);
    assert!(ui.get_timers_ringing() && ui.get_timers_ring_alarm());
    assert_eq!(service_calls(&rx), [play_music()]);
    assert_eq!(quiet_start_now(), Some(0.15));
    // a stop by voice
    crate::stop_ringing(&ui, "voice");
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert_eq!(quiet_start_now(), None);
}

#[test]
fn an_alarm_with_music_ends_the_music_when_its_minute_is_up() {
    let (ui, rx, _turn) = music_alarm_app();
    ring_music_alarm(&ui);
    assert_eq!(service_calls(&rx), [play_music()]);
    crate::with_state(|s| s.ringing = Some(ago(61)));
    crate::update_clock(&ui);
    run(500);
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert!(!ui.get_timers_ringing());
    assert!(crate::with_state(|s| s.looping.is_none()));
    assert_eq!(quiet_start_now(), None);
}

#[test]
fn an_alarm_whose_music_does_not_come_rings_its_default_sound_after_12_s() {
    let (ui, rx, _turn) = music_alarm_app();
    sendspin_music(false);
    ring_music_alarm(&ui);
    assert_eq!(service_calls(&rx), [play_music()]);
    // 11 s: still waiting for the music (no music seen: the 12 s count alone)
    crate::with_state(|s| s.music_asked = Some(ago(11)));
    crate::update_clock(&ui);
    assert!(!default_sound_rings() && crate::with_state(|s| s.music_seen.is_none()));
    crate::with_state(|s| s.music_asked = Some(ago(13)));
    crate::update_clock(&ui);
    // the default sound rings in its place (the ring goes on; nothing more is asked of Music Assistant)
    assert!(default_sound_rings());
    assert!(crate::with_state(|s| s.looping.as_deref() == Some("ring:ma:library://playlist/198|birds")));
    assert!(ui.get_timers_ringing());
    assert!(service_calls(&rx).is_empty());
    // the music comes late: the default sound stops, the music plays
    sendspin_music(true);
    crate::update_clock(&ui);
    assert!(!default_sound_rings());
    // Stop tells Music Assistant
    crate::stop_ringing(&ui, "tap");
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert!(!default_sound_rings());
}

#[test]
fn an_alarm_whose_music_plays_through_sendspin_rings_no_default_sound_over_it() {
    let (ui, rx, _turn) = music_alarm_app();
    ring_music_alarm(&ui);
    assert_eq!(service_calls(&rx), [play_music()]);
    sendspin_music(true);
    for secs in [5, 13, 30, 59] {
        crate::with_state(|s| s.music_asked = Some(ago(secs)));
        crate::update_clock(&ui);
        assert!(!default_sound_rings(), "{secs} s");
    }
    // the music stops while the alarm still rings: 5 s later the default sound goes on in its place (a new stream
    // between two tracks rings nothing), until music plays again
    sendspin_music(false);
    crate::update_clock(&ui);
    assert!(!default_sound_rings());
    crate::with_state(|s| s.music_seen = Some(ago(4)));
    crate::update_clock(&ui);
    assert!(!default_sound_rings());
    crate::with_state(|s| s.music_seen = Some(ago(6)));
    crate::update_clock(&ui);
    assert!(default_sound_rings());
    sendspin_music(true);
    crate::update_clock(&ui);
    assert!(!default_sound_rings());
    crate::ring_more(&ui);
    assert_eq!(service_calls(&rx), [stop_music()]);
    assert_eq!(quiet_start_now(), None);
}

#[test]
fn a_ring_on_a_muted_panel_sounds_at_70_percent_and_the_panel_is_muted_again_after_it() {
    let (ui, rx, _turn) = music_alarm_app();
    let level = || crate::with_state(|s| (crate::speaker_volume(s), s.settings.volume, s.vol_before_mute));
    crate::with_state(|s| {
        s.settings.volume = 0;
        s.vol_before_mute = 35;
    });
    // the alarm with music: the speaker at 70 %, its music from its quiet start up to that; the panel stays muted
    ring_music_alarm(&ui);
    assert_eq!(service_calls(&rx), [play_music()]);
    assert_eq!(level(), (70, 0, 35));
    assert_eq!(quiet_start_now(), Some(0.15));
    crate::stop_ringing(&ui, "tap");
    assert_eq!(level(), (0, 0, 35));
    // a timer, until its minute is up
    crate::with_state(|s| crate::ring_timer(&ui, s, "Tea".into(), slint::Color::from_rgb_u8(255, 200, 0)));
    crate::update_clock(&ui);
    assert_eq!(level(), (70, 0, 35));
    crate::with_state(|s| s.ringing = Some(ago(61)));
    crate::update_clock(&ui);
    assert_eq!(level(), (0, 0, 35));
    // snoozed, and by voice
    ring_music_alarm(&ui);
    assert_eq!(level(), (70, 0, 35));
    crate::ring_more(&ui);
    assert_eq!(level(), (0, 0, 35));
    ring_music_alarm(&ui);
    crate::stop_ringing(&ui, "voice");
    assert_eq!(level(), (0, 0, 35));
    // a panel that is not muted rings at its own volume
    crate::with_state(|s| s.settings.volume = 40);
    ring_music_alarm(&ui);
    assert_eq!(level(), (40, 40, 35));
    crate::stop_ringing(&ui, "tap");
    assert_eq!(level(), (40, 40, 35));
}

#[test]
fn a_critical_alert_sounds_at_least_at_70_percent_and_the_speaker_returns_after_it() {
    let (ui, _rx, _turn) = music_alarm_app();
    let level = || crate::with_state(|s| (crate::speaker_volume(s), s.settings.volume, s.vol_before_mute));
    let alert = |id: &str| crate::alerts::show(&ui, &serde_json::json!({ "type": "critical", "id": id, "title": "Water leak" }));
    crate::with_state(|s| {
        s.settings.volume = 0;
        s.vol_before_mute = 35;
    });
    // a muted panel: 70 % while it sounds, muted again when it is held silent
    alert("leak");
    crate::update_clock(&ui);
    assert!(crate::with_state(|s| s.looping.as_deref().is_some_and(|k| k.starts_with("crit:"))));
    assert_eq!(level(), (70, 0, 35));
    crate::alerts::act(&ui, "info.crit-silence");
    crate::update_clock(&ui);
    assert_eq!(level(), (0, 0, 35));
    // and when it clears
    alert("smoke");
    crate::update_clock(&ui);
    assert_eq!(level(), (70, 0, 35));
    crate::alerts::show(&ui, &serde_json::json!({ "type": "critical_clear", "id": "smoke" }));
    crate::update_clock(&ui);
    assert_eq!(level(), (0, 0, 35));
    // a panel below 70 %: 70 % while it sounds, its own level after it
    crate::with_state(|s| s.settings.volume = 30);
    alert("gas");
    crate::update_clock(&ui);
    assert_eq!(level(), (70, 30, 35));
    crate::alerts::show(&ui, &serde_json::json!({ "type": "critical_clear", "id": "gas" }));
    crate::update_clock(&ui);
    assert_eq!(level(), (30, 30, 35));
    // a louder panel keeps its own level
    crate::with_state(|s| s.settings.volume = 85);
    alert("fire");
    crate::update_clock(&ui);
    assert_eq!(level(), (85, 85, 35));
    crate::alerts::show(&ui, &serde_json::json!({ "type": "critical_clear", "id": "fire" }));
    crate::update_clock(&ui);
    assert_eq!(level(), (85, 85, 35));
}

// ---------------------------------------------------------------- the restart card (an update waits for its restart)

/// The card's ground (#1e1e22 at 97 % over the dimmed screen).
fn card_ground(p: &Rgb8Pixel) -> bool {
    (24..=42).contains(&p.r) && (24..=42).contains(&p.g) && p.b >= p.r && p.b <= p.r + 8
}

/// The card's first and last row (at x 60: inside it, left of every text and button).
fn card_rows(buffer: &[Rgb8Pixel]) -> (usize, usize) {
    let rows: Vec<usize> = (0..480).filter(|&y| card_ground(&buffer[y * 480 + 60])).collect();
    (*rows.first().expect("no card"), *rows.last().unwrap())
}

/// Pixels of the title's white (and the icon's) between two rows, and the leftmost and rightmost column they reach.
fn white_span(buffer: &[Rgb8Pixel], y0: usize, y1: usize) -> Option<(usize, usize)> {
    let xs: Vec<usize> = (y0..y1).flat_map(|y| (0..480).map(move |x| (x, y))).filter(|&(x, y)| {
        let p = buffer[y * 480 + x];
        p.r > 225 && p.g > 225 && p.b > 225
    }).map(|(x, _)| x).collect();
    Some((*xs.iter().min()?, *xs.iter().max()?))
}

fn tap(ui: &AppWindow, x: f32, y: f32) {
    down(ui, x, y);
    run(60);
    up(ui, x, y);
    run(60);
}

#[test]
fn the_restart_card_as_designed_and_answered() {
    let (ui, window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    // the card's buttons and countdown reach the app as in main.rs
    let weak = ui.as_weak();
    ui.global::<crate::Act>().on_act(move |what, value| {
        if let Some(ui) = weak.upgrade() {
            if what.starts_with("restart.") {
                crate::restart_card::act(&ui, what.as_str(), value.as_str());
            }
        }
    });
    run(50);
    // every text set as the card shows it: the lock card's box (400 wide at x 40), centred at y 263 under the status bar,
    // 307 px with a two-line title and 277 with one (as the design's frames measure); every title line inside its box
    let titles = crate::texts::list("restart.title");
    for (i, t) in titles.iter().enumerate() {
        let title = t.replace("{new}", "0.10.12").replace("{old}", "0.10.11");
        ui.set_restart_title(title.as_str().into());
        ui.set_restart_now(crate::texts::nth("restart.now", i).into());
        ui.set_restart_later(crate::texts::nth("restart.later", i).into());
        ui.set_restart_fact("PanelOS 0.10.12 is ready.".into());
        ui.set_restart_countdown(false);
        ui.set_restart_step(0);
        ui.set_restart_on(true);
        run(1100);
        let f = frame(&window);
        keep(&f, &format!("restart-{:02}", i + 1));
        let (top, bottom) = card_rows(&f);
        let h = bottom + 1 - top;
        let lines = title.lines().count();
        let want = if lines == 2 { 307 } else { 277 };
        assert!(h.abs_diff(want) <= 3, "set {}: the card is {h} px high, not {want}", i + 1);
        assert!(((top + bottom + 1) as f32 / 2.0 - 263.0).abs() <= 1.5, "set {}: centred at {}", i + 1, (top + bottom + 1) / 2);
        assert!(card_ground(&f[(top + 30) * 480 + 41]) && !card_ground(&f[(top + 30) * 480 + 38]), "set {}: not at x 40", i + 1);
        assert!(card_ground(&f[(top + 30) * 480 + 438]) && !card_ground(&f[(top + 30) * 480 + 442]), "set {}: not 400 wide", i + 1);
        // the title's lines (from 130 px into the card, two lines of 22 px): inside the box x 48 … 432, about centred
        let (l, r) = white_span(&f, top + 130, top + 130 + 30 * lines).expect("no title");
        assert!(l >= 48 && r <= 432, "set {}: the title reaches {l} … {r}", i + 1);
        assert!(((l + r) as f32 / 2.0 - 240.0).abs() <= 3.0, "set {}: the title's centre at {}", i + 1, (l + r) / 2);
        ui.set_restart_on(false);
        run(300);
    }

    // the countdown card: its line (Signal at 65 %) 8 px over the card's bottom, shrinking from the right
    ui.set_restart_title("Mind if I take\na quick power nap?".into());
    ui.set_restart_now("Nap away".into());
    ui.set_restart_later("Stay awake".into());
    ui.set_restart_countdown(true);
    ui.set_restart_on(true);
    run(1100);
    let f = frame(&window);
    keep(&f, "restart-countdown");
    let (top, bottom) = card_rows(&f);
    let signal = |p: &Rgb8Pixel| p.r > 150 && p.g < 90 && p.b < 70;
    let line_y = bottom - 9;
    let line: Vec<usize> = (40..440).filter(|&x| signal(&f[line_y * 480 + x])).collect();
    assert!(!line.is_empty(), "no countdown line at y {line_y}");
    assert!(line[0] <= 67 && line[0] >= 65, "the line starts at {}", line[0]);
    // about 14 of 15 s left after the 1.1 s run: 348 px × 0.93
    let len = line.last().unwrap() - line[0];
    assert!((300..=340).contains(&len), "the line is {len} px long");
    let _ = top;
    ui.set_restart_on(false);
    run(300);

    // the picker: the same card grows to 338 px (the day row and the drums; 337 in the design's frame)
    ui.set_restart_countdown(false);
    ui.set_restart_day("Tomorrow".into());
    ui.set_restart_minutes(180);
    ui.set_restart_on(true);
    run(1100);
    ui.set_restart_step(1);
    run(400);
    let f = frame(&window);
    keep(&f, "restart-picker");
    let (top, bottom) = card_rows(&f);
    assert!((bottom + 1 - top).abs_diff(338) <= 3, "the picker card is {} px high", bottom + 1 - top);
    ui.set_restart_on(false);
    ui.set_restart_step(0);
    run(300);

    // answered on the panel, as a finger does it: the question opens when the panel is in use (no ring, no window
    // over it); "later" turns it into the picker; Set hands the picked time to the updater
    crate::update::take_commands_for_test();
    let want = crate::update::CardWant { card: crate::update::Card::Ask, version: Some("0.1.2".into()), running: "0.1.1".into() };
    // not over a notification window
    ui.set_pop_on(true);
    crate::update::set_card_for_test(Some(want.clone()));
    crate::restart_card::tick(&ui);
    assert!(!ui.get_restart_on(), "over a notification window");
    ui.set_pop_on(false);
    crate::restart_card::tick(&ui);
    assert!(ui.get_restart_on());
    assert_eq!(ui.get_restart_fact().as_str(), "PanelOS 0.1.2 is ready.");
    run(1100);
    let f = frame(&window);
    keep(&f, "restart-ask");
    let (_top, bottom) = card_rows(&f);
    let row_y = (bottom - 24 - 24) as f32;
    tap(&ui, 100.0, row_y);
    assert!(crate::update::take_commands_for_test().is_empty(), "the question's later is the picker, no answer");
    assert_eq!(ui.get_restart_step(), 1);
    run(400);
    let f = frame(&window);
    keep(&f, "restart-ask-picker");
    let (top, bottom) = card_rows(&f);
    // a day on with the right arrow of the day row (70 px into the card, 48 high; its last 44 px before an 8 px edge)
    let day_before = ui.get_restart_day().to_string();
    tap(&ui, 386.0, (top + 70 + 24) as f32);
    assert_ne!(ui.get_restart_day().to_string(), day_before);
    tap(&ui, 380.0, (bottom - 24 - 24) as f32);
    let commands = crate::update::take_commands_for_test();
    assert!(matches!(commands.as_slice(), [crate::update::Command::Answer(crate::update::Answer::Set(_))]), "{commands:?}");
    assert!(!ui.get_restart_on(), "the card closes");
    // the updater took it: the card is not wanted any more
    crate::update::set_card_for_test(None);
    run(300);
    crate::restart_card::tick(&ui);
    assert!(!ui.get_restart_on());

    // the accent button: the restart now, the screen fades to black after the card's close
    crate::update::set_card_for_test(Some(want));
    crate::restart_card::tick(&ui);
    run(1100);
    let (_top, bottom) = card_rows(&frame(&window));
    tap(&ui, 380.0, (bottom - 24 - 24) as f32);
    let commands = crate::update::take_commands_for_test();
    assert!(matches!(commands.as_slice(), [crate::update::Command::Answer(crate::update::Answer::Now)]), "{commands:?}");
    run(500);
    assert!(ui.get_restart_fade());
    let f = frame(&window);
    keep(&f, "restart-black");
    assert!(f.iter().all(|p| p.r < 8 && p.g < 8 && p.b < 8), "not black");
    crate::update::set_card_for_test(None);
}

// ---------------------------------------------------------------- notifications: Dismiss wherever one can be dismissed

/// A Home Assistant notification as the integration makes one when an update failed (dismissable in Home Assistant).
fn ha_failed_note() -> serde_json::Value {
    serde_json::json!({ "panelos_update_x": {
        "notification_id": "panelos_update_x",
        "title": "PanelOS update failed on Kitchen panel",
        "message": "The update to PanelOS 0.1.0-t5 did not finish: PanelOS 0.1.0-t5 did not start on this panel. It runs PanelOS 0.1.0-t4. [Open PanelOS](/panelos/p/01jdxexampleentryid0000000/device)",
        "created_at": "2026-11-24T00:15:00+00:00",
    } })
}

/// Whether a finger finds Dismiss on the screen: taps 8 px apart under the status bar, recorded (not acted on, so the
/// screen stays as it is), until one of them is a dismiss.
fn finds_dismiss(ui: &AppWindow, got: &RefCell<Vec<(String, String)>>, dismiss: &[(&str, &str)]) -> Option<(usize, usize)> {
    for y in (44..476).step_by(8) {
        for x in (12..470).step_by(8) {
            got.borrow_mut().clear();
            down(ui, x as f32, y as f32);
            up(ui, x as f32, y as f32);
            if got.borrow().iter().any(|(w, v)| dismiss.iter().any(|(dw, dv)| w == dw && v == dv)) {
                return Some((x, y));
            }
        }
    }
    None
}

#[test]
fn every_notification_that_can_be_dismissed_has_dismiss() {
    let (ui, window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    let got: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let g = got.clone();
    ui.global::<crate::Act>().on_act(move |what, value| g.borrow_mut().push((what.to_string(), value.to_string())));
    crate::info::update("current", &ha_failed_note());
    let names = ["plain", "fridge", "pager", "news"];
    let mut missing = Vec::new();
    // every look of the notifications page (the pager also on a light finish), in the new-notification window and with
    // the notification open on the page
    for (look, finish) in [(0, 0), (1, 0), (2, 0), (2, 3), (3, 0)] {
        let name = format!("{}{}", names[look as usize], if finish > 0 { "-light" } else { "" });
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", look)])));
        // (the page's options as the integration sends them: the pager's finish and its body come from them)
        let finish_name = ["graphite", "purple", "clear", "offwhite"][finish];
        crate::with_state(|s| {
            s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info", "variant": look, "options": { "finish": finish_name } }] }));
            crate::info::refresh(&ui, s);
        });
        ui.set_page(0);
        run(100);
        ui.set_pop_until(true);
        crate::info::pop(&ui, Some("panelos_update_x"));
        // (the fridge's notes are drawn by the GPU build's app: on the PC the window falls back to the plain card unless
        // the look is set here)
        ui.set_pop_look(look);
        run(1500);
        keep(&frame(&window), &format!("dismiss-window-{name}"));
        if finds_dismiss(&ui, &got, &[("pop.action", "0"), ("pop.dismiss", "")]).is_none() {
            missing.push(format!("{name} window"));
        }
        crate::info::pop(&ui, None);
        run(400);
        ui.set_page(1);
        run(400);
        crate::info::act(&ui, "info.read", "0");
        run(1500);
        keep(&frame(&window), &format!("dismiss-page-{name}"));
        if finds_dismiss(&ui, &got, &[("info.action", "0")]).is_none() {
            missing.push(format!("{name} page, the notification open"));
        }
        crate::info::act(&ui, "info.close", "");
        run(400);
    }
    assert!(missing.is_empty(), "no Dismiss for a notification Home Assistant can dismiss: {missing:?}");
}

/// The big sticky note's marks (Dismiss, then OK or the notification's own buttons), in the actions' order.
fn note_marks(n: &crate::InfoNote) -> Vec<crate::NoteMark> {
    (0..n.marks.row_count()).filter_map(|i| n.marks.row_data(i)).collect()
}

/// What went to Home Assistant since the last look: the answers to PanelOS's own notifications (id, answer, button) and
/// the number of service calls.
fn own_answers(rx: &std::sync::mpsc::Receiver<crate::ha::Command>) -> (Vec<(String, String, Option<i32>)>, usize) {
    let (mut answers, mut calls) = (Vec::new(), 0);
    for c in rx.try_iter() {
        match c {
            crate::ha::Command::Notification { id, answer, button } => answers.push((id, answer, button)),
            crate::ha::Command::CallService { .. } => calls += 1,
            _ => {}
        }
    }
    (answers, calls)
}

/// The sticky note's Dismiss and OK are written on the note (a red X and a green tick in hand-drawn circles in its lower
/// right corner), on the opened note and in the new-notification window: their 56 × 56 touch boxes answer as the pills
/// did (Dismiss gone here and in Home Assistant, with one call), a tap elsewhere on the opened note is OK, and nothing
/// waits under the note any more. (On the PC the notes are not drawn: the marks keep their places on an untilted note.)
#[test]
fn the_sticky_note_has_dismiss_and_ok_written_on_it() {
    let (ui, window, rx, acts) = info_page(1, "graphite", &[("n_one", "First message", "Short text."), ("n_two", "Second message", "Another text."),
        ("n_three", "Third message", "One more.")]);
    let take = |acts: &RefCell<Vec<String>>| std::mem::take(&mut *acts.borrow_mut());
    // the opened note: the big note centred at y 50, Dismiss and OK in its lower right corner, 58 px apart
    open_titled(&ui, "First message");
    run(300);
    let n = ui.get_info_card_note();
    let m = note_marks(&n);
    assert_eq!(m.len(), 2, "Dismiss and OK");
    assert_eq!((n.note_h, n.paper_w), (344.0, 360.0));
    assert_eq!((m[1].x, m[1].y, m[1].w, m[1].up + m[1].down), (321.0, 318.0, 56.0, 56.0));
    assert_eq!((m[0].x, m[0].y, m[0].w), (263.0, 318.0, 56.0));
    let x0 = (480.0 - n.paper_w) / 2.0;
    let at = |k: usize, dx: f32| (x0 + m[k].x + dx, 50.0 + m[k].y);
    keep(&frame(&window), "sticky-open");
    // the touch boxes meet between the marks: 31 px right of Dismiss's centre is OK's (OK: read, nothing dismissed)
    take(&acts);
    let (x, y) = at(0, 31.0);
    tap(&ui, x, y);
    run(300);
    assert!(take(&acts).contains(&"info.action 1".to_string()));
    assert!(!ui.get_info_card());
    assert!(service_calls(&rx).is_empty());
    // 27 px right of Dismiss's centre is still Dismiss: gone here and in Home Assistant (one call)
    open_titled(&ui, "First message");
    run(300);
    let (x, y) = at(0, 27.0);
    tap(&ui, x, y);
    run(300);
    assert!(take(&acts).contains(&"info.action 0".to_string()));
    assert!(!ui.get_info_card());
    let calls = service_calls(&rx);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!((calls[0].0.as_str(), calls[0].2["notification_id"].as_str()), ("persistent_notification.dismiss", Some("n_one")));
    // a tap elsewhere on the opened note is OK; under it there are no buttons any more (a tap there only closes it)
    open_titled(&ui, "Second message");
    run(300);
    take(&acts);
    tap(&ui, 240.0, 150.0);
    run(300);
    assert_eq!(take(&acts), vec!["info.action 1".to_string()]);
    open_titled(&ui, "Second message");
    run(300);
    take(&acts);
    tap(&ui, 240.0, 50.0 + n.paper_h + 20.0);
    run(300);
    assert_eq!(take(&acts), vec!["info.close ".to_string()]);
    assert!(service_calls(&rx).is_empty());
    // the window: the note 360 wide at its height (344), centred at y 263 with its time line under it; its marks answer
    // as the window's pills did
    for (id, mark, action) in [("n_two", 1, "pop.action 1"), ("n_three", 0, "pop.action 0")] {
        ui.set_pop_until(true);
        crate::info::pop(&ui, Some(id));
        ui.set_pop_look(1);
        run(1500);
        let n = ui.get_pop_note();
        let m = note_marks(&n);
        assert_eq!(m.len(), 2);
        let wy = 263.0 - (n.note_h + 28.0) / 2.0;
        let (sx, sy) = (360.0 / n.paper_w, n.note_h / n.paper_h);
        keep(&frame(&window), &format!("sticky-window-{id}"));
        take(&acts);
        tap(&ui, 60.0 + m[mark].x * sx, wy + m[mark].y * sy);
        run(300);
        assert!(take(&acts).contains(&action.to_string()), "{id}");
        assert!(!ui.get_pop_on(), "{id}: the window stays");
        let calls = service_calls(&rx);
        if mark == 0 {
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].2["notification_id"].as_str(), Some(id));
        } else {
            assert!(calls.is_empty(), "{calls:?}");
        }
    }
}

/// A notification's own buttons on the sticky note: their words circled after Dismiss, filled from the lower right (the
/// last one in the corner, what does not fit in a row above), each answering as its pill did.
#[test]
fn the_sticky_notes_own_buttons_fill_from_the_lower_right() {
    let (ui, window, rx, acts) = info_page(1, "graphite", &[]);
    let created = crate::pages::now() - 60;
    let three = vec!["Snooze 1 hour", "Open the camera", "Unlock"];
    let own = |ui: &AppWindow, id: &str, buttons: &[&str]| {
        crate::info::update_own(ui, &serde_json::json!({ "notes": [{ "id": id, "title": format!("{} buttons", buttons.len()),
            "message": "Someone is at the front door.", "created": created, "buttons": buttons }] }));
        crate::with_state(|s| crate::info::refresh(ui, s));
        run(100);
    };
    for (id, buttons) in [("b3", three.clone()), ("b2", vec!["Close it", "Leave open"]), ("b1", vec!["Close it"])] {
        own(&ui, id, &buttons);
        open_titled(&ui, &format!("{} buttons", buttons.len()));
        run(300);
        // (opening it tells the integration it was read)
        own_answers(&rx);
        let n = ui.get_info_card_note();
        let m = note_marks(&n);
        keep(&frame(&window), &format!("sticky-own-{}", buttons.len()));
        assert_eq!(m.len(), 1 + buttons.len(), "{id}");
        // the last in the corner (a word's touch box 6 px past its ellipse, which ends at the right padding)
        let last = &m[m.len() - 1];
        assert_eq!((last.x + last.w / 2.0, last.y), (360.0 - 18.0 + 6.0, n.note_h - 26.0), "{id}");
        // rows from the bottom up, each in the actions' order from the left
        for k in 1..m.len() {
            assert!(m[k].y > m[k - 1].y || (m[k].y == m[k - 1].y && m[k].x > m[k - 1].x), "{id}: mark {k}");
        }
        if id == "b3" {
            // Dismiss and the first button in a row 50 px above the other two
            assert_eq!(m.iter().map(|k| n.note_h - k.y).collect::<Vec<_>>(), vec![76.0, 76.0, 26.0, 26.0]);
            assert_eq!(n.note_h, 370.0);
        }
        // the last button answers the integration with its index; Dismiss on another note answers "dismiss"
        take(&acts);
        let x0 = (480.0 - n.paper_w) / 2.0;
        tap(&ui, x0 + last.x, 50.0 + last.y);
        run(300);
        assert!(take(&acts).contains(&format!("info.action {}", buttons.len())), "{id}");
        assert_eq!(own_answers(&rx), (vec![(id.to_string(), "button".to_string(), Some(buttons.len() as i32 - 1))], 0), "{id}");
    }
    // the window: a word answers as its pill did; Dismiss answers "dismiss" (no Home Assistant call for PanelOS's own)
    own(&ui, "b3", &three);
    for (k, answer) in [(2, ("button", Some(1))), (0, ("dismiss", None))] {
        ui.set_pop_until(true);
        crate::info::pop(&ui, Some("po:b3"));
        ui.set_pop_look(1);
        run(1500);
        let n = ui.get_pop_note();
        let m = note_marks(&n);
        assert_eq!(m.len(), 4);
        let wy = 263.0 - (n.note_h + 28.0) / 2.0;
        keep(&frame(&window), &format!("sticky-own-window-{k}"));
        take(&acts);
        tap(&ui, 60.0 + m[k].x * 360.0 / n.paper_w, wy + m[k].y * n.note_h / n.paper_h);
        run(300);
        assert!(take(&acts).contains(&format!("pop.action {k}")));
        assert_eq!(own_answers(&rx), (vec![("b3".to_string(), answer.0.to_string(), answer.1)], 0));
    }
}

/// Home Assistant's notifications (id, title, message; the first the newest), as Home Assistant lists them.
fn ha_notes(notes: &[(&str, &str, &str)]) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    for (i, (id, title, message)) in notes.iter().enumerate() {
        m.insert(id.to_string(), serde_json::json!({ "notification_id": id, "title": title, "message": message,
            "created_at": format!("2026-11-25T16:{:02}:00+00:00", 50 - i) }));
    }
    serde_json::Value::Object(m)
}

/// The notifications page on screen in a look (the pager on its finish) with Home Assistant's notifications on it; its
/// taps handled as in the app (and kept as "what value"), Home Assistant's service calls out of the receiver.
fn info_page(look: i32, finish: &str, notes: &[(&str, &str, &str)]) -> (AppWindow, Rc<MinimalSoftwareWindow>, std::sync::mpsc::Receiver<crate::ha::Command>, Rc<RefCell<Vec<String>>>) {
    let (ui, window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    let acts: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let a = acts.clone();
    let weak = ui.as_weak();
    ui.global::<crate::Act>().on_act(move |what, value| {
        a.borrow_mut().push(format!("{what} {value}"));
        if let Some(ui) = weak.upgrade() {
            crate::handle_act(&ui, what.as_str(), value.as_str());
        }
    });
    let (tx, rx) = std::sync::mpsc::channel();
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", look)])));
    crate::info::update("current", &ha_notes(notes));
    crate::with_state(|s| {
        s.commands = Some(tx);
        s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info", "variant": look, "options": { "finish": finish } }] }));
        crate::info::refresh(&ui, s);
    });
    ui.set_page(1);
    run(1500);
    (ui, window, rx, acts)
}

/// Opens the notification with this title on the notifications page (a notification read moves down the list).
fn open_titled(ui: &AppWindow, title: &str) {
    let notes = ui.get_info_notes();
    let k = (0..notes.row_count()).find(|&i| notes.row_data(i).is_some_and(|n| n.title.as_str() == title)).expect("not on the list");
    crate::info::act(ui, "info.read", &k.to_string());
}

/// The pager's LCD menu bar (the chosen line, LCD ink across it): its first and last row, if one is on the LCD.
fn lcd_bar(f: &[Rgb8Pixel]) -> Option<(usize, usize)> {
    let ink = |p: &Rgb8Pixel| p.r < 80 && p.g < 90 && p.b < 70;
    let rows: Vec<usize> = (118..302).filter(|&y| (300..400).step_by(5).all(|x| ink(&f[y * 480 + x]))).collect();
    Some((*rows.first()?, *rows.last()?))
}

/// The pager's open message ends in DISMISS, a line of the LCD menu: ▼ puts the cursor on it (the menu's inverted bar),
/// OK on it dismisses the message (in Home Assistant too), and so does a tap on the line. Without the cursor on it the
/// keys do what they did: ▲ ▼ page through the messages (▼ from DISMISS to the next one), OK goes back to the list.
#[test]
fn the_pager_message_ends_in_dismiss() {
    let long = "Login attempt or request with invalid authentication from a host that is not known here. See the log for details, \
        and change the password when it was not you. One more sentence so that the text is longer than the LCD shows.";
    let (ui, window, rx, acts) = info_page(2, "graphite", &[("n_one", "First message", "Short text."), ("n_two", "Second message", long)]);
    let keys = |ui: &AppWindow, k: usize| tap(ui, [128.0, 240.0, 352.0][k], 360.0);
    let (up, ok, down) = (0, 1, 2);
    let title = |ui: &AppWindow| ui.get_info_card_note().title.to_string();
    let take = |acts: &RefCell<Vec<String>>| std::mem::take(&mut *acts.borrow_mut());
    // (both read first: the list's order stays, the newest first)
    for t in ["First message", "Second message"] {
        open_titled(&ui, t);
        crate::info::act(&ui, "info.close", "");
    }
    run(300);
    // OK on the list opens the top row: the first message, no cursor on DISMISS
    keys(&ui, ok);
    run(300);
    assert!(ui.get_info_card());
    assert_eq!(title(&ui), "First message");
    let f = frame(&window);
    keep(&f, "pager-open-short");
    assert_eq!(lcd_bar(&f), None, "a bar before ▼");
    // ▼: the cursor on DISMISS, the message stays
    take(&acts);
    keys(&ui, down);
    run(100);
    assert!(take(&acts).is_empty(), "▼ onto DISMISS is the page's own");
    let f = frame(&window);
    keep(&f, "pager-open-short-dismiss");
    let (top, bottom) = lcd_bar(&f).expect("no DISMISS bar after ▼");
    assert!((bottom + 1 - top).abs_diff(30) <= 1, "the bar is {} px high", bottom + 1 - top);
    assert!(top >= 118 + 66 && bottom < 302 - 2, "the bar at {top} … {bottom}, outside the LCD's message area");
    assert_eq!(title(&ui), "First message");
    // ▲: off DISMISS again; OK then goes back to the list as before (nothing dismissed)
    keys(&ui, up);
    run(100);
    assert_eq!(lcd_bar(&frame(&window)), None, "▲ leaves DISMISS");
    keys(&ui, ok);
    run(300);
    assert!(!ui.get_info_card(), "OK without the cursor on DISMISS goes back to the list");
    assert!(service_calls(&rx).is_empty());
    // paging: ▼ ▼ goes on to the next message (the cursor off DISMISS there), ▲ back to the first
    keys(&ui, ok);
    run(300);
    keys(&ui, down);
    keys(&ui, down);
    run(300);
    assert_eq!(title(&ui), "Second message");
    let f = frame(&window);
    keep(&f, "pager-open-long");
    assert_eq!(lcd_bar(&f), None, "the cursor stays on DISMISS of another message");
    keys(&ui, up);
    run(300);
    assert_eq!(title(&ui), "First message");
    keys(&ui, down);
    keys(&ui, down);
    run(300);
    // the last message: ▼ onto DISMISS, a further ▼ stays there (no message after it)
    keys(&ui, down);
    keys(&ui, down);
    run(300);
    assert_eq!(title(&ui), "Second message");
    let f = frame(&window);
    keep(&f, "pager-open-long-dismiss");
    let (top, bottom) = lcd_bar(&f).expect("no DISMISS bar on the long message");
    assert!(bottom < 302 - 2, "the long message pushes DISMISS to {top} … {bottom}, off the LCD");
    // OK on DISMISS: Dismiss, as the pill was (gone here and in Home Assistant)
    take(&acts);
    keys(&ui, ok);
    run(300);
    assert!(take(&acts).contains(&"info.action 0".to_string()));
    assert!(!ui.get_info_card());
    let calls = service_calls(&rx);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!((calls[0].0.as_str(), calls[0].2["notification_id"].as_str()), ("persistent_notification.dismiss", Some("n_two")));
    // a tap on the DISMISS line (where ▼ showed its bar) dismisses at once, the cursor not on it before
    keys(&ui, ok);
    run(300);
    assert_eq!(title(&ui), "First message");
    keys(&ui, down);
    run(100);
    let (top, bottom) = lcd_bar(&frame(&window)).expect("no DISMISS bar");
    keys(&ui, up);
    run(100);
    assert_eq!(lcd_bar(&frame(&window)), None);
    take(&acts);
    tap(&ui, 130.0, (top + bottom) as f32 / 2.0);
    run(300);
    assert!(take(&acts).contains(&"info.action 0".to_string()));
    let calls = service_calls(&rx);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].2["notification_id"].as_str(), Some("n_one"));
    assert!(!ui.get_info_card());
}

/// The pager's open message on every finish, with stress texts (renders for a look; DISMISS always inside the LCD).
#[test]
fn the_pager_message_frames() {
    let word = "Supercalifragilisticexpialidociousandevenlongerthanthelcdline";
    let many = "One. Two. Three. Four. Five. Six. Seven. Eight. Nine. Ten. Eleven. Twelve. Thirteen. Fourteen. Fifteen. Sixteen. \
        Seventeen. Eighteen. Nineteen. Twenty. Twenty-one. Twenty-two. Twenty-three. Twenty-four. Twenty-five.";
    let (ui, window, _rx, _acts) = info_page(2, "graphite", &[("n_a", "A title much longer than the pager's line can hold at all", many), ("n_b", "Word", word)]);
    for finish in ["graphite", "purple", "clear", "offwhite"] {
        crate::with_state(|s| {
            s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info", "variant": 2, "options": { "finish": finish } }] }));
            crate::info::refresh(&ui, s);
        });
        run(100);
        for (title, name) in [("Word", "word"), ("A title much longer than the pager's line can hold at all", "many")] {
            open_titled(&ui, title);
            run(300);
            keep(&frame(&window), &format!("pager-{finish}-{name}"));
            tap(&ui, 352.0, 360.0);
            run(100);
            let f = frame(&window);
            keep(&f, &format!("pager-{finish}-{name}-dismiss"));
            let (top, bottom) = lcd_bar(&f).unwrap_or_else(|| panic!("{finish} {name}: no DISMISS bar"));
            assert!(top >= 118 + 66 + 16 && bottom < 302 - 2, "{finish} {name}: the bar at {top} … {bottom}");
            // the message's lines over it: five of the long one (the fifth ends in "…"), the long word's two
            let ink = |p: &Rgb8Pixel| p.r < 90 && p.g < 100;
            let (mut lines, mut on) = (0, false);
            for y in 118 + 66..top {
                let row = (76..404).any(|x| ink(&f[y * 480 + x]));
                lines += usize::from(row && !on);
                on = row;
            }
            assert_eq!(lines, if name == "many" { 5 } else { 2 }, "{finish} {name}: {lines} lines over DISMISS");
            crate::info::act(&ui, "info.close", "");
            run(300);
        }
    }
}

// The new-notification window's pager (375 × 320) in the middle under the status bar: x 52.5, y 263 - 160; its LCD
// 33/53 px into it (310 × 162), the time's blocks 139 px into the LCD, the keys' middles 241 + 24.5 px down.
const PW_X: f32 = 52.5;
const PW_Y: f32 = 103.0;
const PW_LCD_TOP: usize = 103 + 53;
const PW_BLOCKS: usize = PW_LCD_TOP + 139;

/// The window's pager on screen with Home Assistant's notifications in it (in this order, the first shown), over the
/// home page; its taps handled as in the app (kept as "what value"), Home Assistant's service calls out of the receiver.
fn pager_window(notes: &[(&str, &str, &str)], until: bool) -> (AppWindow, Rc<MinimalSoftwareWindow>, std::sync::mpsc::Receiver<crate::ha::Command>, Rc<RefCell<Vec<String>>>) {
    let (ui, window, rx, acts) = info_page(2, "graphite", notes);
    ui.set_page(0);
    run(400);
    ui.set_pop_until(until);
    // (the time stays full: the test's own clock would run it out)
    ui.set_pop_seconds(100_000.0);
    for (id, _, _) in notes {
        crate::info::pop(&ui, Some(*id));
    }
    run(1500);
    acts.borrow_mut().clear();
    (ui, window, rx, acts)
}

/// The window pager's LCD menu bar (the chosen line, LCD ink across it right of its label): its first and last row.
fn window_lcd_bar(f: &[Rgb8Pixel]) -> Option<(usize, usize)> {
    let ink = |p: &Rgb8Pixel| p.r < 80 && p.g < 90 && p.b < 70;
    let rows: Vec<usize> = (PW_LCD_TOP..PW_LCD_TOP + 162).filter(|&y| (200..=380).step_by(5).all(|x| ink(&f[y * 480 + x]))).collect();
    Some((*rows.first()?, *rows.last()?))
}

/// The window's pager ends its message in DISMISS, the line of the pager's LCD menu the notifications page has: ▼ puts
/// the cursor on it, OK on it dismisses the message (one call in Home Assistant), and so does a tap on the line; ▲ takes
/// the cursor off. Without the cursor on it the keys do what they did: ▲ steps back (a buzz at the first), ▼ from
/// DISMISS steps on (a buzz at the last), OK is OK. The cursor starts off on every message, also on the one that comes
/// into a dismissed one's place.
#[test]
fn the_pager_window_message_ends_in_dismiss() {
    let long = "Login attempt or request with invalid authentication from a host that is not known here. See the log for details, \
        and change the password when it was not you. One more sentence so that the text is longer than the LCD shows.";
    let (ui, window, rx, acts) =
        pager_window(&[("n_one", "First message", "Short text."), ("n_two", "Second message", long), ("n_three", "Third message", "Third text.")], false);
    let keys = |ui: &AppWindow, k: usize| tap(ui, PW_X + [90.0, 188.0, 287.0][k], PW_Y + 241.0 + 24.5);
    let (up, ok, down) = (0, 1, 2);
    let title = |ui: &AppWindow| ui.get_pop_note().title.to_string();
    let take = |acts: &RefCell<Vec<String>>| std::mem::take(&mut *acts.borrow_mut()).into_iter().map(|a| a.trim().to_string()).collect::<Vec<_>>();
    let dismissed = |rx: &std::sync::mpsc::Receiver<crate::ha::Command>| {
        service_calls(rx)
            .into_iter()
            .filter(|c| c.0 == "persistent_notification.dismiss")
            .map(|c| c.2["notification_id"].as_str().unwrap_or("").to_string())
            .collect::<Vec<_>>()
    };
    assert!(ui.get_pop_on());
    assert_eq!((title(&ui), ui.get_pop_index(), ui.get_pop_count()), ("First message".to_string(), 0, 3));
    let f = frame(&window);
    keep(&f, "pager-window-short");
    assert_eq!(window_lcd_bar(&f), None, "a bar before ▼");
    // ▲ at the first: a buzz, nothing else
    keys(&ui, up);
    run(500);
    assert!(take(&acts).is_empty());
    assert_eq!(window_lcd_bar(&frame(&window)), None);
    // ▼: the cursor on DISMISS (the window's own), the message stays
    keys(&ui, down);
    run(100);
    assert!(take(&acts).is_empty(), "▼ onto DISMISS is the window's own");
    let f = frame(&window);
    keep(&f, "pager-window-short-dismiss");
    let (top, bottom) = window_lcd_bar(&f).expect("no DISMISS bar after ▼");
    assert!((25..=27).contains(&(bottom + 1 - top)), "the bar is {} px high", bottom + 1 - top);
    assert!(top >= PW_LCD_TOP + 53 + 14 && top <= PW_LCD_TOP + 53 + 20, "the bar at {top} … {bottom}, not right under the one line");
    assert_eq!(title(&ui), "First message");
    // ▲: off DISMISS
    keys(&ui, up);
    run(100);
    assert!(take(&acts).is_empty());
    assert_eq!(window_lcd_bar(&frame(&window)), None, "▲ leaves DISMISS");
    // ▼ ▼: on to the next message, the cursor off DISMISS there
    keys(&ui, down);
    keys(&ui, down);
    run(300);
    assert_eq!(take(&acts), ["pop.step 1"]);
    assert_eq!(title(&ui), "Second message");
    let f = frame(&window);
    keep(&f, "pager-window-long");
    assert_eq!(window_lcd_bar(&f), None, "the cursor stays on DISMISS of another message");
    // the long message: four lines, DISMISS under them above the time's blocks
    keys(&ui, down);
    run(100);
    let f = frame(&window);
    keep(&f, "pager-window-long-dismiss");
    let (top, bottom) = window_lcd_bar(&f).expect("no DISMISS bar on the long message");
    assert!(bottom < PW_BLOCKS, "the bar at {top} … {bottom} runs into the time's blocks at {PW_BLOCKS}");
    // ▼ from DISMISS: the third (the last); ▼ ▼ there: DISMISS, then a buzz (no message after it), the cursor stays
    keys(&ui, down);
    run(300);
    assert_eq!(take(&acts), ["pop.step 1"]);
    assert_eq!((title(&ui), window_lcd_bar(&frame(&window))), ("Third message".to_string(), None));
    keys(&ui, down);
    keys(&ui, down);
    run(500);
    assert!(take(&acts).is_empty());
    assert_eq!(title(&ui), "Third message");
    assert!(window_lcd_bar(&frame(&window)).is_some(), "▼ at the last left DISMISS");
    // ▲ off DISMISS, ▲ ▲ back to the first
    keys(&ui, up);
    keys(&ui, up);
    keys(&ui, up);
    run(300);
    assert_eq!(take(&acts), ["pop.step -1", "pop.step -1"]);
    assert_eq!(title(&ui), "First message");
    // ▼ OK: Dismiss, as the pill was (one call in Home Assistant); the next comes into its place, the cursor off
    keys(&ui, down);
    keys(&ui, ok);
    run(300);
    assert_eq!(take(&acts), ["pop.dismiss"]);
    assert_eq!(dismissed(&rx), ["n_one"]);
    assert!(ui.get_pop_on());
    assert_eq!((title(&ui), ui.get_pop_index(), ui.get_pop_count()), ("Second message".to_string(), 0, 2));
    assert_eq!(window_lcd_bar(&frame(&window)), None, "the cursor carried over to the message after the dismissed one");
    // OK without the cursor: OK as before (read, on to the next), nothing dismissed
    keys(&ui, ok);
    run(300);
    assert_eq!(take(&acts), ["pop.ok"]);
    assert!(dismissed(&rx).is_empty());
    assert_eq!((title(&ui), ui.get_pop_index()), ("Third message".to_string(), 1));
    // a tap on the DISMISS line (where ▼ showed its bar) dismisses at once, the cursor not on it before
    keys(&ui, down);
    run(100);
    let (top, bottom) = window_lcd_bar(&frame(&window)).expect("no DISMISS bar");
    keys(&ui, up);
    run(100);
    assert_eq!(window_lcd_bar(&frame(&window)), None);
    take(&acts);
    tap(&ui, 150.0, (top + bottom) as f32 / 2.0);
    run(300);
    assert_eq!(take(&acts), ["pop.dismiss"]);
    assert_eq!(dismissed(&rx), ["n_three"]);
    assert_eq!((title(&ui), ui.get_pop_count()), ("Second message".to_string(), 1));
    assert_eq!(window_lcd_bar(&frame(&window)), None);
    // OK on the last one: read, the window closes
    keys(&ui, ok);
    run(400);
    assert_eq!(take(&acts), ["pop.ok"]);
    assert!(!ui.get_pop_on());
    assert!(dismissed(&rx).is_empty());
}

/// The window's pager with stress texts, with the time and until answered (renders for a look): DISMISS always inside the
/// LCD under the message's last line (up to four, as before), above the time's blocks; no Dismiss outside the pager.
#[test]
fn the_pager_window_frames() {
    let word = "Supercalifragilisticexpialidociousandevenlongerthanthelcdline";
    let many = "One. Two. Three. Four. Five. Six. Seven. Eight. Nine. Ten. Eleven. Twelve. Thirteen. Fourteen. Fifteen. Sixteen. \
        Seventeen. Eighteen. Nineteen. Twenty. Twenty-one. Twenty-two. Twenty-three. Twenty-four. Twenty-five.";
    let (ui, window, _rx, _acts) =
        pager_window(&[("n_a", "A title much longer than the pager's line can hold at all", many), ("n_b", "Word", word), ("n_c", "Two lines", "One\nTwo")], false);
    for until in [false, true] {
        ui.set_pop_until(until);
        while ui.get_pop_index() > 0 {
            crate::info::pop_act(&ui, "pop.step", "-1");
        }
        run(800);
        let name = if until { "until" } else { "time" };
        for (i, (short, lines)) in [("many", 4), ("word", 2), ("two", 2)].into_iter().enumerate() {
            assert_eq!(ui.get_pop_index(), i as i32);
            keep(&frame(&window), &format!("pager-window-{name}-{short}"));
            tap(&ui, PW_X + 287.0, PW_Y + 241.0 + 24.5);
            run(100);
            let f = frame(&window);
            keep(&f, &format!("pager-window-{name}-{short}-dismiss"));
            let (top, bottom) = window_lcd_bar(&f).unwrap_or_else(|| panic!("{name} {short}: no DISMISS bar"));
            assert!(top >= PW_LCD_TOP + 53 + 14 && bottom < PW_BLOCKS, "{name} {short}: the bar at {top} … {bottom}");
            // the message's lines over it (the long one's fourth ends in "…")
            let ink = |p: &Rgb8Pixel| p.r < 90 && p.g < 100;
            let (mut n, mut on) = (0, false);
            for y in PW_LCD_TOP + 53..top {
                let row = (96..385).any(|x| ink(&f[y * 480 + x]));
                n += usize::from(row && !on);
                on = row;
            }
            assert_eq!(n, lines, "{name} {short}: {n} lines over DISMISS");
            // the time's blocks under it (with the time), nothing there until answered
            let blocks = (PW_BLOCKS..PW_BLOCKS + 17).any(|y| (96..200).any(|x| ink(&f[y * 480 + x])));
            assert_eq!(blocks, !until, "{name} {short}: the time's blocks");
            // on to the next
            tap(&ui, PW_X + 287.0, PW_Y + 241.0 + 24.5);
            run(800);
        }
    }
    // no Dismiss under the pager any more: taps there are beside the window, OK with the time (recorded only, nothing acts)
    ui.set_pop_until(false);
    run(100);
    let got: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let g = got.clone();
    ui.global::<crate::Act>().on_act(move |what, value| g.borrow_mut().push((what.to_string(), value.to_string())));
    for y in ((PW_Y as usize + 320)..476).step_by(8) {
        for x in (12..470).step_by(8) {
            down(&ui, x as f32, y as f32);
            up(&ui, x as f32, y as f32);
        }
    }
    assert!(!got.borrow().is_empty() && got.borrow().iter().all(|(w, _)| w == "pop.close"), "{:?}", got.borrow().iter().find(|(w, _)| w != "pop.close"));
}

/// The ink of the window pager's time blocks (more blocks lit, more ink).
fn window_blocks_ink(f: &[Rgb8Pixel]) -> usize {
    (PW_BLOCKS..PW_BLOCKS + 17).map(|y| (96..200).filter(|&x| f[y * 480 + x].r < 90 && f[y * 480 + x].g < 100).count()).sum()
}

/// Every press of the window pager's keys starts its time again: ▲ and ▼ that step, ▼ onto DISMISS and ▲ off it, and a
/// press at the first or the last that only buzzes. The time does not run out while one steps to DISMISS; left alone,
/// the window closes when its time is over.
#[test]
fn the_pager_window_keys_start_the_time_again() {
    let (ui, window, _rx, acts) = pager_window(&[("n_one", "First message", "Short text."), ("n_two", "Second message", "Short too.")], false);
    let keys = |ui: &AppWindow, k: usize| tap(ui, PW_X + [90.0, 188.0, 287.0][k], PW_Y + 241.0 + 24.5);
    let (up, down) = (0, 2);
    ui.set_pop_seconds(4.0);
    // ▲ at the first (a buzz), ▼ onto DISMISS, ▲ off it, ▼ onto it again, ▼ on to the second, ▼ onto its DISMISS, ▼ at the
    // last (a buzz): 3 s after each, the window is still there, its blocks lit again by each press
    let presses = [(up, "First message"), (down, "First message"), (up, "First message"), (down, "First message"), (down, "Second message"),
        (down, "Second message"), (down, "Second message")];
    keys(&ui, up);
    run(3000);
    for (i, (k, title)) in presses.into_iter().enumerate().skip(1) {
        let before = window_blocks_ink(&frame(&window));
        keys(&ui, k);
        run(100);
        let f = frame(&window);
        if i == 1 {
            keep(&f, "pager-window-time-again");
        }
        let after = window_blocks_ink(&f);
        assert!(after > before, "press {i}: the blocks' ink {before} → {after}, the time not started again");
        run(2900);
        assert!(ui.get_pop_on(), "press {i}: the time ran out");
        assert_eq!(ui.get_pop_note().title.as_str(), title, "press {i}");
    }
    assert!(!take(&acts).iter().any(|a| a.starts_with("pop.timeout")));
    // left alone: closed when the 4 s are over, the notification left unread (the test's clock moves in 16 ms steps, so
    // the window's 50 ms time steps come every 64 ms: its 4 s take about 5 s here)
    run(4000);
    assert!(!ui.get_pop_on(), "the window stayed");
    assert!(take(&acts).iter().any(|a| a.starts_with("pop.timeout")));
}

/// A PanelOS notification sent with "until answered" waits in the window until it is answered, also with the panel's
/// Until answered setting off: no time, a tap beside it only nudges it, and it comes to the front of the window. Once it
/// is answered the window's other notifications have their time again.
#[test]
fn a_notification_sent_until_answered_waits_in_the_window() {
    let (ui, _window, rx, acts) = info_page(0, "graphite", &[]);
    ui.set_page(0);
    run(400);
    let created = crate::pages::now() - 60;
    let note = |id: &str, until: bool| {
        serde_json::json!({ "id": id, "title": format!("Note {id}"), "message": "Someone is at the front door.", "created": created, "until_answered": until })
    };
    // the panel's setting off, 3 s
    ui.set_pop_until(false);
    ui.set_pop_seconds(3.0);
    // a notification without it: the window has its time
    crate::info::update_own(&ui, &serde_json::json!({ "notes": [note("b", false)] }));
    crate::info::pop(&ui, Some("po:b"));
    run(500);
    assert!(ui.get_pop_on() && !ui.get_pop_held());
    // one sent until answered comes to the front and holds the window
    crate::info::update_own(&ui, &serde_json::json!({ "notes": [note("a", true), note("b", false)] }));
    crate::info::pop(&ui, Some("po:a"));
    run(300);
    assert!(ui.get_pop_held(), "the window does not wait for it");
    assert_eq!((ui.get_pop_note().title.as_str(), ui.get_pop_index(), ui.get_pop_count()), ("Note a", 0, 2));
    run(5000);
    assert!(ui.get_pop_on(), "its time ran out");
    // a tap beside it only nudges it
    take(&acts);
    tap(&ui, 240.0, 470.0);
    run(500);
    assert!(take(&acts).is_empty());
    assert!(ui.get_pop_on());
    // OK answers it (read, the integration told): on to the other one, which has its time again
    crate::info::pop_act(&ui, "pop.ok", "");
    run(300);
    let (answers, _) = own_answers(&rx);
    assert!(answers.iter().any(|(id, answer, _)| id == "a" && answer == "ok"), "{answers:?}");
    assert_eq!(ui.get_pop_note().title.as_str(), "Note b");
    assert!(!ui.get_pop_held());
    run(2000);
    assert!(ui.get_pop_on());
    // (on the test's clock of 16 ms steps its 3 s take about 4 s)
    run(3000);
    assert!(!ui.get_pop_on(), "the other one's time did not run");
    // the panel's setting on: the window waits for every notification (as before)
    ui.set_pop_until(true);
    crate::info::update_own(&ui, &serde_json::json!({ "notes": [note("c", false)] }));
    crate::info::pop(&ui, Some("po:c"));
    run(5000);
    assert!(ui.get_pop_on() && !ui.get_pop_held());
}

/// Dismiss on a message that is not the last shows the next one in its place with its full time, in every look (before,
/// it had what was left of the dismissed one's time).
#[test]
fn the_message_after_a_dismissed_one_has_its_full_time() {
    let (ui, _window, _rx, _acts) = info_page(0, "graphite", &[("n_1", "One", "First text."), ("n_2", "Two", "Second text."), ("n_3", "Three", "Third text.")]);
    ui.set_page(0);
    run(400);
    for look in 0..4 {
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", look)])));
        crate::with_state(|s| {
            s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info", "variant": look }] }));
            crate::info::refresh(&ui, s);
        });
        ui.set_pop_until(false);
        ui.set_pop_seconds(3.0);
        for id in ["n_1", "n_2", "n_3"] {
            crate::info::pop(&ui, Some(id));
        }
        // (on the test's clock of 16 ms steps the window's 3 s take about 4 s)
        run(2500);
        assert!(ui.get_pop_on(), "look {look}");
        let first = ui.get_pop_note().title.to_string();
        crate::info::pop_act(&ui, "pop.dismiss", "");
        run(100);
        assert_eq!(ui.get_pop_index(), 0, "look {look}");
        assert_ne!(ui.get_pop_note().title.to_string(), first, "look {look}");
        run(2400);
        assert!(ui.get_pop_on(), "look {look}: the next one had only what was left of the time");
        run(2500);
        assert!(!ui.get_pop_on(), "look {look}: its time did not run out");
    }
}

/// The TV news story's text box (its #e9edf5 rows at x 20): its first and last row, and the runs of rows with text in it.
fn news_body(f: &[Rgb8Pixel]) -> (usize, usize, Vec<(usize, usize)>) {
    let ground = |p: &Rgb8Pixel| p.r.abs_diff(233) <= 3 && p.g.abs_diff(237) <= 3 && p.b.abs_diff(245) <= 3;
    let rows: Vec<usize> = (46..400).filter(|&y| ground(&f[y * 480 + 20])).collect();
    let (top, bottom) = (*rows.first().expect("no story text box"), *rows.last().unwrap());
    let mut lines = Vec::new();
    let mut start = None;
    for y in top..=bottom + 1 {
        let ink = y <= bottom && (32..448).any(|x| f[y * 480 + x].r < 140);
        match (ink, start) {
            (true, None) => start = Some(y),
            (false, Some(s)) => {
                lines.push((s, y - 1));
                start = None;
            }
            _ => {}
        }
    }
    (top, bottom, lines)
}

/// The TV news look's opened story shows its text from the beginning: a box of at least 52 px that grows upwards with
/// the text (its foot stays over the buttons), up to the lines that fit under the channel bug (before, a text of three
/// lines or more showed one line from its middle).
#[test]
fn the_news_story_shows_its_text_from_the_beginning() {
    let lines = |n: usize| (1..=n).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
    let prose = "Markdown link check: [Open PanelOS](/panelos/p/x) and **bold** text. A longer second sentence so the card has more \
        than two lines, and a third one after it so that it needs a few more lines than the old box had.";
    let word = "Supercalifragilisticexpialidociousandevenlongerthanthewholestorybox and then a few more words after it.";
    let notes = [lines(1), lines(2), lines(5), lines(12), prose.to_string(), word.to_string()];
    let list: Vec<(String, String, String)> = notes.iter().enumerate().map(|(i, m)| (format!("n_{i}"), format!("Story {i}"), m.clone())).collect();
    let refs: Vec<(&str, &str, &str)> = list.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect();
    let (ui, window, _rx, _acts) = info_page(3, "graphite", &refs);
    for i in 0..notes.len() {
        open_titled(&ui, &format!("Story {i}"));
        run(300);
        assert_eq!(ui.get_info_card_note().title.as_str(), format!("Story {i}"));
        let f = frame(&window);
        keep(&f, &format!("news-open-{i}"));
        let (top, bottom, text) = news_body(&f);
        // the foot stays where it was (y 342, over the buttons), the top under the channel bug (y 74)
        assert_eq!(bottom, 341, "story {i}: the box ends at {bottom}");
        assert!(top >= 86, "story {i}: the box reaches {top}, over the channel bug");
        // the text inside the box; from two lines on it starts at the top (its first line within the box's first 16 px)
        let (first, last) = (text.first().expect("no text").0, text.last().unwrap().1);
        assert!(first > top && last < bottom, "story {i}: text {first} … {last} outside the box {top} … {bottom}");
        assert!(text.len() == 1 || first - top <= 16, "story {i}: the text starts {} px into the box", first - top);
        match i {
            // one line: the old 52 px box, the line in its middle
            0 => {
                assert_eq!(bottom + 1 - top, 52);
                assert_eq!(text.len(), 1);
                assert!(((first + last) as f32 / 2.0 - (top + bottom) as f32 / 2.0).abs() <= 3.0, "the line not in the middle");
            }
            1 => {
                assert!(bottom + 1 - top <= 54, "two lines grow the box to {}", bottom + 1 - top);
                assert_eq!(text.len(), 2);
            }
            2 => assert_eq!(text.len(), 5, "five lines show {}", text.len()),
            // more than fit: seven lines (the last ends in "…")
            3 => assert_eq!(text.len(), 7, "a long text shows {} lines", text.len()),
            // the prose with a link and bold: four lines; the long word broken, then the words after it: two
            4 => assert_eq!(text.len(), 4, "the prose shows {} lines", text.len()),
            _ => assert_eq!(text.len(), 2, "the long word shows {} lines", text.len()),
        }
        crate::info::act(&ui, "info.close", "");
        run(300);
    }
}

/// The panel's own message about an update that failed shows as every notification does in the chosen mode: in the
/// window (with Dismiss), on the strip, and on the list in every mode (the window showed nothing before: the message
/// was not on the list the window takes its notifications from).
#[test]
fn the_panels_own_update_message_shows_like_every_notification() {
    let (ui, window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", 0)])));
    let title = "Update failed";
    let message = "PanelOS 0.1.1 did not start on this panel; the panel went back to 0.1.0.";
    let on_list = |ui: &AppWindow| {
        let notes = ui.get_info_notes();
        (0..notes.row_count()).filter_map(|i| notes.row_data(i)).find(|n| n.title.as_str() == title).map(|n| (n.message.to_string(), n.unread))
    };
    for kind in ["card", "strip", "off"] {
        crate::with_state(|s| {
            s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info" }], "popups": { "kind": kind, "sound": false } }));
        });
        crate::info::pop(&ui, None);
        ui.set_strip_on(false);
        crate::update_notice(&ui, title, message);
        run(1500);
        keep(&frame(&window), &format!("update-notice-{kind}"));
        match kind {
            "card" => {
                assert!(ui.get_pop_on(), "no window");
                assert_eq!((ui.get_pop_note().title.as_str(), ui.get_pop_note().message.as_str()), (title, message));
            }
            "strip" => {
                assert!(ui.get_strip_on() && !ui.get_pop_on(), "no strip");
                assert_eq!((ui.get_strip_title().as_str(), ui.get_strip_sub().as_str()), (title, message));
            }
            _ => assert!(!ui.get_pop_on() && !ui.get_strip_on(), "only in the list"),
        }
        assert_eq!(on_list(&ui), Some((message.to_string(), true)), "{kind}: not on the list, unread");
    }
    // Dismiss in the window: off the list (nothing in Home Assistant to dismiss), the window closes
    crate::with_state(|s| s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info" }], "popups": { "kind": "card", "sound": false } })));
    crate::update_notice(&ui, title, message);
    run(500);
    assert!(ui.get_pop_on());
    crate::info::pop_act(&ui, "pop.action", "0");
    run(500);
    assert!(!ui.get_pop_on());
    assert_eq!(on_list(&ui), None);
}

/// A Home Assistant notification's Markdown link reads as its text wherever the panel shows the message: the window,
/// the strip, the list and the opened notification.
#[test]
fn notification_links_read_as_their_text() {
    let (ui, _window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", 0)])));
    let want = "The update to PanelOS 0.1.0-t5 did not finish: PanelOS 0.1.0-t5 did not start on this panel. It runs PanelOS 0.1.0-t4. Open PanelOS";
    let config = |kind: &str| serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info" }], "popups": { "kind": kind, "sound": false } });
    // the window
    crate::with_state(|s| s.panel_config = Some(config("card")));
    crate::notes_changed(&ui, "added", &ha_failed_note());
    run(500);
    assert!(ui.get_pop_on());
    assert_eq!(ui.get_pop_note().message.as_str(), want);
    crate::info::pop(&ui, None);
    // the list and the opened notification
    let notes = ui.get_info_notes();
    assert_eq!(notes.row_data(0).map(|n| n.message.to_string()).as_deref(), Some(want));
    crate::info::act(&ui, "info.read", "0");
    assert_eq!(ui.get_info_card_note().message.as_str(), want);
    crate::info::act(&ui, "info.close", "");
    // the strip
    crate::with_state(|s| s.panel_config = Some(config("strip")));
    crate::notes_changed(&ui, "removed", &ha_failed_note());
    crate::notes_changed(&ui, "added", &ha_failed_note());
    run(200);
    assert!(ui.get_strip_on());
    assert_eq!(ui.get_strip_sub().as_str(), want);
}

/// The panel's own message about a failed update and Home Assistant's notification about the same failure are one
/// notification: while Home Assistant's is on the panel the panel's own is no second window, strip or list entry;
/// without it (offline) the panel's own shows; dismissing either clears both on the panel.
#[test]
fn the_update_failure_is_one_notification() {
    let (ui, _window) = start();
    crate::STATE.with(|s| *s.borrow_mut() = Some(test_state()));
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::pages::plain_slot("home", 0), crate::pages::plain_slot("info", 0)])));
    let set = |ui: &AppWindow, kind: &str| {
        crate::with_state(|s| {
            s.panel_config = Some(serde_json::json!({ "pages": [{ "kind": "home" }, { "kind": "info" }], "popups": { "kind": kind, "sound": false },
                "update_notification_id": "panelos_update_x" }));
            crate::info::refresh(ui, s);
        });
    };
    let titles = |ui: &AppWindow| {
        let notes = ui.get_info_notes();
        (0..notes.row_count()).filter_map(|i| notes.row_data(i)).map(|n| n.title.to_string()).collect::<Vec<_>>()
    };
    let own = "Update failed";
    let ha = "PanelOS update failed on Kitchen panel";
    let message = "PanelOS 0.1.0-t5 did not start on this panel; the panel went back to 0.1.0-t4.";
    set(&ui, "card");
    // without Home Assistant's (offline): the panel's own, in the window and on the list
    crate::update_notice(&ui, own, message);
    run(300);
    assert!(ui.get_pop_on());
    assert_eq!(ui.get_pop_note().title.as_str(), own);
    assert_eq!(titles(&ui), [own]);
    // Home Assistant's comes: in its place in the window, one entry on the list, no second window
    crate::notes_changed(&ui, "added", &ha_failed_note());
    run(300);
    assert!(ui.get_pop_on());
    assert_eq!((ui.get_pop_count(), ui.get_pop_note().title.as_str()), (1, ha));
    assert_eq!(titles(&ui), [ha]);
    assert_eq!(ui.get_info_unread(), 1);
    crate::info::pop(&ui, None);
    run(300);
    // the panel's own again while Home Assistant's is here (noted at a restart): Home Assistant's shows, still one entry
    crate::update_notice(&ui, own, message);
    run(300);
    assert!(ui.get_pop_on());
    assert_eq!((ui.get_pop_count(), ui.get_pop_note().title.as_str()), (1, ha));
    assert_eq!(titles(&ui), [ha]);
    // Dismiss in the window: Home Assistant's is dismissed there (it goes when Home Assistant says so), the panel's own
    // goes with it
    crate::info::pop_act(&ui, "pop.action", "0");
    crate::notes_changed(&ui, "removed", &ha_failed_note());
    run(300);
    assert!(!ui.get_pop_on());
    assert!(titles(&ui).is_empty(), "{:?}", titles(&ui));
    // strip: the panel's own while Home Assistant's is here shows Home Assistant's
    set(&ui, "strip");
    crate::notes_changed(&ui, "added", &ha_failed_note());
    ui.set_strip_on(false);
    crate::update_notice(&ui, own, message);
    run(200);
    assert!(ui.get_strip_on());
    assert_eq!(ui.get_strip_title().as_str(), ha);
    assert_eq!(titles(&ui), [ha]);
    // Home Assistant's dismissed elsewhere: the pair is cleared on the panel
    crate::notes_changed(&ui, "removed", &ha_failed_note());
    assert!(titles(&ui).is_empty(), "{:?}", titles(&ui));
    // the panel's own dismissed first (offline), then Home Assistant's about that failure comes: it goes too (no window)
    set(&ui, "card");
    crate::update_notice(&ui, own, message);
    run(300);
    crate::info::pop_act(&ui, "pop.action", "0");
    run(300);
    assert!(titles(&ui).is_empty());
    let late = serde_json::json!({ "panelos_update_x": { "notification_id": "panelos_update_x", "title": ha,
        "message": "The update to PanelOS 0.1.0-t6 did not finish: PanelOS 0.1.0-t6 did not start on this panel.", "created_at": "2030-01-01T00:00:00+00:00" } });
    crate::notes_changed(&ui, "added", &late);
    run(300);
    assert!(!ui.get_pop_on());
    assert!(titles(&ui).is_empty(), "{:?}", titles(&ui));
}

// ---------------------------------------------------------------- without the UI bundle

/// The test that runs in a child of this test program whose UI folder is empty (see below).
const NO_BUNDLE_TEST: &str = "ui_tests::without_the_ui_bundle_the_app_starts_and_draws_its_system_screens";
/// Set in that child.
const NO_BUNDLE_ENV: &str = "PANELOS_TEST_NO_UI_BUNDLE";

/// Lit pixels of a frame.
fn lit(buffer: &[Rgb8Pixel]) -> usize {
    buffer.iter().filter(|p| p.r > 40 || p.g > 40 || p.b > 40).count()
}

/// Runs `test` of this program again in a child that sees an empty folder at `dir` (an empty tmpfs over it in a
/// mount namespace of its own; without root, in a user namespace of its own first). Its output when it passed.
fn in_child_without(dir: &str, test: &str) -> String {
    use std::os::unix::process::CommandExt;
    let dir_c = std::ffi::CString::new(dir).unwrap();
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let uid_map = format!("0 {uid} 1").into_bytes();
    let gid_map = format!("0 {gid} 1").into_bytes();
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test, "--test-threads=1", "--nocapture"]).env(NO_BUNDLE_ENV, "1");
    // SAFETY: between fork and exec only system calls, on buffers made before the fork.
    unsafe {
        cmd.pre_exec(move || {
            fn put(path: &[u8], data: &[u8]) -> std::io::Result<()> {
                // SAFETY: plain open/write/close on a NUL-terminated path and a buffer of its length.
                let fd = unsafe { libc::open(path.as_ptr().cast(), libc::O_WRONLY) };
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
                unsafe { libc::close(fd) };
                if n != data.len() as isize {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            }
            if libc::unshare(libc::CLONE_NEWNS) != 0 {
                if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                put(b"/proc/self/setgroups\0", b"deny")?;
                put(b"/proc/self/uid_map\0", &uid_map)?;
                put(b"/proc/self/gid_map\0", &gid_map)?;
            }
            let none = std::ptr::null();
            if libc::mount(none, c"/".as_ptr(), none, libc::MS_REC | libc::MS_PRIVATE, std::ptr::null()) != 0
                || libc::mount(c"tmpfs".as_ptr(), dir_c.as_ptr(), c"tmpfs".as_ptr(), 0, std::ptr::null()) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let out = cmd.output().expect("the test program again, in a mount namespace of its own (root or user namespaces)");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{test} without {dir}:\n{text}");
    assert!(text.contains("1 passed"), "{test} did not run:\n{text}");
    text
}

/// The image's own app runs without the UI bundle (the stock Android kept: an update's first start, before it has
/// fetched its bundles): no font, picture or sound of the bundle is there. The UI must still start and draw its
/// screens (with the system font), not stop at the first file it misses.
#[test]
fn without_the_ui_bundle_the_app_starts_and_draws_its_system_screens() {
    let dir = env!("PANELOS_UI_PICTURES");
    if std::env::var_os(NO_BUNDLE_ENV).is_none() {
        let out = in_child_without(dir, NO_BUNDLE_TEST);
        assert!(out.contains("nspanel-app: fonts: 10 of 10 not in"), "{out}");
        return;
    }
    // here the UI folder is empty
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "{dir} is not empty in the child");
    let (ui, window) = start();
    // the start-up picture: the finished logo from the app's own layers
    assert!(crate::handover::set_layers(&ui));
    ui.set_intro_visible(true);
    ui.set_intro(true);
    run(50);
    let logo = frame(&window);
    keep(&logo, "nobundle-logo");
    assert!(lit(&logo) > 2000, "the logo: {} pixels lit", lit(&logo));
    ui.set_intro_visible(false);
    // the system screens, one by one
    let screens: [(&str, &dyn Fn(&AppWindow, bool)); 4] = [
        ("pairing", &|ui, on| ui.set_paired(!on)),
        ("setup", &|ui, on| ui.set_setup(on)),
        ("connecting", &|ui, on| ui.set_connecting(on)),
        ("offline", &|ui, on| ui.set_offline_cause(if on { 2 } else { 0 })),
    ];
    for (name, show) in screens {
        show(&ui, true);
        run(1200);
        let buffer = frame(&window);
        keep(&buffer, &format!("nobundle-{name}"));
        assert!(lit(&buffer) > 1500, "{name}: {} pixels lit", lit(&buffer));
        show(&ui, false);
        run(50);
    }
    fetch_screen_without_the_bundle(&ui, &window, &logo);
}

/// Lit pixels between two rows of a frame.
fn lit_rows(buffer: &[Rgb8Pixel], from: usize, to: usize) -> usize {
    lit(&buffer[from * 480..to * 480])
}

/// An update's first start without its bundles (the stock Android kept), on the real start path: the start-up
/// picture stays under the fetch screen instead of opening onto the plain pages, the app's frames count as on the
/// screen, and with that (Wi-Fi and Home Assistant up, no bundles mounted) the updater makes the new version the
/// default. Then the screen while the files come, and before the restart.
fn fetch_screen_without_the_bundle(ui: &AppWindow, window: &MinimalSoftwareWindow, logo: &[Rgb8Pixel]) {
    use crate::handover::{Intro, IntroStep};
    use crate::update::{FetchPhase, FetchScreen};
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    let start = |phase, fetched| FetchScreen { update_start: true, version: "0.1.1".into(), phase, fetched };
    ui.set_intro_visible(true);
    ui.set_intro(true);
    run(50);
    assert!(!crate::update::FIRST_FRAME.load(Ordering::SeqCst));
    let mut speed = crate::fetch_screen::Speed::default();
    assert!(crate::fetch_screen::refresh(ui, &mut speed, Some(start(FetchPhase::Starting, None))));
    run(100);
    // the logo is where the start-up picture has it (the waiting light dims the name only)
    let shown = frame(window);
    keep(&shown, "nobundle-fetch-starting");
    assert_eq!(lit_rows(&shown, 170, 240), lit_rows(logo, 170, 240), "the mark moved");
    assert!(lit_rows(&shown, 330, 480) > 800, "no lines under the logo: {}", lit_rows(&shown, 330, 480));
    assert_eq!(lit_rows(logo, 330, 480), 0, "the start-up picture has nothing there");
    // the start-up picture's steps, as the app's intro timer takes them (every 20 ms); the updater has not started
    let t0 = Instant::now();
    let mut intro = Intro::new(t0);
    let mut kept = None;
    for i in 0..200u64 {
        let step = intro.step(ui, t0 + Duration::from_millis(20 * i), i, ui.get_fetch_on(), false);
        assert_ne!(step, IntroStep::Opens, "the start-up picture opened onto the plain pages");
        if step == IntroStep::Kept {
            kept = Some(i);
        }
        run(20);
    }
    let kept = kept.expect("the app's frames never counted as on the screen");
    assert!(kept * 20 <= 400, "counted after {} ms", kept * 20);
    assert!(ui.get_intro() && ui.get_fetch_on());
    assert!(crate::update::FIRST_FRAME.load(Ordering::SeqCst));
    // the updater's health check with what the image's app reports
    assert_eq!(
        crate::update::tests::android_kept_first_start(crate::update::FIRST_FRAME.load(Ordering::SeqCst)),
        crate::update::State::Installed
    );
    // the files coming, then the restart
    crate::fetch_screen::refresh(ui, &mut speed, Some(start(FetchPhase::Fetching, Some((96_000_000, 229_000_000)))));
    assert_eq!(ui.get_fetch_line().as_str(), "Downloading its files: 41 % (96 of 229 MB)");
    run(700);
    let fetching = frame(window);
    keep(&fetching, "nobundle-fetch-downloading");
    assert!(lit_rows(&fetching, 330, 480) > 800);
    crate::fetch_screen::refresh(ui, &mut speed, Some(start(FetchPhase::Restarting, None)));
    run(100);
    keep(&frame(window), "nobundle-fetch-restarting");
    // done without a restart: the screen goes and the start-up picture opens as on any start
    crate::fetch_screen::refresh(ui, &mut speed, None);
    assert!(!ui.get_fetch_on());
    let t1 = t0 + Duration::from_secs(5);
    assert_eq!(intro.step(ui, t1, 1000, false, true), IntroStep::Opens);
    assert!(!ui.get_intro());
}

#[test]
fn without_the_fetch_screen_the_start_up_picture_waits_for_the_updater_at_most_3_s() {
    use crate::handover::{Intro, IntroStep};
    use std::time::Instant;
    let (ui, _window) = start();
    ui.set_intro_visible(true);
    ui.set_intro(true);
    let t0 = Instant::now();
    let mut intro = Intro::new(t0);
    let (mut opened, mut light) = (None, None);
    for i in 0..300u64 {
        if intro.step(&ui, t0 + Duration::from_millis(20 * i), i, false, false) == IntroStep::Opens {
            opened = Some(i * 20);
            break;
        }
        if ui.get_start_waiting() && light.is_none() {
            light = Some(i * 20);
        }
    }
    // held for the updater past 1 s: the waiting light ran, and it faded (200 ms) before the opening
    assert_eq!(light, Some(1000));
    assert_eq!(opened, Some(3200), "without word from the updater it opens after 3 s (and the light's fade)");
    // with the updater's word at once (as soon as the pages are drawn and 300 ms have passed)
    ui.set_intro(true);
    let mut intro = Intro::new(t0);
    let mut opened = None;
    for i in 0..200u64 {
        if intro.step(&ui, t0 + Duration::from_millis(20 * i), i, false, true) == IntroStep::Opens {
            opened = Some(i * 20);
            break;
        }
    }
    assert!(opened.is_some_and(|ms| ms <= 400), "{opened:?}");
}

/// The waiting light's band middle (x on the screen) on the name's rows `rows`: each lit pixel of the name (red over 100
/// at full brightness) shows 60 % + 40 % of a Gaussian of its distance from the band (14 px across a band slanted 15° are
/// 14.5 px along a row); the middle that fits best, to a quarter pixel.
fn band_middle(shot: &[Rgb8Pixel], full: &[Rgb8Pixel], rows: std::ops::Range<usize>) -> f32 {
    let sigma = 14.0 / 15f32.to_radians().cos();
    let lit: Vec<(f32, f32)> = rows
        .flat_map(|y| (100..400).map(move |x| (x, y)))
        .filter(|&(x, y)| full[y * 480 + x].r > 100)
        .map(|(x, y)| (x as f32 + 0.5, shot[y * 480 + x].r as f32 / full[y * 480 + x].r as f32))
        .collect();
    assert!(lit.len() > 200, "the name is not there ({} pixels)", lit.len());
    let misfit = |c: f32| lit.iter().map(|&(x, r)| (r - 0.6 - 0.4 * (-((x - c) / sigma).powi(2)).exp()).powi(2)).sum::<f32>();
    (0..1200).map(|i| 100.0 + i as f32 * 0.25).min_by(|a, b| misfit(*a).total_cmp(&misfit(*b))).unwrap()
}

/// The waiting light on the name, in the start-up picture held longer and on the fetch screen, is slanted like the boot
/// splash's band: 15° from vertical, its top ahead in the direction it runs. Its middle on the name's top rows (266 on
/// average) and bottom rows (293) about a pass's two thirds in: 27 rows apart, 7.2 px at 15°.
#[test]
fn the_waiting_light_is_slanted_like_the_boot_splash() {
    use crate::update::{FetchPhase, FetchScreen};
    let (ui, window) = start();
    assert!(crate::handover::set_layers(&ui));
    ui.set_intro_visible(true);
    ui.set_intro(true);
    run(50);
    let full = frame(&window);
    let slant = |name: &str| {
        let shot = frame(&window);
        keep(&shot, name);
        (band_middle(&shot, &full, 260..273), band_middle(&shot, &full, 287..300))
    };
    // the start-up picture held: the band about 1170 ms after the light came on (400 ms dimming, 770 ms of its pass)
    ui.set_start_waiting(true);
    run(1170);
    let (top, bottom) = slant("waiting-light-start");
    assert!((5.0..=9.5).contains(&(top - bottom)), "start-up picture: the band's middle at x {top} on the top rows, {bottom} on the bottom rows");
    ui.set_start_waiting(false);
    run(400);
    // the fetch screen over it
    let mut speed = crate::fetch_screen::Speed::default();
    let view = FetchScreen { update_start: true, version: "0.1.1".into(), phase: FetchPhase::Starting, fetched: None };
    assert!(crate::fetch_screen::refresh(&ui, &mut speed, Some(view)));
    // (the screen is made with its first frame; its light starts then)
    frame(&window);
    run(1170);
    let (top, bottom) = slant("waiting-light-fetch");
    assert!((5.0..=9.5).contains(&(top - bottom)), "fetch screen: the band's middle at x {top} on the top rows, {bottom} on the bottom rows");
    crate::fetch_screen::refresh(&ui, &mut speed, None);
}

// ---------------------------------------------------------------- the next event widget

/// The next event widget on a plain custom page: one row high it shows one event (without all-day events the next
/// timed one), higher it lists the coming events, as many as fit, wide and narrow.
#[test]
fn a_next_event_widget_lists_as_many_events_as_fit() {
    use crate::{HomeEvent, HomeInst, HomeItem, PageSlot};
    let (ui, window) = start();
    ui.set_pages(ModelRc::new(VecModel::from(vec![PageSlot { kind: "home".into(), theme: 9, layout: -1, cfg: 0, ..Default::default() }])));
    ui.set_page(0);
    let accent = slint::Color::from_rgb_u8(0xe5, 0x39, 0x35);
    let ev = |title: &str, time: &str, rel: &str| HomeEvent { title: title.into(), time: time.into(), rel: rel.into(), tint: accent };
    let all = vec![
        ev("Holiday", "All day", "now"),
        ev("Dentist", "09:00 – 09:45", "in 1 h 0 min"),
        ev("Lunch with a very long title that does not fit", "12:00 – 13:00", "in 4 h 0 min"),
        ev("Trip", "All day", "Tomorrow"),
        ev("Gym", "18:00 – 19:00", "Tomorrow"),
        ev("Concert", "20:00 – 22:00", "Friday"),
        ev("Market", "08:00 – 12:00", "Saturday"),
        ev("Brunch", "10:00 – 11:00", "Sunday"),
    ];
    let timed: Vec<HomeEvent> = all.iter().filter(|e| e.time.as_str() != "All day").cloned().collect();
    ui.set_home_inst(ModelRc::new(VecModel::from(vec![HomeInst {
        event: all[0].clone(),
        events: ModelRc::new(VecModel::from(all.clone())),
        timed: ModelRc::new(VecModel::from(timed)),
        ..Default::default()
    }])));
    let widget = |col, row, w, h, opts| HomeItem { kind: 3, col, row, w, h, style: 0, accent, weight: 600, tap: true, neon: false, opts, card: 0 };
    // rows: the cell height is 98 px from y 44
    let cases = [
        ("1x4", vec![widget(0, 0, 4, 1, 3)], 1),
        ("1x4-timed", vec![widget(0, 0, 4, 1, 3 | 4)], 1),
        ("2x4", vec![widget(0, 0, 4, 2, 3)], 3),
        ("3x4-timed", vec![widget(0, 0, 4, 3, 3 | 4)], 5),
        ("4x4", vec![widget(0, 0, 4, 4, 3)], 7),
        ("2x2-and-4x2", vec![widget(0, 0, 2, 2, 3), widget(2, 0, 2, 4, 1)], 0),
    ];
    for (name, items, _rows) in cases {
        ui.set_home_items(ModelRc::new(VecModel::from(items)));
        run(800);
        let shot = frame(&window);
        keep(&shot, &format!("event-widget-{name}"));
        assert!(lit_rows(&shot, 50, 130) > 300, "{name}: nothing drawn");
    }
    // two rows high: a second event under the first; one row: only one
    ui.set_home_items(ModelRc::new(VecModel::from(vec![widget(0, 0, 4, 2, 3)])));
    run(800);
    let two = frame(&window);
    assert!(lit_rows(&two, 150, 225) > 300, "the second row high widget lists one event only");
    ui.set_home_items(ModelRc::new(VecModel::from(vec![widget(0, 0, 4, 1, 3)])));
    run(800);
    let one = frame(&window);
    assert_eq!(lit_rows(&one, 150, 225), 0, "a one row widget is one row high");
}

// ---------------------------------------------------------------- the quick shade, pushed back up by its handle

/// The app on a clock page; the shade's open and close reach the window as the app's handler sets them.
fn shade_screen() -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let (ui, window) = start();
    let slots = vec![crate::pages::plain_slot("clock", 0)];
    ui.set_pages(ModelRc::new(VecModel::from(slots)));
    ui.set_page(0);
    let weak = ui.as_weak();
    ui.on_act(move |what, _| {
        let Some(ui) = weak.upgrade() else { return };
        match what.as_str() {
            "shade.open" => ui.set_set_view(1),
            "shade.close" => ui.set_set_view(0),
            _ => {}
        }
    });
    let weak = ui.as_weak();
    ui.global::<crate::Act>().on_act(move |what, _| {
        let Some(ui) = weak.upgrade() else { return };
        if what.as_str() == "shade.close" {
            ui.set_set_view(0);
        }
    });
    run(50);
    (ui, window)
}

/// A finger on the shade, the press told as the panel's touch screen tells it (a drag without a finger settles).
fn press(ui: &AppWindow, x: f32, y: f32) {
    ui.set_finger_down(true);
    down(ui, x, y);
}

fn lift(ui: &AppWindow, x: f32, y: f32) {
    up(ui, x, y);
    ui.set_finger_down(false);
}

/// A finger from (x, y0) to (x, y1) in `steps` moves 16 ms apart, then it lifts.
fn drag(ui: &AppWindow, x: f32, y0: f32, y1: f32, steps: u32) {
    press(ui, x, y0);
    run(16);
    for i in 1..=steps {
        slide(ui, x, y0 + (y1 - y0) * i as f32 / steps as f32);
        run(16);
    }
    lift(ui, x, y1);
}

/// The shade's handle line: 12 px above its bottom edge (202 px tall on its first step without timers or
/// notifications, 338 px on the second, 472 px with a full list on both).
const HANDLE_1: f32 = 190.0;
const HANDLE_2: f32 = 326.0;

/// Pulled down from the status bar and let go: the shade on its first step.
fn shade_open(ui: &AppWindow) {
    drag(ui, 240.0, 20.0, 260.0, 30);
    run(900);
    assert_eq!(ui.get_set_view(), 1, "the shade did not open");
    assert!((ui.get_shade_pos() - 1.0).abs() < 0.01, "not on the first step: {}", ui.get_shade_pos());
}

/// Open on the second step: the handle pulled on down from the first.
fn shade_open_second(ui: &AppWindow) {
    shade_open(ui);
    drag(ui, 240.0, HANDLE_1, HANDLE_1 + 150.0, 30);
    run(900);
    assert!((ui.get_shade_pos() - 2.0).abs() < 0.01, "not on the second step: {}", ui.get_shade_pos());
}

fn shade_closed(ui: &AppWindow) -> bool {
    ui.get_set_view() == 0 && ui.get_shade_pos() < 0.002
}

#[test]
fn a_flick_up_on_the_handle_folds_the_second_step_to_the_first() {
    let (ui, _window) = shade_screen();
    shade_open_second(&ui);
    // 60 px in 64 ms
    drag(&ui, 240.0, HANDLE_2, HANDLE_2 - 60.0, 4);
    run(900);
    assert_eq!(ui.get_set_view(), 1);
    assert!((ui.get_shade_pos() - 1.0).abs() < 0.01, "not on the first step: {}", ui.get_shade_pos());
    // a flick up from the first step closes it
    drag(&ui, 240.0, HANDLE_1, HANDLE_1 - 60.0, 4);
    run(900);
    assert!(shade_closed(&ui), "still open: view {} at {}", ui.get_set_view(), ui.get_shade_pos());
}

#[test]
fn a_full_push_up_on_the_handle_closes_the_shade() {
    let (ui, _window) = shade_screen();
    shade_open_second(&ui);
    // slowly, all the way up; the shade follows the finger meanwhile
    press(&ui, 240.0, HANDLE_2);
    run(16);
    let mut last = 2.0;
    for i in 1..=60 {
        slide(&ui, 240.0, HANDLE_2 - (HANDLE_2 - 10.0) * i as f32 / 60.0);
        run(16);
        let p = ui.get_shade_pos();
        assert!(p <= last + 0.001, "the shade went down while pushed up ({last} → {p})");
        last = p;
    }
    assert!(last < 0.3, "the shade did not follow the finger up: {last}");
    run(200);
    lift(&ui, 240.0, 10.0);
    run(900);
    assert!(shade_closed(&ui), "still open: view {} at {}", ui.get_set_view(), ui.get_shade_pos());
    // from the first step too
    shade_open(&ui);
    drag(&ui, 240.0, HANDLE_1, 10.0, 60);
    run(900);
    assert!(shade_closed(&ui), "still open: view {} at {}", ui.get_set_view(), ui.get_shade_pos());
}

#[test]
fn a_flick_up_past_the_first_step_closes_the_shade() {
    let (ui, _window) = shade_screen();
    shade_open_second(&ui);
    // 176 px in 128 ms: past the first step's height
    drag(&ui, 240.0, HANDLE_2, HANDLE_2 - 176.0, 8);
    run(900);
    assert!(shade_closed(&ui), "still open: view {} at {}", ui.get_set_view(), ui.get_shade_pos());
}

#[test]
fn a_drag_in_the_notification_list_scrolls_it_and_leaves_the_shade_open() {
    let (ui, window) = shade_screen();
    let notes: Vec<crate::InfoNote> = (0..6)
        .map(|i| crate::InfoNote { title: format!("Note {i}").into(), message: "Message".into(), when: "now".into(), ..Default::default() })
        .collect();
    ui.set_info_notes(ModelRc::new(VecModel::from(notes)));
    run(50);
    shade_open(&ui);
    let before = frame(&window);
    // up and down in the list (126 px more than it shows), slowly and as a flick
    for (from, to, steps) in [(420.0, 160.0, 40), (160.0, 260.0, 20), (420.0, 300.0, 4), (380.0, 160.0, 6)] {
        drag(&ui, 240.0, from, to, steps);
        run(900);
        assert_eq!(ui.get_set_view(), 1, "a drag from {from} to {to} closed the shade");
        assert!((ui.get_shade_pos() - 1.0).abs() < 0.01, "a drag from {from} to {to} moved the shade: {}", ui.get_shade_pos());
        if from == 420.0 && to == 160.0 {
            let scrolled = frame(&window);
            keep(&scrolled, "shade-list-scrolled");
            assert!(before[60 * 480..440 * 480] != scrolled[60 * 480..440 * 480], "the list did not scroll");
        }
    }
    // the handle still closes it (472 px tall with the full list)
    drag(&ui, 240.0, 460.0, 10.0, 60);
    run(900);
    assert!(shade_closed(&ui), "still open: view {} at {}", ui.get_set_view(), ui.get_shade_pos());
}
