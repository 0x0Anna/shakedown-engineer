//! The stage map and car view: glue between `sde-viz` and the window.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use sde_analysis::{AnalysisConfig, BaselineSource, PerCorner, Unit};
use sde_app::{graph, timeline};
use sde_gis::{svg_path_commands, PositionSource, TrackPath, Viewport};
use sde_rbr::car_model;
use sde_viz::draw::{self, Axle, Drawing, Part};
use sde_viz::scope::{self, Force, ForceSource, Scope};
use sde_viz::{
    scene, Attitude, Body, BodySource, CamberSource, CarPose, DimensionsSource, Ground,
    GroundSource, Lift, Outline, Replay, Steepest, Steering, Surroundings, WheelTravel, YawSource,
};

use super::elevation::{self, Elevation};
use super::stage_ground::Ground3d;
use super::{
    current_ranges, refresh_zoom_ui, replot, series_color, AppState, AppWindow, AxleData,
    CarDrawingData, MapMarkerData, ShapeData,
};

/// Size the map is drawn at; the panel shows it at exactly this size, which
/// also makes click positions map pixels.
const MAP_WIDTH: f64 = 340.0;
const MAP_HEIGHT: f64 = 250.0;
/// Clears the buttons and the caption, as routes run from corner to corner.
const MAP_PADDING: f64 = 30.0;
const MARKER_PX: f64 = 18.0;
/// Size the car on the road is drawn at, as in `app.slint`.
const SCENE_SIZE: [f64; 2] = [340.0, 230.0];
/// A click further than this from the route does nothing.
const CLICK_REACH_PX: f64 = 40.0;
const MAX_MAP_ZOOM: f64 = 64.0;

/// The car a recording was driven in, from the RBR install.
pub struct RealCar {
    name: String,
    model: car_model::CarModel,
    outline: Outline,
}

/// Look the car of an RBR recording up in the install at `root`. `None` for
/// other recordings, and for cars that are not installed any more.
pub fn real_car(recording: &Path, root: &Path) -> Option<RealCar> {
    let name = car_model::car_name_in_recording(recording)?;
    let mut model = car_model::read_model(&car_model::find_model(root, name)?)?;
    let outline = Outline::from_model(&model)?;
    // Megabytes that nothing needs from here on.
    model.panels = Vec::new();
    Some(RealCar {
        name: name.to_string(),
        model,
        outline,
    })
}

/// The analysis settings, with the car's own dimensions if they are known.
pub fn analysis_config(car: Option<&RealCar>) -> AnalysisConfig {
    let mut config = AnalysisConfig::default();
    if let Some(car) = car {
        config.geometry.front_track_mm = car.model.front_track_mm;
        config.geometry.rear_track_mm = car.model.rear_track_mm;
        config.geometry.wheelbase_mm = car.model.wheelbase_mm;
    }
    config
}

/// What the panel needs between cursor moves.
pub struct CarPanel {
    replay: Replay,
    elevation: Option<Elevation>,
    steepest: Steepest,
    outline: Outline,
    /// The real car, if the shape and dimensions are its own.
    car_name: Option<String>,
    /// Session generation and unzoomed ranges `replay` was built for.
    key: (u64, Vec<(f64, f64)>),
    /// Times 1 shows the whole route. Closer in, the map follows the car.
    zoom: f64,
    view: Viewport,
    /// One time per range, while a cursor is shown.
    times: Vec<Option<f64>>,
    /// The ranges on the graphs the scope was last drawn for.
    scope_ranges: Option<Vec<(f64, f64)>>,
}

