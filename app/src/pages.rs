//! What the pages show, from Home Assistant: the page list, the clock, the
//! living weather (condition → mood, rain, wind, the real sun and moon), the
//! home widgets, music, timers and the people at home.

use std::collections::HashMap;

use serde_json::Value;
use slint::{Color, Model, ModelRc, SharedString, VecModel};

use crate::ha::EntityState;
use crate::{ClockData, HomeItem, HomeMusic, PageSlot, Person, TimerInfo, TimerItem, WeatherData, WeatherDay, WeatherHour};

// ---------------------------------------------------------------- time helpers

pub fn now() -> i64 {
    // SAFETY: time(NULL).
    unsafe { libc::time(std::ptr::null_mut()) as i64 }
}

pub fn local_format(epoch: i64, pattern: &str) -> String {
    // SAFETY: localtime_r/strftime on local buffers.
    unsafe {
        let t = epoch as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let mut buf = [0u8; 64];
        let pattern = std::ffi::CString::new(pattern).unwrap();
        let n = libc::strftime(buf.as_mut_ptr().cast(), buf.len(), pattern.as_ptr(), &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

/// The same with the fraction of the second ("…T14:00:00.250+01:00" → ….25).
pub fn parse_iso_f(s: &str) -> Option<f64> {
    let whole = parse_iso(s)? as f64;
    let frac = s
        .get(19..)
        .filter(|r| r.starts_with('.'))
        .map(|r| r[1..].chars().take_while(char::is_ascii_digit).collect::<String>())
        .filter(|d| !d.is_empty())
        .and_then(|d| format!("0.{d}").parse::<f64>().ok())
        .unwrap_or(0.0);
    Some(whole + frac)
}

/// Seconds since the epoch, to the microsecond.
pub fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// A player that has a track to show: playing, paused, buffering, or idle with its track still there
/// (some players stop instead of pausing: their pause shows as idle with the title kept).
pub fn shows_track(p: &EntityState) -> bool {
    matches!(p.state.as_str(), "playing" | "paused" | "buffering")
        || (p.state == "idle" && p.attrs.get("media_title").and_then(Value::as_str).is_some_and(|t| !t.is_empty()))
}

/// Seconds since the epoch of an ISO 8601 time ("2026-11-15T14:00:00+01:00").
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> { s.get(from..from + len)?.parse().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi) = if b.len() >= 16 { (num(11, 2)?, num(14, 2)?) } else { (0, 0) };
    let sec = num(17, 2).unwrap_or(0);
    let mut i = 19;
    while i < b.len() && (b[i] == b'.' || b[i].is_ascii_digit()) {
        i += 1;
    }
    let offset = match b.get(i) {
        Some(b'+') | Some(b'-') => {
            let sign = if b[i] == b'-' { -1 } else { 1 };
            sign * (num(i + 1, 2)? * 3600 + num(i + 4, 2).unwrap_or(0) * 60)
        }
        _ => 0,
    };
    // Days from civil (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + sec - offset)
}

fn attr<'a>(st: &'a EntityState, key: &str) -> Option<&'a Value> {
    st.attrs.get(key)
}

fn attr_f64(st: &EntityState, key: &str) -> Option<f64> {
    attr(st, key).and_then(Value::as_f64)
}

fn attr_str<'a>(st: &'a EntityState, key: &str) -> Option<&'a str> {
    attr(st, key).and_then(Value::as_str)
}

fn glyph(name: &str) -> SharedString {
    crate::icons::glyph(name).map(|c| c.to_string()).unwrap_or_default().into()
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// A new model for the UI's property (or struct field) `name`. A new model builds every element of its `for` again,
/// so the development build counts them for the frame statistics: on a still screen none is made.
pub fn new_model<T: Clone + 'static>(name: &'static str, rows: Vec<T>) -> ModelRc<T> {
    crate::dev::model_set(name);
    ModelRc::new(VecModel::from(rows))
}

/// A row type's own name ("HomeInst"), for the development counts of models given by type.
fn row_name<T>() -> &'static str {
    std::any::type_name::<T>().rsplit("::").next().unwrap_or("")
}

// ---------------------------------------------------------------- pages

/// A page's own background (options.theme 0..9), if it has one.
fn own_theme(page: &Value) -> Option<i32> {
    page.get("options").and_then(|o| o.get("theme")).and_then(Value::as_i64).map(|t| t.clamp(0, 9) as i32)
}

/// Whether a page shows a widget layout of its own (an index into `home_layouts`): the custom pages after the first
/// that have their own widgets (the first one's are `home_items`), and every weather details page that has its own
/// (one without shows the panel's weather widgets, `weather_items`). `homes_before`: custom pages before this one.
fn has_own_layout(page: &Value, homes_before: usize) -> bool {
    let has_items = page.get("options").and_then(|o| o.get("items")).and_then(Value::as_array).is_some();
    match page.get("kind").and_then(Value::as_str) {
        Some("home") => has_items && homes_before > 0,
        Some("weather") => has_items,
        _ => false,
    }
}

/// The pages of the integration's list that the panel knows, in their order.
fn known_pages(config: Option<&Value>) -> Vec<&Value> {
    config_pages(config).into_iter().map(|(_, p)| p).collect()
}

/// The pages of the integration's list that the panel knows, each with its place in that list (the index
/// `panelos/page_set` names; the list may hold kinds the panel does not know).
pub fn config_pages(config: Option<&Value>) -> Vec<(usize, &Value)> {
    config
        .and_then(|c| c.get("pages"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter().enumerate().filter(|(_, p)| p.get("kind").and_then(Value::as_str).is_some_and(|k| KINDS.contains(&k))).collect()
        })
        .unwrap_or_default()
}

/// Every page of `kind`, in the list's order: the place of each here is its instance number (`PageSlot.n`, the row
/// of the kind's per-page data); with its place in the integration's list.
pub fn kind_pages<'a>(config: Option<&'a Value>, kind: &str) -> Vec<(usize, &'a Value)> {
    config_pages(config).into_iter().filter(|(_, p)| p.get("kind").and_then(Value::as_str) == Some(kind)).collect()
}

/// A page's entities (the integration's page list).
pub fn entities_of(page: &Value) -> Vec<String> {
    page.get("entities").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// One of a page's options.
pub fn option_of<'a>(page: &'a Value, key: &str) -> Option<&'a Value> {
    page.get("options")?.get(key)
}

/// A page's look.
pub fn variant_of(page: &Value) -> i32 {
    page.get("variant").and_then(Value::as_i64).unwrap_or(0) as i32
}

/// The page of `kind` the panel acts on, as a place among `slots`: the page on screen when it is of that kind (a tap
/// always comes from the page on screen), else the first page of the kind. A request that goes to a page of a kind
/// (a ring, a shown view, the status bar's marks) goes to the same one: it stays on the page on screen.
pub fn acting_slot(slots: &[PageSlot], page: usize, kind: &str) -> Option<usize> {
    if slots.get(page).is_some_and(|p| p.kind == kind) {
        return Some(page);
    }
    slots.iter().position(|p| p.kind == kind)
}

