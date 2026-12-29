//! The playhead: playing, stepping and seeking, and showing where it is. The
//! arithmetic is in `sde_app::playback`; this is the clock and the window.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use sde_app::playback::{self, Course};
use sde_app::{axis, graph, timeline};
use slint::ComponentHandle;

use super::{
    car_panel, current_ranges, cursor_abs_times, cursor_text_for_group, refresh_zoom_ui, replot,
    to_model, AppState, AppWindow,
};

const TICK: Duration = Duration::from_millis(16);
/// A longer pause between ticks is the app being held up, for instance by a
/// file dialog. Playback waits instead of jumping ahead.
const LONGEST_TICK: Duration = Duration::from_millis(500);

pub struct Player {
    /// Offset from the start of the selected lap or run.
    position_ms: f64,
    playing: bool,
    /// Index into [`playback::SPEEDS`].
    speed: usize,
    last_tick: Option<Instant>,
    timer: slint::Timer,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            position_ms: 0.0,
            playing: false,
            speed: playback::REAL_TIME,
            last_tick: None,
            timer: slint::Timer::default(),
        }
    }
}

impl Player {
    pub fn pause(&mut self) {
        self.playing = false;
        self.last_tick = None;
        self.timer.stop();
    }

    /// Back to the start of a newly opened recording.
    pub fn rewind(&mut self) {
        self.pause();
        self.position_ms = 0.0;
    }
}

fn distance_channel(state: &AppState) -> Option<&sde_core::Channel> {
    let session = state.session.as_ref()?;
    let name = session.key_channel_map.distance.as_deref()?;
    session.channels.get(name)
}

/// Run `f` on what there is to play. `None` without a recording.
fn on_course<T>(state: &AppState, f: impl FnOnce(&Course) -> T) -> Option<T> {
    let ranges = current_ranges(state.session.as_ref()?, state);
    if ranges.is_empty() {
        return None;
    }
    Some(f(&Course {
        ranges: &ranges,
        zoom: state.zoom,
        distance: distance_channel(state).filter(|_| state.axis_mode == graph::AxisMode::Distance),
    }))
}

/// The part of the run or lap along the graphs' x-axis.
pub struct AxisWindow {
    start: f64,
    span: f64,
    /// Of the distance; `None` on a time axis, which is in ms.
    units: Option<String>,
}

impl AxisWindow {
    pub fn ticks(&self) -> Vec<axis::Tick> {
        self.units.as_ref().map_or_else(
            || axis::time_ticks(self.start, self.span),
            |units| axis::distance_ticks(self.start, self.span, units),
        )
    }

    /// Both ends, on a distance axis.
    pub fn distance_text(&self) -> Option<String> {
        let ends = || format!("{} - {}", self.text(0.0), self.text(1.0));
        self.units.is_some().then(ends)
    }

    fn text(&self, fraction: f64) -> String {
        let at = self.start + fraction * self.span;
        self.units.as_ref().map_or_else(
            || playback::clock(at),
            |units| format!("{} {units}", axis::number(at, 0)),
        )
    }
}

/// `None` without a run. Of laps being compared, the first one counts.
pub fn axis_window(state: &AppState) -> Option<AxisWindow> {
    on_course(state, |course| {
        let (visible, span) = graph::apply_zoom(course.ranges, course.zoom);
        let Some(channel) = course.distance else {
            let share = course.zoom.map_or(0.0, |z| z.0);
            return Some(AxisWindow {
                start: share * graph::shared_duration(course.ranges),
                span,
                units: None,
            });
        };
        let from = graph::value_at(channel, course.ranges.first()?.0)?;
        Some(AxisWindow {
            start: graph::value_at(channel, visible.first()?.0)? - from,
            span: graph::distance_axis_span(channel, &visible),
            units: Some(channel.units.clone()),
        })
    })?
}

/// The recording times at a place across the graphs, one per range, and the
/// playhead position there.
fn place_at(state: &AppState, fraction: f64) -> Option<(Vec<Option<f64>>, Option<f64>)> {
    on_course(state, |course| {
        let (visible, span) = graph::apply_zoom(course.ranges, course.zoom);
        let times = cursor_abs_times(&visible, span, fraction, state.axis_mode, course.distance);
        let position = course.position(fraction, &times);
        (times, position)
    })
}

/// A place across the graphs as a share of the whole run, which is what the
/// zoom window is in.
pub fn share_at(state: &AppState, fraction: f64) -> Option<f64> {
    let position = place_at(state, fraction)?.1?;
    let length = on_course(state, |course| graph::shared_duration(course.ranges))?;
    Some(position / length)
}