/// Bring the panel in line with the session and lap selection. The cursor is
/// gone afterwards, as it is on the graphs.
pub fn refresh(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    let Some(session) = state.session.as_ref() else {
        state.car_panel = None;
        clear(window);
        return;
    };
    let key = (state.session_generation, current_ranges(session, state));
    if state.car_panel.as_ref().is_none_or(|p| p.key != key) {
        let car = state.real_car.as_ref();
        let config = analysis_config(car);
        let replay = Replay::new(session, &key.1, &config);
        state.car_panel = Some(CarPanel {
            outline: car.map_or_else(
                || Outline::generic(replay.geometry()),
                |car| car.outline.clone(),
            ),
            car_name: car.map(|car| car.name.clone()),
            elevation: Elevation::new(session, &replay),
            steepest: replay.steepest(),
            replay,
            key,
            zoom: 1.0,
            view: Viewport {
                width: MAP_WIDTH,
                height: MAP_HEIGHT,
                scale: 1.0,
                center_x: 0.0,
                center_y: 0.0,
                rotation: 0.0,
            },
            times: Vec::new(),
            scope_ranges: None,
        });
    }
    let zoom = state.zoom;
    if let Some(panel) = state.car_panel.as_mut() {
        panel.times.clear();
        // Another file may have been shown in between.
        panel.scope_ranges = None;
        panel.show(window, zoom, state.stage_ground.found());
    }
}

/// Draw the same moment again, on ground that has been found since.
pub fn redraw(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    if let Some(panel) = state.car_panel.as_mut() {
        panel.show(window, state.zoom, state.stage_ground.found());
    }
}

/// Move the car to the cursor: one time per plotted range, `None` where that
/// range has no such place.
pub fn set_cursor(window: &AppWindow, state: &Rc<RefCell<AppState>>, times: Vec<Option<f64>>) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    if let Some(panel) = state.car_panel.as_mut() {
        panel.times = times;
        panel.show(window, state.zoom, state.stage_ground.found());
    }
}

/// Zoom the map by `factor`, or back to the whole route for 0.
pub fn zoom_map(window: &AppWindow, state: &Rc<RefCell<AppState>>, factor: f64) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    if let Some(panel) = state.car_panel.as_mut() {
        panel.zoom = if factor > 0.0 {
            (panel.zoom * factor).clamp(1.0, MAX_MAP_ZOOM)
        } else {
            1.0
        };
        panel.show(window, state.zoom, state.stage_ground.found());
    }
}

/// Put the timeline cursor where the route was clicked, moving a zoomed
/// timeline along if that moment is out of its sight.
pub fn click_map(window: &AppWindow, state: &Rc<RefCell<AppState>>, x: f64, y: f64) {
    let Some((zoom, fraction)) = place_clicked(&state.borrow(), x, y) else {
        return;
    };
    let moved = state.borrow().zoom != zoom;
    if moved {
        state.borrow_mut().zoom = zoom;
        replot(window, state);
        refresh_zoom_ui(window, state);
    }
    #[allow(clippy::cast_possible_truncation)]
    window.invoke_cursor_moved(fraction as f32);
}

/// The timeline zoom and cursor fraction for a click on the map.
fn place_clicked(state: &AppState, x: f64, y: f64) -> Option<(Option<(f64, f64)>, f64)> {
    let (panel, session) = (state.car_panel.as_ref()?, state.session.as_ref()?);
    let (index, hit) = panel
        .replay
        .paths()
        .filter_map(|(i, p)| Some((i, p.nearest_on_screen(&panel.view, x, y, CLICK_REACH_PX)?)))
        .min_by(|a, b| a.1.offset_m.total_cmp(&b.1.offset_m))?;
    let distance = (state.axis_mode == graph::AxisMode::Distance)
        .then(|| {
            let name = session.key_channel_map.distance.as_deref()?;
            session.channels.get(name)
        })
        .flatten();
    let all = &panel.key.1;
    let fraction = |zoom| {
        let (ranges, span) = graph::apply_zoom(all, zoom);
        timeline::fraction_at_time(&ranges, span, index, hit.time_ms, distance)
    };
    if let Some(at) = fraction(state.zoom) {
        return Some((state.zoom, at));
    }
    let zoom = Some(timeline::zoom_centred_on(
        state.zoom?,
        all,
        index,
        hit.time_ms,
    )?);
    Some((zoom, fraction(zoom)?))
}