/// A page's own slot: the per-page data's row (`n`) and the place in the integration's list (`cfg`).
fn slot_of(kind: &str, p: &Value, cfg: usize, n: usize, first_home_theme: i32) -> PageSlot {
    let opts = p.get("options");
    PageSlot {
        kind: kind.into(),
        variant: variant_of(p),
        theme: match kind {
            "home" => own_theme(p).unwrap_or(-1),
            "weather" => own_theme(p).unwrap_or(first_home_theme),
            _ => -1,
        },
        layout: -1,
        // drawn, line and plain backgrounds: the panel's setting, or always light / dark
        light: match opts.and_then(|o| o.get("light")).and_then(Value::as_str) {
            Some("light") => 1,
            Some("dark") => 2,
            _ => 0,
        },
        n: n as i32,
        cfg: cfg as i32,
    }
}

/// A slot of a page that is not on the integration's list (the panel's own list, a temporary page): the kind's first
/// page data.
pub fn plain_slot(kind: &str, variant: i32) -> PageSlot {
    PageSlot { kind: kind.into(), variant, theme: -1, layout: -1, light: 0, n: 0, cfg: -1 }
}

/// The pages in their order. Until the integration sets a list: the home page
/// (living weather + widgets), the weather, music and timers.
pub fn page_slots(config: Option<&Value>) -> Vec<PageSlot> {
    // a weather details page without a background of its own has the first custom page's
    let first_home_theme = known_pages(config).into_iter().find(|p| p.get("kind").and_then(Value::as_str) == Some("home")).and_then(own_theme).unwrap_or(-1);
    let mut seen: HashMap<String, usize> = HashMap::new();
    let list: Vec<PageSlot> = config_pages(config)
        .into_iter()
        .filter_map(|(cfg, p)| {
            let kind = p.get("kind").and_then(Value::as_str)?;
            let n = seen.entry(kind.to_string()).or_insert(0);
            let slot = slot_of(kind, p, cfg, *n, first_home_theme);
            *n += 1;
            Some(slot)
        })
        .collect();
    if !list.is_empty() {
        // the pages with widgets of their own: their layout's index
        let mut n = 0;
        let mut list = list;
        let mut homes = 0;
        for (slot, p) in list.iter_mut().zip(known_pages(config)) {
            if has_own_layout(p, homes) {
                slot.layout = n;
                n += 1;
            }
            if slot.kind == "home" {
                homes += 1;
            }
        }
        return list;
    }
    ["home", "weather", "music", "timers"].iter().map(|k| plain_slot(k, 0)).collect()
}

/// The pages of a kind as the per-page data is made from them: each row's page (None for the row of a kind without a
/// page), cloned out of the settings.
pub fn inst_pages(config: Option<&Value>, kind: &str) -> Vec<(Option<usize>, Value)> {
    let list: Vec<(Option<usize>, Value)> = kind_pages(config, kind).into_iter().map(|(cfg, p)| (Some(cfg), p.clone())).collect();
    if list.is_empty() {
        vec![(None, Value::Null)]
    } else {
        list
    }
}

/// Row `n` of a kind's per-page data, changed by `f` (rows added up to it as needed); set only when it changed, so the
/// other pages of the kind are not touched. `set` takes a new model when the property has none of its own yet.
pub fn with_inst<T: Clone + Default + PartialEq + 'static>(m: ModelRc<T>, set: impl FnOnce(ModelRc<T>), n: usize, f: impl FnOnce(&mut T)) {
    let m = if m.as_any().downcast_ref::<VecModel<T>>().is_some() {
        m
    } else {
        let fresh = new_model(row_name::<T>(), Vec::new());
        set(fresh.clone());
        fresh
    };
    let Some(v) = m.as_any().downcast_ref::<VecModel<T>>() else { return };
    crate::dev::rows_added(row_name::<T>(), (n + 1).saturating_sub(v.row_count()));
    while v.row_count() <= n {
        v.push(T::default());
    }
    let Some(old) = v.row_data(n) else { return };
    let mut row = old.clone();
    f(&mut row);
    if row != old {
        v.set_row_data(n, row);
    }
}

/// A kind's per-page data keeps `count` rows (the rows of pages that went are dropped).
pub fn keep_insts<T: Clone + 'static>(m: &ModelRc<T>, count: usize) {
    if let Some(v) = m.as_any().downcast_ref::<VecModel<T>>() {
        while v.row_count() > count {
            v.remove(v.row_count() - 1);
        }
    }
}

/// Row `n` of a kind's per-page data (the defaults when it has none).
pub fn inst<T: Clone + Default + 'static>(m: &ModelRc<T>, n: usize) -> T {
    m.row_data(n).unwrap_or_default()
}

/// The widget layouts of the pages that have their own (see `has_own_layout`), in page order.
pub fn home_layouts(config: Option<&Value>, accent: Color) -> Vec<Vec<HomeItem>> {
    let mut out = Vec::new();
    let mut homes = 0;
    for p in known_pages(config) {
        let weather = p.get("kind").and_then(Value::as_str) == Some("weather");
        if has_own_layout(p, homes) {
            let o = &p["options"];
            let items = items_from(o["items"].as_array().map(Vec::as_slice).unwrap_or_default(), accent, page_neon(o));
            out.push(if weather { weather_only(items) } else { items });
        }
        if p.get("kind").and_then(Value::as_str) == Some("home") {
            homes += 1;
        }
    }
    out
}

/// The widget kinds of the weather details page: weather now, the forecast curve, the hourly and daily forecasts and
/// the weather details.
pub const WEATHER_WIDGETS: [i32; 5] = [2, 4, 5, 6, 11];

/// A weather details page's widgets: the weather ones only, and none opens anything (they are on the page they would
/// open).
fn weather_only(items: Vec<HomeItem>) -> Vec<HomeItem> {
    items.into_iter().filter(|i| WEATHER_WIDGETS.contains(&i.kind)).map(|i| HomeItem { tap: false, ..i }).collect()
}

/// The weather details page's widgets until it has its own: the weather now (condition, high and low, feels like),
/// the details (wind, humidity, chance of rain, the sun's times), the hourly and the daily forecast with the chance
/// of rain, one row each.
pub fn weather_items(accent: Color) -> Vec<HomeItem> {
    let item = |kind: i32, row: i32, opts: i32| HomeItem { kind, col: 0, row, w: 4, h: 1, style: 0, accent, weight: 600, tap: false, neon: true, opts, card: 0 };
    vec![item(2, 0, 1 | 2 | 8), item(11, 1, 15), item(5, 2, 1), item(6, 3, 1)]
}

/// The page's old neon setting (one switch for every widget): the default of a widget without its own.
fn page_neon(options: &Value) -> bool {
    options.get("neon").and_then(Value::as_bool).unwrap_or(true)
}