fn values_at(state: &AppState, times: &[Option<f64>]) -> Vec<String> {
    let times: Vec<f64> = times.iter().copied().flatten().collect();
    let docks = state.dock_channels.iter();
    docks
        .map(|group| cursor_text_for_group(state, group, &times))
        .collect()
}

/// Put the cursor, the car and the playback bar where the playhead is.
pub fn show(window: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    let length = on_course(&shared.borrow(), |c| c.length_ms());
    if let Some(length) = length {
        let player = &mut shared.borrow_mut().player;
        player.position_ms = player.position_ms.clamp(0.0, length);
    }
    let state = shared.borrow();
    let at = state.player.position_ms;
    window.set_playing(state.player.playing);
    window.set_playback_speed_text(playback::speed_label(state.player.speed).into());
    window.set_playback_available(length.is_some_and(|l| l > 1.0));
    let shown = on_course(&state, |course| {
        let length = course.length_ms();
        let (from, to) = course.window_ms();
        #[allow(clippy::cast_possible_truncation)]
        let share = |ms: f64| (ms / length).clamp(0.0, 1.0) as f32;
        window.set_playback_fraction(share(at));
        window.set_playback_window_start(share(from));
        window.set_playback_window_end(share(to));

        let mut text = format!("{} / {}", playback::clock(at), playback::clock(length));
        let start = course.ranges[0].0;
        if let Some(channel) = course.distance {
            let place = |t| graph::value_at(channel, t);
            if let Some(m) = place(start + at).zip(place(start)).map(|(a, b)| a - b) {
                text.push_str(&format!("  {m:.0} m"));
            }
        }
        window.set_playback_time_text(text.into());

        let (visible, span) = graph::apply_zoom(course.ranges, course.zoom);
        let fraction = course.fraction(at);
        let times = fraction.map_or_else(
            || {
                let ranges = course.ranges.iter();
                ranges.map(|(s, e)| Some((s + at).min(*e))).collect()
            },
            |f| cursor_abs_times(&visible, span, f, state.axis_mode, course.distance),
        );
        (fraction, times)
    });
    let Some((fraction, times)) = shown else {
        window.set_playback_fraction(0.0);
        window.set_playback_window_start(0.0);
        window.set_playback_window_end(1.0);
        window.set_playback_time_text("".into());
        window.set_cursor_visible(false);
        return;
    };
    window.set_cursor_values(to_model(values_at(&state, &times)));
    window.set_cursor_visible(fraction.is_some());
    #[allow(clippy::cast_possible_truncation)]
    window.set_cursor_fraction(fraction.unwrap_or(0.0) as f32);
    drop(state);
    car_panel::set_cursor(window, shared, times);
}

/// Move the playhead, and a zoomed timeline along if it is out of its sight.
fn go_to(window: &AppWindow, shared: &Rc<RefCell<AppState>>, position_ms: f64) {
    let zoom = on_course(&shared.borrow(), |course| {
        if course.fraction(position_ms).is_some() {
            return course.zoom;
        }
        let time = course.ranges[0].0 + position_ms;
        course
            .zoom
            .and_then(|z| timeline::zoom_centred_on(z, course.ranges, 0, time))
    });
    if let Some(zoom) = zoom {
        shared.borrow_mut().player.position_ms = position_ms;
        apply_zoom(window, shared, zoom);
    }
}

fn apply_zoom(window: &AppWindow, shared: &Rc<RefCell<AppState>>, zoom: Option<(f64, f64)>) {
    if shared.borrow().zoom == zoom {
        show(window, shared);
        return;
    }
    shared.borrow_mut().zoom = zoom;
    replot(window, shared);
    refresh_zoom_ui(window, shared);
}

fn tick(window: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    let looping = window.get_playback_loop();
    let next = {
        let mut state = shared.borrow_mut();
        let now = Instant::now();
        let last = state.player.last_tick.replace(now).unwrap_or(now);
        let elapsed_ms = (now - last).min(LONGEST_TICK).as_secs_f64() * 1000.0;
        let player = &state.player;
        let (from, speed) = (player.position_ms, playback::SPEEDS[player.speed]);
        on_course(&state, |course| {
            let (to, goes_on) = course.advance(from, elapsed_ms, speed, looping);
            let page = course.fraction(to).is_none().then(|| course.next_page(to));
            (to, goes_on, page.flatten().or(course.zoom))
        })
    };
    let Some((position_ms, goes_on, zoom)) = next else {
        shared.borrow_mut().player.pause();
        return;
    };
    {
        let player = &mut shared.borrow_mut().player;
        player.position_ms = position_ms;
        if !goes_on {
            player.pause();
        }
    }
    apply_zoom(window, shared, zoom);
}