fn clear(window: &AppWindow) {
    window.set_map_route_commands("".into());
    window.set_map_visible_commands("".into());
    window.set_map_markers(model(vec![]));
    window.set_map_status_text("".into());
    elevation::clear(window);
    window.set_scene_available(false);
    window.set_scene(drawing_data(None));
    window.set_car_top(drawing_data(None));
    window.set_car_side(drawing_data(None));
    window.set_car_axles(model(vec![]));
    window.set_car_wheel_texts(model(vec![]));
    window.set_car_state_text("".into());
    window.set_car_note_text("".into());
    window.set_scope_visible(false);
}

fn model<T: Clone + 'static>(items: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(items))
}

impl CarPanel {
    fn show(
        &mut self,
        window: &AppWindow,
        timeline_zoom: Option<(f64, f64)>,
        ground: Option<&Ground3d>,
    ) {
        let poses: Vec<Option<CarPose>> = (0..self.key.1.len())
            .map(|i| Some(self.replay.pose(i, (*self.times.get(i)?)?)))
            .collect();
        self.show_map(window, &poses, timeline_zoom);
        match &self.elevation {
            Some(elevation) => elevation.show(window, &poses),
            None => elevation::clear(window),
        }
        self.show_scene(window, &poses, ground);
        self.show_car(window, poses.iter().flatten().next());
        self.show_scope(window, timeline_zoom);
    }

    /// The first car there is, on its road.
    fn show_scene(&self, window: &AppWindow, poses: &[Option<CarPose>], ground: Option<&Ground3d>) {
        window.set_scene_available(self.elevation.is_some());
        let mut cars = poses.iter().enumerate();
        let car = cars.find_map(|(range, pose)| Some((range, pose.as_ref()?)));
        let drawing = car.and_then(|(range, pose)| {
            let road = self.elevation.as_ref().and_then(|e| e.road(range));
            let around = Surroundings {
                ground: ground.map(|g| &g.mesh),
                surface: ground.and_then(|g| g.road.as_ref()),
                road,
            };
            let geometry = self.replay.geometry();
            scene(pose, geometry, &self.outline, around, SCENE_SIZE)
        });
        window.set_scene_empty(drawing.is_none());
        window.set_scene(drawing_data(drawing));
    }

    fn show_map(
        &mut self,
        window: &AppWindow,
        poses: &[Option<CarPose>],
        timeline_zoom: Option<(f64, f64)>,
    ) {
        let first = self.replay.paths().next().map(|(_, p)| p);
        // GPS maps are north up. The others have no north, so those of a stage
        // run from the lower left to the upper right.
        let is_gps = first.is_some_and(|p| matches!(p.source, PositionSource::Gps { .. }));
        let rotation = first
            .filter(|_| !is_gps)
            .and_then(TrackPath::overall_direction)
            .map_or(0.0, |direction| {
                (MAP_HEIGHT - 2.0 * MAP_PADDING).atan2(MAP_WIDTH - 2.0 * MAP_PADDING) - direction
            });
        let paths = self.replay.paths().map(|(_, p)| p);
        let fitted = Viewport::fit_turned(paths, rotation, MAP_WIDTH, MAP_HEIGHT, MAP_PADDING);
        let (Some(first), Some(mut view)) = (first, fitted) else {
            let reason = self.replay.path(0).err().map(|e| e.to_string());
            window.set_map_route_commands("".into());
            window.set_map_visible_commands("".into());
            window.set_map_markers(model(vec![]));
            window.set_map_status_text(format!("No map: {}.", reason.unwrap_or_default()).into());
            return;
        };
        if self.zoom > 1.0 {
            let car = poses.iter().flatten().find_map(|p| p.position);
            let kept = (self.view.center_x, self.view.center_y);
            let was_close = self.view.scale > view.scale;
            view.scale *= self.zoom;
            if let Some((x, y)) = car.map(|p| (p.x, p.y)).or(was_close.then_some(kept)) {
                (view.center_x, view.center_y) = (x, y);
            }
        }
        self.view = view;

        // The part on the graphs stands out from the rest of the route.
        let (visible, _) = graph::apply_zoom(&self.key.1, timeline_zoom);
        let route = |piece: &dyn Fn(usize, &TrackPath) -> std::ops::Range<usize>| {
            let lines: Vec<_> = self
                .replay
                .paths()
                .flat_map(|(i, p)| p.project_range(piece(i, p), &view, 0.5))
                .collect();
            svg_path_commands(&lines)
        };
        window.set_map_route_commands(route(&|_, p| 0..p.points.len()).into());
        let on_graphs = route(&|i, p| {
            let (start, end) = visible[i];
            p.points.partition_point(|q| q.time_ms < start)
                ..p.points.partition_point(|q| q.time_ms <= end)
        });
        window.set_map_visible_commands(on_graphs.into());

        let markers = poses.iter().enumerate().filter_map(|(i, pose)| {
            Some(MapMarkerData {
                commands: draw::marker(pose.as_ref()?, &view, MARKER_PX)?.into(),
                color: if poses.len() > 1 {
                    series_color(i)
                } else {
                    slint::Color::from_rgb_u8(255, 158, 68)
                },
            })
        });
        window.set_map_markers(model(markers.collect()));

        let mut status = format!(
            "{}, {:.2} km",
            first.source.label(),
            first.length_m() / 1000.0
        );
        if is_gps {
            status.push_str(", north up");
        }
        if self.zoom > 1.0 {
            status.push_str(&format!(", {:.0}x", self.zoom));
        }
        window.set_map_status_text(status.into());
    }