fn items_from(a: &[Value], accent: Color, neon: bool) -> Vec<HomeItem> {
    a.iter()
        .map(|i| {
            let n = |k: &str, d: i64| i.get(k).and_then(Value::as_i64).unwrap_or(d) as i32;
            HomeItem {
                kind: n("kind", 0),
                col: n("col", 0),
                row: n("row", 0),
                w: n("w", 4),
                h: n("h", 1),
                // the sensor widget: its sensor's place in the page's sensor list; the People widget: its group in
                // the People list
                style: match n("kind", 0) {
                    8 => crate::home_edit::sensor_slot(i),
                    10 => crate::home_edit::people_slot(i),
                    _ => n("style", 0),
                },
                accent: i.get("accent").and_then(Value::as_str).and_then(parse_color).unwrap_or(accent),
                weight: n("weight", 600),
                tap: i.get("tap").and_then(Value::as_bool).unwrap_or(true),
                // neon letters on the synthwave background, each widget its own
                neon: i.get("neon").and_then(Value::as_bool).unwrap_or(neon),
                // the next event widget: without all-day events when its `all_day` is off (bit 4; on when missing)
                opts: n("opts", 0) | if n("kind", 0) == 3 && i.get("all_day").and_then(Value::as_bool) == Some(false) { 4 } else { 0 },
                // the integration's background (-1 = the widget's own card, 0..100 %)
                card: i.get("bg").and_then(Value::as_i64).filter(|b| (0..=100).contains(b)).map_or(0, |b| b as i32 + 1),
            }
        })
        .collect()
}

/// Every page kind the panel can show.
pub const KINDS: &[&str] = &["home", "weather", "clock", "music", "timers", "thermostat", "quick", "camera", "calendar", "todo", "info"];

// ---------------------------------------------------------------- clock

/// The clock as the clock faces and widgets use it; `seconds` moves smoothly
/// on the panel (the app sets it once a second, the UI interpolates).
pub fn clock_data(weather: &WeatherData, next: &str, prev_digits: &[String; 4], flip: f32) -> (ClockData, [String; 4]) {
    if !crate::clock::valid() {
        let d = ["-".to_string(), "-".to_string(), "-".to_string(), "-".to_string()];
        let data = ClockData {
            hh: "--".into(),
            mm: "--".into(),
            th: "--".into(),
            d1: "-".into(),
            d2: "-".into(),
            d3: "-".into(),
            d4: "-".into(),
            o1: "-".into(),
            o2: "-".into(),
            o3: "-".into(),
            o4: "-".into(),
            flip: 1.0,
            ..Default::default()
        };
        return (data, d);
    }
    let t = now();
    let hh = local_format(t, "%H");
    let mm = local_format(t, "%M");
    let sec: f32 = local_format(t, "%S").parse().unwrap_or(0.0);
    // the digital faces show the hour in the panel's time format (12-hour: no leading zero, a blank first card)
    let (th, ampm) = crate::clock::face_hour(hh.parse().unwrap_or(0));
    let lead = if th.len() == 2 { th[0..1].to_string() } else { String::new() };
    let digits: [String; 4] = [lead, th[th.len() - 1..].to_string(), mm[0..1].to_string(), mm[1..2].to_string()];
    let data = ClockData {
        hh: hh.clone().into(),
        mm: mm.clone().into(),
        th: th.into(),
        ampm: ampm.into(),
        seconds: sec,
        date: local_format(t, "%A, %e %B").split_whitespace().collect::<Vec<_>>().join(" ").into(),
        weekday: local_format(t, "%a").to_uppercase().into(),
        day: local_format(t, "%e").trim().to_string().into(),
        weather_icon: weather.icon.clone(),
        temperature: weather.temperature.clone(),
        condition: weather.condition.clone(),
        high_low: weather.high_low.clone(),
        next: next.into(),
        lcd_day: local_format(t, "%a").to_uppercase().chars().take(2).collect::<String>().into(),
        lcd_date: format!("{}-{}", local_format(t, "%m").trim_start_matches('0'), local_format(t, "%e").trim()).into(),
        d1: digits[0].clone().into(),
        d2: digits[1].clone().into(),
        d3: digits[2].clone().into(),
        d4: digits[3].clone().into(),
        o1: prev_digits[0].clone().into(),
        o2: prev_digits[1].clone().into(),
        o3: prev_digits[2].clone().into(),
        o4: prev_digits[3].clone().into(),
        flip,
    };
    (data, digits)
}

// ---------------------------------------------------------------- weather

/// The living icon's frames for a condition (spec M12): the frame count and the motion kind (see WxIcons in home.slint).
pub fn wx_motion(condition: &str) -> (&'static str, usize, i32) {
    match condition {
        "sunny" => ("sunny", 2, 1),
        "clear-night" => ("clear-night", 2, 2),
        "rainy" | "pouring" | "hail" => (condition_static(condition), 3, 3),
        "snowy" | "snowy-rainy" => (condition_static(condition), 3, 4),
        "lightning" => ("lightning", 2, 5),
        "lightning-rainy" => ("lightning-rainy", 4, 7),
        _ => ("", 0, 6),
    }
}

fn condition_static(c: &str) -> &'static str {
    match c {
        "rainy" => "rainy",
        "pouring" => "pouring",
        "hail" => "hail",
        "snowy" => "snowy",
        _ => "snowy-rainy",
    }
}

pub fn weather_icon(condition: &str) -> &'static str {
    match condition {
        "clear-night" => "weather-night",
        "cloudy" => "weather-cloudy",
        "fog" => "weather-fog",
        "hail" => "weather-hail",
        "lightning" => "weather-lightning",
        "lightning-rainy" => "weather-lightning-rainy",
        "partlycloudy" => "weather-partly-cloudy",
        "pouring" => "weather-pouring",
        "rainy" => "weather-rainy",
        "snowy" => "weather-snowy",
        "snowy-rainy" => "weather-snowy-rainy",
        "sunny" => "weather-sunny",
        "windy" => "weather-windy",
        "windy-variant" => "weather-windy-variant",
        _ => "weather-cloudy",
    }
}

