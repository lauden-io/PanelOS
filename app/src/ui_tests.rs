//! The compiled UI driven as a finger would drive it: the software renderer, a window of the panel's size and a clock
//! of the test's own (timers and animations run only when the test moves it on).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

use crate::AppWindow;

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