    /// The g-g scope: everything on the graphs as a cloud, and where the car
    /// is and just was at the cursor.
    fn show_scope(&mut self, window: &AppWindow, timeline_zoom: Option<(f64, f64)>) {
        let scope = self.replay.scope();
        window.set_scope_visible(scope.is_some());
        let Some(scope) = scope else {
            return;
        };
        let compared = self.key.1.len() > 1;
        let color = |i: usize| {
            if compared {
                series_color(i)
            } else {
                slint::Color::from_rgb_u8(255, 158, 68)
            }
        };
        let none = slint::Color::from_argb_u8(0, 0, 0, 0);

        let (visible, _) = graph::apply_zoom(&self.key.1, timeline_zoom);
        if self.scope_ranges.as_ref() != Some(&visible) {
            let mut shapes = vec![ShapeData {
                commands: scope.grid().into(),
                fill: none,
                stroke: slint::Color::from_rgb_u8(62, 67, 80),
            }];
            shapes.extend(visible.iter().enumerate().map(|(i, &range)| ShapeData {
                commands: scope.cloud(range).into(),
                fill: if compared {
                    series_color(i).with_alpha(0.45)
                } else {
                    slint::Color::from_rgb_u8(47, 92, 145)
                },
                stroke: none,
            }));
            window.set_scope_back(scope_data(shapes));
            window.set_scope_scale_text(format!("{:.1} g", scope.full_scale_g).into());
            window.set_scope_note_text(scope_note(scope).into());
            self.scope_ranges = Some(visible);
        }

        let times = || {
            let times = self.times.iter().enumerate();
            times.filter_map(|(i, t)| Some((i, (*t)?)))
        };
        let tails = times().map(|(i, t)| ShapeData {
            commands: scope.tail(t).into(),
            fill: none,
            stroke: color(i),
        });
        let dots = times().map(|(i, t)| ShapeData {
            commands: scope.dot(t).into(),
            fill: color(i),
            stroke: slint::Color::from_rgb_u8(0, 0, 0),
        });
        window.set_scope_car(scope_data(tails.chain(dots).collect()));
        let force = times().next().and_then(|(_, t)| scope.at(t));
        let text = force.map(|f| force_text(f, scope.sides_known));
        window.set_scope_text(text.unwrap_or_default().into());
    }