pub fn condition_text(state: &str) -> String {
    match state {
        "partlycloudy" => "Partly cloudy".into(),
        "clear-night" => "Clear".into(),
        "lightning" => "Thunder".into(),
        "lightning-rainy" => "Thunderstorm".into(),
        "snowy-rainy" => "Sleet".into(),
        "windy-variant" => "Windy".into(),
        "pouring" => "Pouring".into(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
    }
}

/// The photo's mood for a Home Assistant condition (day moods; with the real
/// sun the photo turns to its night counterpart by the sun's elevation) and
/// the rain over it (0 from the mood, 1 drizzle, 2 rain, 3 pouring).
pub fn mood_for(condition: &str) -> (i32, i32) {
    match condition {
        "sunny" => (0, 0),
        "partlycloudy" => (1, 0),
        "cloudy" => (2, 0),
        "rainy" => (3, 2),
        "pouring" => (3, 3),
        "snowy" | "snowy-rainy" => (4, 0),
        "fog" => (5, 0),
        "windy" | "windy-variant" => (6, 0),
        "clear-night" => (7, 0),
        "lightning" => (8, 0),
        "lightning-rainy" => (8, 2),
        "hail" => (8, 3),
        "exceptional" => (9, 0),
        _ => (2, 0),
    }
}

/// The moon seen from (lat, lon) at `t`: azimuth (from north, clockwise) and
/// elevation in degrees, and the phase (0 new, 0.5 full). Low-precision
/// formulas (about a degree), enough for a picture of the sky.
pub fn moon(lat: f64, lon: f64, t: i64) -> (f64, f64, f64) {
    let rad = std::f64::consts::PI / 180.0;
    let d = t as f64 / 86400.0 + 2440587.5 - 2451545.0;
    let e = rad * 23.4397;
    let l0 = rad * (218.316 + 13.176396 * d);
    let m = rad * (134.963 + 13.064993 * d);
    let f = rad * (93.272 + 13.229350 * d);
    let l = l0 + rad * 6.289 * m.sin();
    let b = rad * 5.128 * f.sin();
    let ra = (l.sin() * e.cos() - b.tan() * e.sin()).atan2(l.cos());
    let dec = (b.sin() * e.cos() + b.cos() * e.sin() * l.sin()).asin();
    let lw = rad * -lon;
    let phi = rad * lat;
    let sidereal = rad * (280.16 + 360.9856235 * d) - lw;
    let h = sidereal - ra;
    let alt = (phi.sin() * dec.sin() + phi.cos() * dec.cos() * h.cos()).asin();
    let az_south = h.sin().atan2(h.cos() * phi.sin() - dec.tan() * phi.cos());
    let az = (az_south / rad + 180.0).rem_euclid(360.0);
    // Phase from the synodic month (new moon 2000-01-06 18:14 UTC).
    let phase = ((d + 2451545.0 - 2451550.26) / 29.530588853).rem_euclid(1.0);
    (az, alt / rad, phase)
}

pub struct WeatherInput<'a> {
    pub states: &'a HashMap<String, EntityState>,
    pub entity: &'a str,
    pub hourly: &'a [Value],
    pub daily: &'a [Value],
    /// Photo / drawn theme (0..7), 8 = the Fast Lane scene.
    pub theme: i32,
}

pub fn weather_data(w: &WeatherInput) -> WeatherData {
    let mut data = WeatherData { theme: w.theme, real_sun: true, sun_az: 180.0, sun_el: 40.0, moon_el: -30.0, moon_phase: 0.5, ..Default::default() };
    if let Some(sun) = w.states.get("sun.sun") {
        data.sun_az = attr_f64(sun, "azimuth").unwrap_or(180.0) as f32;
        data.sun_el = attr_f64(sun, "elevation").unwrap_or(40.0) as f32;
        data.sunrise = attr_str(sun, "next_rising").and_then(parse_iso).map(crate::clock::local_hm).unwrap_or_default().into();
        data.sunset = attr_str(sun, "next_setting").and_then(parse_iso).map(crate::clock::local_hm).unwrap_or_default().into();
    }
    if let Some(home) = w.states.get("zone.home") {
        if let (Some(lat), Some(lon)) = (attr_f64(home, "latitude"), attr_f64(home, "longitude")) {
            let (az, el, phase) = moon(lat, lon, now());
            data.moon_az = az as f32;
            data.moon_el = el as f32;
            data.moon_phase = phase as f32;
        }
    }
    let Some(st) = w.states.get(w.entity) else {
        data.mood = 2;
        return data;
    };
    let cond = st.state.as_str();
    let (mood, rain) = mood_for(cond);
    data.mood = mood;
    data.rain = rain;
    data.icon = glyph(weather_icon(cond));
    data.condition = condition_text(cond).into();
    let unit = attr_str(st, "temperature_unit").unwrap_or("°C");
    let deg = |v: f64| format!("{}°", v.round() as i64);
    if let Some(t) = attr_f64(st, "temperature") {
        data.temperature = deg(t).into();
    }
    if let Some(t) = attr_f64(st, "apparent_temperature") {
        data.feels = format!("Feels like {}", deg(t)).into();
    }
    let speed_unit = attr_str(st, "wind_speed_unit").unwrap_or("km/h");
    let to_kmh = |v: f64| match speed_unit {
        "m/s" => v * 3.6,
        "mph" => v * 1.609,
        "kn" => v * 1.852,
        _ => v,
    };
    if let Some(v) = attr_f64(st, "wind_speed") {
        data.wind = format!("{} {speed_unit}", v.round() as i64).into();
        data.wind_kmh = to_kmh(v) as f32;
    }
    data.gust_kmh = attr_f64(st, "wind_gust_speed").map(to_kmh).unwrap_or(data.wind_kmh as f64 * 1.4) as f32;
    if let Some(h) = attr_f64(st, "humidity") {
        data.humidity = format!("{} %", h.round() as i64).into();
    }
    let _ = unit;
    // Hours and days from the forecasts.
    let t_now = now();
    let hours: Vec<WeatherHour> = w
        .hourly
        .iter()
        .filter(|f| f.get("datetime").and_then(Value::as_str).and_then(parse_iso).is_some_and(|t| t + 3600 > t_now))
        .take(12)
        .map(|f| {
            let t = f.get("datetime").and_then(Value::as_str).and_then(parse_iso).unwrap_or(t_now);
            WeatherHour {
                label: crate::clock::hour_label(local_format(t, "%H").parse().unwrap_or(0)).into(),
                icon: glyph(weather_icon(f.get("condition").and_then(Value::as_str).unwrap_or(""))),
                temp: f.get("temperature").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                precip: f.get("precipitation_probability").and_then(Value::as_f64).unwrap_or(0.0).round() as i32,
            }
        })
        .collect();
    if let Some(p) = hours.first() {
        data.precip = format!("{} %", p.precip).into();
    }
    let days: Vec<WeatherDay> = w
        .daily
        .iter()
        .take(7)
        .map(|f| {
            let t = f.get("datetime").and_then(Value::as_str).and_then(parse_iso).unwrap_or(t_now);
            let today = local_format(t, "%Y%m%d") == local_format(t_now, "%Y%m%d");
            WeatherDay {
                label: if today { "Today".into() } else { local_format(t, "%a").into() },
                icon: glyph(weather_icon(f.get("condition").and_then(Value::as_str).unwrap_or(""))),
                high: f.get("temperature").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                low: f.get("templow").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                precip: f.get("precipitation_probability").and_then(Value::as_f64).unwrap_or(0.0).round() as i32,
            }
        })
        .collect();
    if let Some(d) = days.first() {
        data.high_low = format!("H {} · L {}", deg(d.high as f64), deg(d.low as f64)).into();
    }
    data.hours = model(hours);
    data.days = model(days);
    data
}

// ---------------------------------------------------------------- home widgets

/// The home page's widgets until the integration sets them: big digits with
/// the seconds line, the forecast curve and the music widget.
pub fn home_items(config: Option<&Value>, accent: Color) -> Vec<HomeItem> {
    // the first weather page's own widgets, else the panel's
    let options = config
        .and_then(|c| c.get("pages"))
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find(|p| p.get("kind").and_then(Value::as_str) == Some("home")))
        .and_then(|p| p.get("options"));
    let neon = options.map(page_neon).unwrap_or(true);
    let first = options.and_then(|o| o.get("items")).and_then(Value::as_array);
    let from_config: Vec<HomeItem> = first
        .or_else(|| config.and_then(|c| c.get("home_items")).and_then(Value::as_array))
        .map(|a| items_from(a, accent, neon))
        .unwrap_or_default();
    if !from_config.is_empty() {
        return from_config;
    }
    vec![
        HomeItem { kind: 0, col: 0, row: 0, w: 4, h: 1, style: 1, accent, weight: 600, tap: true, neon: true, opts: 1, card: 0 },
        HomeItem { kind: 4, col: 0, row: 1, w: 4, h: 1, style: 0, accent, weight: 600, tap: true, neon: true, opts: 3, card: 0 },
        HomeItem { kind: 7, col: 0, row: 3, w: 4, h: 1, style: 0, accent, weight: 600, tap: true, neon: true, opts: 0, card: 0 },
    ]
}

