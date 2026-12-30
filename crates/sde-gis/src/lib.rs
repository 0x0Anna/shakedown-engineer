//! Track geometry and map projection over [`sde_core::Session`] (UI-free).
//!
//! ```no_run
//! use sde_gis::{detect_corners, CornerOptions, TrackPath, Viewport};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let session = sde_core::Session::load("stage.csv".as_ref())?;
//! let path = TrackPath::from_session(&session, session.default_range())?;
//! let view = Viewport::fit(path.bounds(), 800.0, 600.0, 20.0);
//! let outline = path.project(&view, 0.5);            // polylines in pixels
//! let corners = detect_corners(&path, CornerOptions::default());
//! let hit = path.nearest_on_screen(&view, 410.0, 200.0, 15.0); // -> time, distance
//! # Ok(()) }
//! ```
//!
//! # Coordinates
//!
//! A path lies on a flat map in metres: `x` grows to the right, `y` *up*, and
//! left turns are counter-clockwise. [`Viewport`] does the flip to screen
//! coordinates.
//!
//! AC Rally's world is Y-up with X and Z on the ground. Seen from above, game
//! Z goes on the map's horizontal axis and game X on the vertical one, the
//! same swap `acr_telemetry` uses for its reference shapefiles. Plotting X
//! across and Z up would mirror every corner. The handedness was checked on a
//! real 0.7 capture: with this mapping the right-hand tyre contact points lie
//! to the right of the direction of travel, and `heading` equals the map
//! direction negated (it grows clockwise). `tests/acr_fixture.rs` keeps both
//! checks. Nothing says which way is north, so the map is not a compass:
//! turn it to suit with [`Viewport::fit_turned`] and
//! [`TrackPath::overall_direction`].
//!
//! RBR's world is Z-up and right-handed, so X goes across and Y up. Its axes and
//! `yaw` come from other programs' descriptions, not from a capture checked here.
//!
//! # Distance
//!
//! [`TrackPoint::distance_m`] is measured along the plotted line, on the
//! ground plane. It is close to, but not the same as, the session's distance
//! channel or [`sde_core::compare::Run`] distance. Link a map to a graph
//! through time, which both share.

mod corners;
mod geojson;
mod ground;
mod overlay;
mod path;
mod stage;
mod surface;
mod view;

pub use corners::{detect_corners, Corner, CornerOptions, Direction};
pub use geojson::to_geojson;
pub use ground::{Corridor, GroundBuilder, GroundMesh, GroundPoint, GroundTriangle};
pub use overlay::{
    channel_intervals, event_overlay, value_overlay, EventSpan, OverlayRun, ValueOverlay,
};
pub use path::{logged_direction, PathPosition, PositionSource, TrackError, TrackPath, TrackPoint};
pub use stage::{acr_ground, driven_stage, DrivenStage, StageProbe};
pub use surface::RoadSurface;
pub use view::{svg_path_commands, Bounds, NearestPoint, Viewport};

#[cfg(test)]
mod test_util;