    fn show_car(&self, window: &AppWindow, pose: Option<&CarPose>) {
        let geometry = self.replay.geometry();
        let peak = self.replay.peak_travel_change_mm();
        window.set_car_top(drawing_data(
            pose.map(|p| draw::top(p, geometry, &self.outline, peak)),
        ));
        window.set_car_side(drawing_data(
            pose.and_then(|p| draw::side(p, geometry, &self.outline, self.steepest)),
        ));
        let wheels = pose.and_then(|p| Some(wheel_texts(p.travel?, p.lift)));
        window.set_car_wheel_texts(model(wheels.unwrap_or_default()));
        let axles = pose.map(|p| {
            [(Axle::Front, "Front", 0), (Axle::Rear, "Rear", 2)]
                .into_iter()
                .filter_map(|(axle, name, left)| {
                    let camber = p.camber?;
                    let word = match camber.source {
                        CamberSource::Recorded => "camber",
                        CamberSource::EstimatedChange => "camber est.",
                    };
                    Some(AxleData {
                        drawing: drawing_data(draw::axle(
                            p,
                            geometry,
                            &self.outline,
                            axle,
                            self.steepest,
                        )),
                        text: format!(
                            "{name} {word} {} | {}",
                            signed_degrees(camber.deg.0[left]),
                            signed_degrees(camber.deg.0[left + 1])
                        )
                        .into(),
                    })
                })
                .collect()
        });
        window.set_car_axles(model(axles.unwrap_or_default()));
        let Some(pose) = pose else {
            window.set_car_state_text("".into());
            window.set_car_note_text(
                "Drag across a graph, or click the route, to see the car there.".into(),
            );
            return;
        };

        let mut lines = vec![steering_text(pose.steering)];
        // Off its wheels, the suspension says nothing about the road.
        let off_the_road = pose.attitude.is_some() && pose.ground.is_none();
        lines.extend(pose.body.filter(|_| !off_the_road).map(body_text));
        lines.extend(pose.attitude.map(attitude_text));
        lines.extend(pose.ground.map(ground_text));
        if off_the_road {
            lines.push("Road not known".into());
        }
        window.set_car_state_text(lines.join("\n").into());

        let mut notes = Vec::new();
        if self.key.1.len() > 1 {
            notes.push("Shows the first lap being compared.".to_string());
        }
        match self.replay.baseline() {
            Ok(baseline) => {
                if let Some(body) = pose.body {
                    notes.push(self.body_note(body.source));
                }
                notes.push(match pose.camber.map(|c| c.source) {
                    Some(CamberSource::Recorded) => "Camber is as recorded, left | right.".into(),
                    _ => "Camber is not recorded: this is the estimated change from level, \
                          left | right, on a typical strut suspension."
                        .into(),
                });
                notes.push(match baseline {
                    BaselineSource::Configured => "Level is the configured travel.".into(),
                    BaselineSource::Standstill => {
                        "Level is the car standing before it set off.".into()
                    }
                    BaselineSource::RangeMedian => {
                        "Level is the median of the recording, as it has no standstill.".into()
                    }
                });
                if pose.travel.is_some_and(|t| is_strut_length(&t)) {
                    notes.push(
                        "RBR records the length of each strut, which falls in compression; \
                         the change from level is positive in compression."
                            .into(),
                    );
                }
            }
            Err(e) => notes.push(format!("No suspension view: {e}.")),
        }
        if let Some(note) = road_note(pose) {
            notes.push(note.into());
        }
        if pose
            .yaw
            .is_some_and(|y| y.source == YawSource::DirectionOfTravel)
        {
            notes.push("The car points where it moves; the log has no usable heading, so slides do not show.".into());
        }
        if pose.steering.is_some() {
            notes.push("Front wheel angle is illustrative.".into());
        }
        window.set_car_note_text(notes.join(" ").into());
    }