pub fn parse_color(s: &str) -> Option<Color> {
    let h = s.trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

thread_local! {
    /// When each player was last seen to start playing (wall clock, s), and the state it had at the last look (with
    /// the time of that look).
    static PLAY_SEEN: std::cell::RefCell<HashMap<String, f64>> = std::cell::RefCell::new(HashMap::new());
    static LAST_STATE: std::cell::RefCell<HashMap<String, (String, f64)>> = std::cell::RefCell::new(HashMap::new());
}

/// Looks at a player further apart than this (s) did not watch it in between: the shown player is looked at every
/// second, another one only while it is shown.
const WATCH_GAP: f64 = 5.0;

/// What a look at a player's state says about its start: `Some(true)` a start seen now (it was watched and was not
/// playing at the last look), `Some(false)` it was not watched in between (a start time noted earlier no longer
/// holds, and a start that happened meanwhile was not seen), `None` nothing new.
fn start_seen(before: Option<&(String, f64)>, state: &str, now: f64) -> Option<bool> {
    match before {
        Some((b, at)) if now - at <= WATCH_GAP => (state == "playing" && b != "playing").then_some(true),
        _ => Some(false),
    }
}

/// The music widget's data (and the music page's) for a media player.
pub fn home_music(states: &HashMap<String, EntityState>, player: &str, art: Option<&slint::Image>, accent: Color) -> HomeMusic {
    let Some(p) = states.get(player) else { return HomeMusic { accent, ..Default::default() } };
    // a start (paused / idle -> playing) noted when it is first seen; back on a player after a while, a start it made
    // meanwhile was not seen: its reported update time counts then
    let t = now_f();
    let before = LAST_STATE.with(|m| m.borrow_mut().insert(player.to_string(), (p.state.clone(), t)));
    match start_seen(before.as_ref(), &p.state, t) {
        Some(true) => PLAY_SEEN.with(|m| m.borrow_mut().insert(player.to_string(), t)),
        Some(false) => PLAY_SEEN.with(|m| m.borrow_mut().remove(player)),
        None => None,
    };
    let active = shows_track(p);
    let mut pos = attr_f64(p, "media_position").unwrap_or(0.0);
    if p.state == "playing" {
        // The position is reported at its update time; it moves on since (to the millisecond: the views
        // run it on smoothly between updates). A track that has just started again keeps its position until the
        // player reports a fresh one: an update time from before the pause would count the paused time too.
        if let Some(at) = attr_str(p, "media_position_updated_at").and_then(parse_iso_f) {
            let from = PLAY_SEEN.with(|m| m.borrow().get(player).copied()).map_or(at, |seen| at.max(seen));
            pos += (now_f() - from).max(0.0);
        }
    }
    let dur = attr_f64(p, "media_duration").unwrap_or(0.0);
    HomeMusic {
        title: attr_str(p, "media_title").unwrap_or("").into(),
        artist: attr_str(p, "media_artist").unwrap_or("").into(),
        player: attr_str(p, "friendly_name").unwrap_or(player).into(),
        active,
        playing: p.state == "playing",
        pos: if dur > 0.0 { pos.min(dur) as f32 } else { pos as f32 },
        dur: dur as f32,
        art: art.cloned().unwrap_or_default(),
        has_art: art.is_some(),
        accent,
    }
}

// ---------------------------------------------------------------- people

const PERSON_TINTS: [(u8, u8, u8); 6] = [(0x3b, 0x82, 0xf6), (0x22, 0xa0, 0x6b), (0xa8, 0x55, 0xf7), (0xf5, 0x9e, 0x0b), (0xef, 0x44, 0x44), (0x06, 0xb6, 0xd4)];

/// Every person the panel follows (person.*), in entity id order: their order on the widgets and in the menus, and
/// their colour (by their place here, so a person has the same colour everywhere).
pub fn person_ids(states: &HashMap<String, EntityState>) -> Vec<String> {
    let mut ids: Vec<String> = states.keys().filter(|k| k.starts_with("person.")).cloned().collect();
    ids.sort();
    ids
}

/// One person's head: the initials of the name, at home or not (away, another zone, unknown), the colour of their
/// place among everyone.
fn head(id: &str, st: &EntityState, place: usize) -> Person {
    let name = attr_str(st, "friendly_name").unwrap_or(id.trim_start_matches("person."));
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let (r, g, b) = PERSON_TINTS[place % PERSON_TINTS.len()];
    Person { initials: initials.into(), home: st.state == "home", tint: Color::from_rgb_u8(r, g, b), ..Default::default() }
}

/// Small heads of the people in Home Assistant (person.*), home or away: the ones in `wanted` (none: everyone).
pub fn people(states: &HashMap<String, EntityState>, wanted: &[String]) -> Vec<Person> {
    person_ids(states)
        .iter()
        .enumerate()
        .filter(|(_, id)| wanted.is_empty() || wanted.contains(id))
        .map(|(i, id)| head(id, &states[id], i))
        .collect()
}

/// What a People widget shows: the people it names (none: everyone), the ones away too or only the ones at home, and
/// their profile pictures or only their initials.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeopleGroup {
    pub away: bool,
    pub pics: bool,
    pub ids: Vec<String>,
}

/// A person's profile picture in Home Assistant (`entity_picture`, a path on Home Assistant or an address), if any.
pub fn person_picture(st: &EntityState) -> Option<&str> {
    attr_str(st, "entity_picture").map(str::trim).filter(|u| !u.is_empty())
}

/// The People widgets' heads, group by group: each group's people in entity id order, each with its place in the
/// group and the group's size (the widget lays them out in rows from these); in a group with pictures, the ones
/// `pic` has a picture of (by person id: its place among the pictures) show it.
pub fn people_groups(states: &HashMap<String, EntityState>, groups: &[PeopleGroup], pic: impl Fn(&str) -> Option<usize>) -> Vec<Person> {
    let all = person_ids(states);
    let mut out = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        let shown: Vec<(usize, &String)> = all
            .iter()
            .enumerate()
            .filter(|(_, id)| group.ids.is_empty() || group.ids.contains(id))
            .filter(|(_, id)| group.away || states[*id].state == "home")
            .collect();
        let n = shown.len() as i32;
        for (at, (place, id)) in shown.into_iter().enumerate() {
            let pic = if group.pics { pic(id).map_or(0, |k| k as i32 + 1) } else { 0 };
            out.push(Person { group: g as i32, at: at as i32, n, pic, ..head(id, &states[id], place) });
        }
    }
    out
}

// ---------------------------------------------------------------- timers