fn toggle(window: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    let Some(length) = on_course(&shared.borrow(), |c| c.length_ms()) else {
        return;
    };
    {
        let player = &mut shared.borrow_mut().player;
        if player.playing {
            player.pause();
        } else {
            if player.position_ms >= length {
                player.position_ms = 0.0;
            }
            player.playing = true;
            player.last_tick = Some(Instant::now());
            let (window, shared) = (window.as_weak(), Rc::downgrade(shared));
            player
                .timer
                .start(slint::TimerMode::Repeated, TICK, move || {
                    if let (Some(window), Some(shared)) = (window.upgrade(), shared.upgrade()) {
                        tick(&window, &shared);
                    }
                });
        }
    }
    let at = shared.borrow().player.position_ms;
    go_to(window, shared, at);
}

fn step(window: &AppWindow, shared: &Rc<RefCell<AppState>>, forward: bool) {
    shared.borrow_mut().player.pause();
    let to = {
        let state = shared.borrow();
        let at = state.player.position_ms;
        on_course(&state, |course| {
            let start = course.ranges[0].0;
            let times = playback::sample_times(state.session.as_ref()?);
            let time = playback::neighbour(times, start + at, forward)?;
            Some((time - start).clamp(0.0, course.length_ms()))
        })
        .flatten()
        .unwrap_or(at)
    };
    go_to(window, shared, to);
}

fn skip(window: &AppWindow, shared: &Rc<RefCell<AppState>>, how: i32) {
    let Some(length) = on_course(&shared.borrow(), |c| c.length_ms()) else {
        return;
    };
    let at = shared.borrow().player.position_ms;
    let to = match how {
        ..=-2 => 0.0,
        -1 => at - playback::SKIP_MS,
        2.. => length,
        _ => at + playback::SKIP_MS,
    };
    go_to(window, shared, to.clamp(0.0, length));
}

pub fn connect(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    // Each callback gets the window and state, unless the window is gone.
    macro_rules! on {
        ($register:ident, |$window:ident, $state:ident $(, $arg:ident)*| $body:expr) => {
            let (weak, shared) = (window.as_weak(), state.clone());
            window.$register(move |$($arg),*| {
                if let Some(w) = weak.upgrade() {
                    let ($window, $state) = (&w, &shared);
                    $body
                }
            });
        };
    }
    on!(on_play_toggled, |window, state| toggle(window, state));
    on!(on_playback_stepped, |window, state, by| step(
        window,
        state,
        by > 0
    ));
    on!(on_playback_skipped, |window, state, how| skip(
        window, state, how
    ));
    on!(on_playback_sought, |window, state, fraction| {
        let length = on_course(&state.borrow(), |c| c.length_ms());
        if let Some(length) = length {
            go_to(window, state, f64::from(fraction) * length);
        }
    });
    on!(on_playback_speed_changed, |window, state, by| {
        {
            let player = &mut state.borrow_mut().player;
            player.speed = match by {
                0 => playback::REAL_TIME,
                1.. => (player.speed + 1).min(playback::SPEEDS.len() - 1),
                _ => player.speed.saturating_sub(1),
            };
        }
        show(window, state);
    });
    on!(on_cursor_moved, |window, state, fraction| {
        let position = place_at(&state.borrow(), f64::from(fraction)).map(|(_, p)| p);
        if let Some(position) = position.flatten() {
            state.borrow_mut().player.position_ms = position;
            show(window, state);
        }
    });
    on!(on_hover_moved, |window, state, fraction| {
        let state = state.borrow();
        let fraction = f64::from(fraction);
        if let Some((times, _)) = place_at(&state, fraction) {
            window.set_hover_values(to_model(values_at(&state, &times)));
        }
        let text = axis_window(&state).map_or_else(String::new, |axis| axis.text(fraction));
        window.set_hover_text(text.into());
    });
    on!(on_range_selected, |window, state, from, to| {
        let shares = {
            let state = state.borrow();
            let share = |fraction: f32| share_at(&state, f64::from(fraction));
            share(from).zip(share(to))
        };
        if let Some((from, to)) = shares {
            let zoom = graph::zoom_between(from, to);
            apply_zoom(window, state, (!graph::is_full_zoom(zoom)).then_some(zoom));
        }
    });
}