    /// Where the roll and pitch against the road come from.
    fn body_note(&self, source: BodySource) -> String {
        let geometry = self.replay.geometry();
        let car = match (self.car_name.as_deref(), self.replay.dimensions()) {
            (Some(name), _) => name,
            (None, DimensionsSource::ContactPoints) => "a car as large as its tyre contacts show",
            (None, DimensionsSource::Given) => "a car of the size set",
            (None, DimensionsSource::Generic) => "a generic car",
        };
        let car = format!(
            "{car} ({:.0} mm track, {:.0} mm wheelbase)",
            f64::midpoint(geometry.front_track_mm, geometry.rear_track_mm),
            geometry.wheelbase_mm,
        );
        let factor = self.replay.calibration().and_then(|c| c.pitch);
        let mut note = match (source, factor) {
            (BodySource::Measured, _) => {
                format!("Roll and pitch against the road are measured, and drawn on {car}")
            }
            (BodySource::Fitted, Some(line)) => format!(
                "Roll and pitch against the road are estimated from suspension travel on {car}, \
                 times {:.2} for tyres and struts, which fits this recording best. They are drawn",
                line.factor
            ),
            _ => format!(
                "Roll and pitch against the road are estimated from suspension travel alone on \
                 {car}, so they are somewhat too small. They are drawn"
            ),
        };
        note.push_str(&format!(
            " up to {:.0}x larger. Suspension travel is to scale.",
            draw::EXAGGERATION
        ));
        note
    }
}

/// Where the road comes from, and what that means for wheels off it.
fn road_note(pose: &CarPose) -> Option<&'static str> {
    Some(match pose.ground.map(|g| g.source) {
        Some(GroundSource::ContactPoints) => {
            "The road is measured where the tyres touch it, and drawn to scale. So are wheels \
             off the road, from the car's angles; how high it flies with all four off is not known."
        }
        Some(GroundSource::Suspension) => {
            "The road is worked out from the car's recorded angles and its suspension, and drawn \
             to scale. Wheels off the road do not show, as the log does not tell."
        }
        None if pose.attitude.is_some() => {
            "The road is not known here, so the car is drawn on a level one."
        }
        None => return None,
    })
}

#[allow(clippy::cast_possible_truncation)]
fn scope_data(shapes: Vec<ShapeData>) -> CarDrawingData {
    CarDrawingData {
        view_width: scope::SIZE as f32,
        view_height: scope::SIZE as f32,
        shapes: model(shapes),
    }
}

fn force_text(force: Force, sides_known: bool) -> String {
    let size = |g: f64, positive: &str, negative: &str| {
        let text = format!("{:.2} g", g.abs());
        // Which way means nothing once it rounds to zero.
        if text.starts_with("0.00") {
            return text;
        }
        format!("{text} {}", if g > 0.0 { positive } else { negative })
    };
    let (right, left) = if sides_known {
        ("right", "left")
    } else {
        ("(+)", "(-)")
    };
    format!(
        "Cornering\n{}\n\nAlong the car\n{}\n\nTotal\n{:.2} g",
        size(force.right_g, right, left),
        size(force.forward_g, "forwards", "braking"),
        force.total_g()
    )
}

fn scope_note(scope: &Scope) -> String {
    let mut note = String::from("Up is accelerating, down braking, right a right turn.");
    match (scope.lateral, scope.longitudinal) {
        (ForceSource::Recorded, ForceSource::Recorded) => {}
        (ForceSource::Estimated, ForceSource::Estimated) => {
            note.push_str(" Estimated from speed and route.");
        }
        (ForceSource::Estimated, _) => note.push_str(" Cornering estimated from speed and route."),
        (_, ForceSource::Estimated) => note.push_str(" Up and down estimated from speed."),
    }
    if !scope.sides_known {
        note.push_str(" The log does not show which side is right.");
    }
    note
}

/// One decimal, without a sign once it rounds to zero.
fn signed_degrees(deg: f64) -> String {
    let text = format!("{deg:+.1}\u{b0}");
    if text[1..].starts_with("0.0") {
        text[1..].to_string()
    } else {
        text
    }
}

/// RBR records strut length, which [`sde_analysis`] turns into travel by its
/// sign alone.
fn is_strut_length(travel: &WheelTravel) -> bool {
    travel.recorded_mm.0.iter().all(|mm| *mm < 0.0)
}