pub struct Timer {
    pub name: String,
    pub active: bool,
    pub end: std::time::Instant,
    pub left: u32,
    pub total: u32,
    /// Order of arrival: the timers page keeps them in this order.
    pub seq: u64,
    /// The panel runs it: started here, or paused / changed here (Home
    /// Assistant's own end of it no longer counts).
    pub own: bool,
}

impl Timer {
    pub fn remaining(&self) -> u32 {
        if self.active {
            self.end.saturating_duration_since(std::time::Instant::now()).as_secs() as u32
        } else {
            self.left
        }
    }

    /// The time left with its fraction: the timers page glides from one tick to the next at an even pace
    /// (whole seconds made the hourglass stop for a tick, then move twice as fast, whenever the once-a-second
    /// update fell next to a second's edge; on a short timer each second is a visible step).
    pub fn remaining_exact(&self) -> f32 {
        if self.active {
            self.end.saturating_duration_since(std::time::Instant::now()).as_secs_f32()
        } else {
            self.left as f32
        }
    }
}

fn mmss(s: u32) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The timer island's list (spec 29.3): the nearest first, running before paused, then by the time left; each with
/// its colour, the part left and its place on the timers page.
pub fn timer_chips(timers: &HashMap<String, Timer>, accent: Color, colourful: bool, own: &[Color]) -> Vec<TimerInfo> {
    let items = timer_items(timers, accent, colourful, own);
    let mut list: Vec<(usize, &Timer)> = ordered_timers(timers).into_iter().map(|(_, t)| t).enumerate().collect();
    list.sort_by_key(|(_, t)| (!t.active, t.remaining()));
    list.iter()
        .map(|(i, t)| {
            let left = t.remaining();
            TimerInfo {
                label: t.name.clone().into(),
                text: mmss(left).into(),
                urgent: left < 60 && t.active,
                hours: t.total >= 3600,
                tint: items.get(*i).map(|it| it.tint).unwrap_or(accent),
                fr: if t.total > 0 { (t.remaining_exact() / t.total as f32).clamp(0.0, 1.0) } else { 0.0 },
                paused: !t.active,
                index: *i as i32,
            }
        })
        .collect()
}

/// The timers in the order the timers page shows them (oldest first): the
/// page's index of a timer is its place here.
pub fn ordered_timers(timers: &HashMap<String, Timer>) -> Vec<(&String, &Timer)> {
    let mut list: Vec<(&String, &Timer)> = timers.iter().collect();
    list.sort_by_key(|(_, t)| t.seq);
    list
}

/// Colourful timers: each its own vibrant colour, by order of arrival (the integration may set its own).
pub const TIMER_TINTS: [u32; 6] = [0xff5a36, 0xffb21e, 0x3d9bff, 0x2fd27a, 0xc86bfa, 0xff4fa0];

/// A timer's own colour: by its place in the arrival order (colourful mode; `own`: the colours a timers page sets for
/// the 1st, 2nd, … timer, empty: the panel's own), else the panel's accent.
pub fn timer_tint(seq: u64, accent: Color, colourful: bool, own: &[Color]) -> Color {
    let k = seq as usize;
    if !colourful {
        accent
    } else if !own.is_empty() {
        own[k % own.len()]
    } else {
        let c = TIMER_TINTS[k % TIMER_TINTS.len()];
        Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
}

/// The timers page's list.
pub fn timer_items(timers: &HashMap<String, Timer>, accent: Color, colourful: bool, own: &[Color]) -> Vec<TimerItem> {
    ordered_timers(timers)
        .iter()
        .map(|(_, t)| {
            let tint = timer_tint(t.seq as u64, accent, colourful, own);
            // the last minute of a running timer: its ring and time turn the alert colour (as on the island)
            let tint = if t.active && t.remaining_exact() < 60.0 { Color::from_rgb_u8(0xff, 0x5a, 0x5f) } else { tint };
            TimerItem {
                label: t.name.clone().into(),
                remaining: t.remaining_exact(),
                total: t.total.max(1) as f32,
                running: t.active,
                tint,
            }
        })
        .collect()
}

/// Rows of a model, for comparisons before setting a property again.
#[allow(dead_code)]
pub fn same_len<T: Clone + 'static>(m: &ModelRc<T>, n: usize) -> bool {
    m.row_count() == n
}

/// New rows for a model: changed rows are set in place while the number of
/// rows stays (the elements drawn for them stay too); a new model only when
/// the count changes. Returns the model to set, if a new one is needed.
pub fn update_rows<T: Clone + PartialEq + 'static>(current: &ModelRc<T>, rows: Vec<T>) -> Option<ModelRc<T>> {
    if let Some(vec) = current.as_any().downcast_ref::<VecModel<T>>() {
        if vec.row_count() == rows.len() {
            for (i, row) in rows.into_iter().enumerate() {
                if vec.row_data(i).as_ref() != Some(&row) {
                    vec.set_row_data(i, row);
                }
            }
            return None;
        }
    }
    Some(new_model(row_name::<T>(), rows))
}

/// The timers grids' cells (spec 34.7: the plain and synthwave looks show at most four timers): the four that end
/// soonest, running ones by the time left before paused ones, kept in their order of arrival so that a cell does not
/// move while its set stays. `list` is (running, seconds left) in the page's order; the result indexes into it.
pub fn grid_cells(list: &[(bool, u32)]) -> Vec<i32> {
    let mut by_end: Vec<usize> = (0..list.len()).collect();
    by_end.sort_by_key(|&i| (!list[i].0, list[i].1, i));
    let mut four: Vec<i32> = by_end.into_iter().take(4).map(|i| i as i32).collect();
    four.sort_unstable();
    four
}

/// `grid_cells` of the panel's timers.
pub fn timer_grid(timers: &HashMap<String, Timer>) -> Vec<i32> {
    let list: Vec<(bool, u32)> = ordered_timers(timers).iter().map(|(_, t)| (t.active, t.remaining())).collect();
    grid_cells(&list)
}

/// The longest label the panel takes: 30 characters for a timer (the integration cuts a timer's name to as many),
/// 32 for an alarm.
pub fn label_limit(timer: bool) -> usize {
    if timer {
        30
    } else {
        32
    }
}

/// A timer's name as the panel keeps and shows it, wherever it comes from (the keyboard, voice, Home Assistant): the
/// spaces around it go and it is cut to `label_limit(true)` characters.
pub fn timer_label(name: &str) -> String {
    let cut: String = name.trim().chars().take(label_limit(true)).collect();
    cut.trim_end().to_string()
}

#[cfg(test)]
mod grid_tests {
    use super::{grid_cells, label_limit, timer_label};

    #[test]
    fn up_to_four_all_in_order() {
        assert_eq!(grid_cells(&[]), Vec::<i32>::new());
        assert_eq!(grid_cells(&[(true, 50), (true, 10), (false, 5)]), vec![0, 1, 2]);
        assert_eq!(grid_cells(&[(true, 50), (true, 10), (false, 5), (true, 99)]), vec![0, 1, 2, 3]);
    }