/// FL, FR, RL, RR: recorded travel, the change from level, and how high a wheel
/// is off the road.
fn wheel_texts(travel: WheelTravel, lift: Option<Lift>) -> Vec<slint::SharedString> {
    let sign = if is_strut_length(&travel) { -1.0 } else { 1.0 };
    let recorded = travel.recorded_mm.0.map(|mm| sign * mm);
    let PerCorner(change) = travel.change_mm;
    let up = lift.map_or([0.0; 4], |l| l.height_mm.0);
    ["FL", "FR", "RL", "RR"]
        .into_iter()
        .zip(recorded.into_iter().zip(change))
        .zip(up)
        .map(|((wheel, (mm, change)), up)| {
            // Rounded first, and without the sign zero may have.
            let change = change.round() + 0.0;
            let mut text = format!("{wheel}\n{mm:.0} mm\n{change:+.0}");
            // Less is within what the height is known to.
            if up >= 10.0 {
                text.push_str(&format!("\n{:.0} cm up", up / 10.0));
            }
            text.into()
        })
        .collect()
}

fn steering_text(steering: Option<Steering>) -> String {
    let Some(s) = steering else {
        return "Steering not recorded".into();
    };
    let side = match s.to_right {
        Some(r) if r > 0.0 => " right",
        Some(r) if r < 0.0 => " left",
        _ => "",
    };
    // Without a known side the recorded sign is all there is to show.
    let shown = if s.to_right.is_some() {
        s.value.abs()
    } else {
        s.value
    };
    let amount = match s.unit {
        Unit::Ratio => format!("{:.0}%", shown * 100.0),
        _ => format!("{shown:.0}\u{b0}"),
    };
    // Which way means nothing once it rounds to straight ahead.
    if ["0%", "0\u{b0}", "-0\u{b0}", "-0%"].contains(&amount.as_str()) {
        return "Steering straight".into();
    }
    format!("Steering {amount}{side}")
}

fn angle_text(deg: f64, positive: &str, negative: &str) -> String {
    let size = format!("{:.1}\u{b0}", deg.abs());
    // Which way means nothing once it rounds to level.
    if size.starts_with("0.0") {
        return size;
    }
    format!("{size} {}", if deg > 0.0 { positive } else { negative })
}

fn roll_and_pitch(roll_deg: f64, pitch_deg: f64) -> String {
    format!(
        "roll {}\npitch {}",
        angle_text(roll_deg, "right", "left"),
        angle_text(pitch_deg, "nose up", "nose down")
    )
}

fn body_text(body: Body) -> String {
    let angles = roll_and_pitch(body.roll_deg, body.pitch_deg);
    let how = match body.source {
        BodySource::Measured => "",
        BodySource::Fitted | BodySource::Travel => " (est.)",
    };
    format!("Against the road{how}:\n{angles}")
}

fn attitude_text(attitude: Attitude) -> String {
    let angles = roll_and_pitch(attitude.roll_deg, attitude.pitch_deg);
    format!("Against level:\n{angles}")
}

fn ground_text(ground: Ground) -> String {
    format!(
        "Road:\nalong {}\nacross {}",
        angle_text(ground.slope_deg, "uphill", "downhill"),
        angle_text(ground.bank_deg, "to right", "to left")
    )
}

#[allow(clippy::cast_possible_truncation)]
fn drawing_data(drawing: Option<Drawing>) -> CarDrawingData {
    let rgb = slint::Color::from_rgb_u8;
    let none = slint::Color::from_argb_u8(0, 0, 0, 0);
    let Some(drawing) = drawing else {
        return CarDrawingData {
            view_width: 1.0,
            view_height: 1.0,
            shapes: model(vec![]),
        };
    };
    let shape = |s: draw::Shape| {
        let (fill, stroke) = match s.part {
            Part::Terrain => (none, rgb(58, 84, 74)),
            Part::Road => (rgb(52, 55, 64), none),
            Part::RoadLines => (none, rgb(150, 156, 170)),
            Part::Path => (none, rgb(255, 64, 220)),
            Part::Ground => (none, rgb(85, 90, 102)),
            Part::Wheel => (rgb(16, 18, 22), rgb(150, 156, 170)),
            Part::Body => (rgb(47, 66, 94), rgb(78, 161, 255)),
            Part::Skin => (rgb(38, 54, 78), none),
            Part::Glass => (rgb(14, 18, 25), none),
            Part::Tread => (rgb(28, 31, 38), none),
            Part::Window => (rgb(24, 30, 40), rgb(78, 120, 170)),
            Part::Arm | Part::Strut => (none, rgb(255, 158, 68)),
            Part::TravelScale => (none, rgb(110, 116, 130)),
            Part::Travel => (rgb(255, 158, 68), none),
        };
        ShapeData {
            commands: s.commands.into(),
            fill,
            stroke,
        }
    };
    CarDrawingData {
        view_width: drawing.width as f32,
        view_height: drawing.height as f32,
        shapes: model(drawing.shapes.into_iter().map(shape).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrees_that_round_to_zero_have_no_sign() {
        assert_eq!(signed_degrees(-0.04), "0.0\u{b0}");
        assert_eq!(signed_degrees(-0.4), "-0.4\u{b0}");
        assert_eq!(signed_degrees(1.26), "+1.3\u{b0}");
    }

    #[test]
    fn strut_lengths_are_shown_as_lengths() {
        let travel = |recorded: [f64; 4]| WheelTravel {
            recorded_mm: PerCorner(recorded),
            change_mm: PerCorner([-41.0, -22.0, 41.0, 63.0]),
        };
        let texts = wheel_texts(travel([-331.0, -309.0, -237.0, -216.0]), None);
        assert_eq!(texts[0], "FL\n331 mm\n-41");
        let lift = Lift {
            height_mm: PerCorner([124.0, 0.0, 9.0, 0.0]),
            front_roll_deg: 4.6,
            rear_roll_deg: 0.0,
            pitch_deg: 0.0,
        };
        let texts = wheel_texts(travel([-3.0, 109.0, 37.0, 16.0]), Some(lift));
        assert_eq!(texts[0], "FL\n-3 mm\n-41\n12 cm up", "travel around zero");
        assert_eq!(texts[2], "RL\n37 mm\n+41");
    }

    #[test]
    fn forces_are_named_by_direction() {
        let force = Force {
            right_g: -0.3,
            forward_g: 0.4,
        };
        assert_eq!(
            force_text(force, true),
            "Cornering\n0.30 g left\n\nAlong the car\n0.40 g forwards\n\nTotal\n0.50 g"
        );
        assert!(force_text(force, false).contains("0.30 g (-)"));
        let still = Force {
            right_g: 0.001,
            forward_g: -0.001,
        };
        assert!(force_text(still, true).starts_with("Cornering\n0.00 g\n"));
    }

    #[test]
    fn texts_name_the_side_only_when_it_is_known() {
        let steering = |value, unit, to_right| {
            steering_text(Some(Steering {
                value,
                unit,
                to_right,
            }))
        };
        assert_eq!(
            steering(-0.42, Unit::Ratio, Some(-0.42)),
            "Steering 42% left"
        );
        assert_eq!(
            steering(-90.0, Unit::Degrees, Some(0.5)),
            "Steering 90\u{b0} right"
        );
        assert_eq!(steering(-90.0, Unit::Degrees, None), "Steering -90\u{b0}");
        assert_eq!(
            steering(-0.002, Unit::Ratio, Some(-0.002)),
            "Steering straight"
        );
        assert_eq!(steering_text(None), "Steering not recorded");
        let body = Body {
            roll_deg: -1.25,
            pitch_deg: 0.04,
            front_roll_deg: -1.3,
            rear_roll_deg: -1.2,
            source: BodySource::Fitted,
        };
        assert_eq!(
            body_text(body),
            "Against the road (est.):\nroll 1.2\u{b0} left\npitch 0.0\u{b0}"
        );
        let measured = Body {
            source: BodySource::Measured,
            ..body
        };
        assert!(body_text(measured).starts_with("Against the road:\n"));
        let ground = Ground {
            slope_deg: -4.4,
            bank_deg: 2.1,
            source: GroundSource::ContactPoints,
        };
        assert_eq!(
            ground_text(ground),
            "Road:\nalong 4.4\u{b0} downhill\nacross 2.1\u{b0} to right"
        );
    }
}