    #[test]
    fn five_drop_the_one_that_ends_last() {
        // the fourth runs longest: the other four stay, in their order of arrival
        assert_eq!(grid_cells(&[(true, 50), (true, 10), (true, 30), (true, 900), (true, 20)]), vec![0, 1, 2, 4]);
    }

    #[test]
    fn paused_ones_end_after_running_ones() {
        // a paused timer with little left ends later than any running one
        assert_eq!(grid_cells(&[(false, 5), (true, 500), (true, 600), (true, 700), (true, 800)]), vec![1, 2, 3, 4]);
        assert_eq!(grid_cells(&[(false, 50), (false, 5), (true, 500), (true, 600), (true, 700)]), vec![1, 2, 3, 4]);
    }

    #[test]
    fn equal_times_keep_arrival() {
        assert_eq!(grid_cells(&[(true, 10), (true, 10), (true, 10), (true, 10), (true, 10)]), vec![0, 1, 2, 3]);
    }

    #[test]
    fn label_limits() {
        assert_eq!(label_limit(true), 30);
        assert_eq!(label_limit(false), 32);
    }

    #[test]
    fn a_timer_name_is_cut_to_thirty_characters() {
        assert_eq!(timer_label("  Pasta "), "Pasta");
        assert_eq!(timer_label(""), "");
        let thirty = "a".repeat(30);
        assert_eq!(timer_label(&thirty), thirty);
        assert_eq!(timer_label(&format!("{thirty}bcd")), thirty);
        // characters, not bytes
        let accents = "árvíztűrő tükörfúrógép és mégis több";
        assert_eq!(timer_label(accents), "árvíztűrő tükörfúrógép és mégi");
        assert_eq!(timer_label(accents).chars().count(), 30);
        // a cut that ends on a space leaves no space at the end
        assert_eq!(timer_label(&format!("{} tail", "b".repeat(29))), "b".repeat(29));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> Value {
        json!({ "pages": [
            { "kind": "home", "options": { "theme": 8, "scene": 3, "items": [{ "kind": 0, "col": 0, "row": 0, "w": 4, "h": 1 }] } },
            { "kind": "weather", "variant": 1 },
            { "kind": "music" },
            { "kind": "home", "options": { "theme": 2, "items": [{ "kind": 7, "col": 0, "row": 3, "w": 4, "h": 1 }] } },
            { "kind": "unknown" },
            { "kind": "weather", "options": { "theme": 9, "items": [
                { "kind": 2, "col": 0, "row": 0, "w": 4, "h": 2 },
                { "kind": 0, "col": 0, "row": 2, "w": 2, "h": 1 },
                { "kind": 11, "col": 0, "row": 3, "w": 4, "h": 1, "opts": 5 }
            ] } },
        ] })
    }

    #[test]
    fn weather_pages_take_a_background_and_widgets_like_custom_pages() {
        let c = config();
        let slots = page_slots(Some(&c));
        let kinds: Vec<&str> = slots.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, ["home", "weather", "music", "home", "weather"]);
        // without its own background the weather page has the first custom page's
        assert_eq!(slots[1].theme, 8);
        assert_eq!(slots[4].theme, 9);
        // layouts: the second custom page's, then the weather page's own; the first weather page shows the panel's
        assert_eq!((slots[0].layout, slots[1].layout, slots[3].layout, slots[4].layout), (-1, -1, 0, 1));
        let lays = home_layouts(Some(&c), Color::from_rgb_u8(1, 2, 3));
        assert_eq!(lays.len(), 2);
        assert_eq!(lays[0][0].kind, 7);
        // the weather page keeps its weather widgets only, and none of them opens anything
        let kinds: Vec<i32> = lays[1].iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [2, 11]);
        assert!(lays[1].iter().all(|i| !i.tap));
        assert_eq!(lays[1][1].opts, 5);
    }

    #[test]
    fn the_default_weather_widgets_fill_the_grid_and_open_nothing() {
        let items = weather_items(Color::from_rgb_u8(0, 0, 0));
        assert_eq!(items.iter().map(|i| i.row).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert!(items.iter().all(|i| WEATHER_WIDGETS.contains(&i.kind) && !i.tap && i.w == 4 && i.h == 1));
    }

    #[test]
    fn without_a_custom_page_the_weather_page_follows_the_panel() {
        let c = json!({ "pages": [{ "kind": "weather" }, { "kind": "timers" }] });
        let slots = page_slots(Some(&c));
        assert_eq!(slots[0].theme, -1);
        assert_eq!(slots[0].layout, -1);
        assert!(home_layouts(Some(&c), Color::from_rgb_u8(0, 0, 0)).is_empty());
    }

    fn person(state: &str, name: &str) -> EntityState {
        EntityState { state: state.into(), attrs: serde_json::from_value(json!({ "friendly_name": name })).unwrap() }
    }

    fn crowd() -> HashMap<String, EntityState> {
        let mut m = HashMap::new();
        m.insert("person.cleo".to_string(), person("unknown", "Cleo Brandt"));
        m.insert("person.anna".to_string(), person("home", "Anna"));
        m.insert("person.ben".to_string(), person("not_home", "Ben Okafor"));
        m.insert("person.dora".to_string(), person("home", "Dora"));
        m.insert("sensor.temperature".to_string(), person("21", "Temperature"));
        m
    }

    #[test]
    fn people_widgets_show_their_own_people_in_entity_order() {
        let states = crowd();
        assert_eq!(person_ids(&states), ["person.anna", "person.ben", "person.cleo", "person.dora"]);
        let groups = [
            PeopleGroup { away: true, pics: false, ids: vec![] },
            PeopleGroup { away: false, pics: false, ids: vec![] },
            PeopleGroup { away: true, pics: false, ids: vec!["person.dora".into(), "person.cleo".into()] },
        ];
        let heads = people_groups(&states, &groups, |_| None);
        let of = |g: i32| heads.iter().filter(|p| p.group == g).map(|p| format!("{} {} {}/{}", p.initials, p.home, p.at, p.n)).collect::<Vec<_>>();
        // everyone, the ones away (and unknown) too, faint
        assert_eq!(of(0), ["A true 0/4", "BO false 1/4", "CB false 2/4", "D true 3/4"]);
        // only the ones at home
        assert_eq!(of(1), ["A true 0/2", "D true 1/2"]);
        // the widget's own two, in entity id order
        assert_eq!(of(2), ["CB false 0/2", "D true 1/2"]);
        // a person keeps their colour in every group
        let tint = |g: i32| heads.iter().find(|p| p.group == g && p.initials == "D").map(|p| p.tint);
        assert_eq!(tint(0), tint(1));
        assert_eq!(tint(1), tint(2));
        // the old list of the settings: its people only
        let bottom = people(&states, &["person.ben".to_string()]);
        assert_eq!(bottom.len(), 1);
        assert_eq!(bottom[0].initials, "BO");
    }

    #[test]
    fn people_widgets_show_pictures_only_with_their_switch() {
        let mut states = crowd();
        states.get_mut("person.anna").unwrap().attrs.insert("entity_picture".into(), json!("/api/image/serve/abc/512x512"));
        states.get_mut("person.ben").unwrap().attrs.insert("entity_picture".into(), json!(" "));
        assert_eq!(person_picture(&states["person.anna"]), Some("/api/image/serve/abc/512x512"));
        assert_eq!(person_picture(&states["person.ben"]), None);
        assert_eq!(person_picture(&states["person.dora"]), None);
        let groups = [PeopleGroup { away: true, pics: true, ids: vec![] }, PeopleGroup { away: true, pics: false, ids: vec![] }];
        let heads = people_groups(&states, &groups, |id| (id == "person.anna").then_some(2));
        let pics = |g: i32| heads.iter().filter(|p| p.group == g).map(|p| p.pic).collect::<Vec<_>>();
        // with pictures: the one with a picture shows it (its place among the pictures + 1), the others their initials
        assert_eq!(pics(0), [3, 0, 0, 0]);
        // initials only
        assert_eq!(pics(1), [0, 0, 0, 0]);
        // heads without pictures compare equal (the model is set again only when something changed)
        assert_eq!(people_groups(&states, &groups, |_| None), people_groups(&states, &groups, |_| None));
    }

    #[test]
    fn a_start_counts_only_when_watched() {
        let paused = ("paused".to_string(), 100.0);
        // looked at every second: paused -> playing is a start
        assert_eq!(start_seen(Some(&paused), "playing", 101.0), Some(true));
        // still paused, or already playing at the last look: nothing new
        assert_eq!(start_seen(Some(&paused), "paused", 101.0), None);
        assert_eq!(start_seen(Some(&("playing".to_string(), 100.0)), "playing", 101.0), None);
        // back on a player after a minute: whatever it did meanwhile was not seen
        assert_eq!(start_seen(Some(&paused), "playing", 160.0), Some(false));
        assert_eq!(start_seen(Some(&paused), "paused", 160.0), Some(false));
        // the first look at a player
        assert_eq!(start_seen(None, "playing", 100.0), Some(false));
    }

    fn many() -> Value {
        json!({ "pages": [
            { "kind": "home" },
            { "kind": "music", "variant": 3, "entities": ["media_player.one"] },
            { "kind": "unknown" },
            { "kind": "quick", "entities": ["light.a", "light.b"] },
            { "kind": "music", "variant": 3, "entities": ["media_player.two"] },
            { "kind": "quick", "variant": 2, "entities": ["switch.c"] },
            { "kind": "music", "variant": 4 },
        ] })
    }

    #[test]
    fn each_page_of_a_kind_has_its_own_row_and_its_place_in_the_list() {
        let c = many();
        let slots = page_slots(Some(&c));
        let seen: Vec<(&str, i32, i32)> = slots.iter().map(|s| (s.kind.as_str(), s.n, s.cfg)).collect();
        // the unknown kind is left out of the pager, but counted in the integration's list
        assert_eq!(seen, [("home", 0, 0), ("music", 0, 1), ("quick", 0, 3), ("music", 1, 4), ("quick", 1, 5), ("music", 2, 6)]);
        assert_eq!(slots[5].variant, 4);
        // without a list: the panel's own pages, one of each, not on any list
        let own = page_slots(None);
        assert!(own.iter().all(|s| s.n == 0 && s.cfg == -1));
    }

    #[test]
    fn a_kinds_pages_in_order_with_their_settings() {
        let c = many();
        let music = kind_pages(Some(&c), "music");
        assert_eq!(music.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [1, 4, 6]);
        assert_eq!(entities_of(music[1].1), ["media_player.two"]);
        assert!(entities_of(music[2].1).is_empty());
        assert_eq!(variant_of(music[0].1), 3);
        // the rows of the per-page data: one per page, one of defaults for a kind without a page
        let rows = inst_pages(Some(&c), "quick");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].0, Some(5));
        let none = inst_pages(Some(&c), "calendar");
        assert_eq!(none.len(), 1);
        assert!(none[0].0.is_none() && none[0].1.is_null());
    }

    #[test]
    fn the_page_acted_on_is_the_one_on_screen_else_the_first_of_its_kind() {
        let slots = page_slots(Some(&many()));
        // on the second music page: its taps, menus and settings are its own
        assert_eq!(acting_slot(&slots, 3, "music"), Some(3));
        assert_eq!(slots[acting_slot(&slots, 3, "music").unwrap()].cfg, 4);
        // from another page (a ring, a shown view, the status bar): the first of the kind
        assert_eq!(acting_slot(&slots, 0, "music"), Some(1));
        assert_eq!(acting_slot(&slots, 3, "quick"), Some(2));
        // a page out of range counts as no page on screen
        assert_eq!(acting_slot(&slots, 99, "quick"), Some(2));
        assert_eq!(acting_slot(&slots, 0, "camera"), None);
    }

    #[test]
    fn a_rows_change_leaves_the_other_pages_rows_alone() {
        let model: ModelRc<i32> = ModelRc::new(VecModel::from(vec![1, 2]));
        crate::dev::take_models();
        fn set(_: ModelRc<i32>) {
            panic!("a model of its own already");
        }
        // a row past the end: rows of defaults up to it
        with_inst(model.clone(), set, 3, |v| *v = 7);
        assert_eq!(model.iter().collect::<Vec<_>>(), [1, 2, 0, 7]);
        with_inst(model.clone(), set, 1, |v| *v += 10);
        assert_eq!(model.iter().collect::<Vec<_>>(), [1, 12, 0, 7]);
        // pages that went: their rows go
        keep_insts(&model, 2);
        assert_eq!(model.iter().collect::<Vec<_>>(), [1, 12]);
        assert_eq!(inst(&model, 1), 12);
        assert_eq!(inst(&model, 5), 0);
        // a property without a model of its own gets one
        let fresh = std::cell::RefCell::new(None);
        with_inst(ModelRc::<i32>::default(), |m| *fresh.borrow_mut() = Some(m), 0, |v| *v = 5);
        assert_eq!(fresh.borrow().as_ref().map(|m| m.iter().collect::<Vec<_>>()), Some(vec![5]));
        // the development counts: two rows added, then a model of its own and its row
        if crate::dev::ON {
            assert_eq!(crate::dev::take_models(), [("i32", 1, 3)]);
        }
    }

    #[test]
    fn rows_changed_in_place_give_the_ui_no_new_model() {
        let model: ModelRc<i32> = ModelRc::new(VecModel::from(vec![1, 2]));
        crate::dev::take_models();
        assert!(update_rows(&model, vec![1, 3]).is_none());
        assert_eq!(model.iter().collect::<Vec<_>>(), [1, 3]);
        assert!(crate::dev::take_models().is_empty());
        // another number of rows: a new model, counted
        assert!(update_rows(&model, vec![1, 2, 3]).is_some());
        if crate::dev::ON {
            assert_eq!(crate::dev::take_models(), [("i32", 1, 0)]);
        }
    }

    #[test]
    fn a_timers_pages_own_colours() {
        let accent = Color::from_rgb_u8(1, 2, 3);
        let own = [Color::from_rgb_u8(9, 9, 9)];
        assert_eq!(timer_tint(5, accent, false, &own), accent);
        assert_eq!(timer_tint(5, accent, true, &own), own[0]);
        let c = TIMER_TINTS[2];
        assert_eq!(timer_tint(2, accent, true, &[]), Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8));
    }
}
