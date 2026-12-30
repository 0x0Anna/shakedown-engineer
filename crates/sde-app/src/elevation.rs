//! The elevation profile under the stage map: glue between `sde_viz::Road` and
//! the window.

use sde_core::Session;
use sde_viz::{CarPose, HeightOf, Profile, Replay, Road, STATION_SPACING_M};

use super::AppWindow;

/// Size the profile is drawn at; the panel shows it at exactly this size.
const WIDTH: f64 = 340.0;
const HEIGHT: f64 = 70.0;

/// The profile of the first range that has one. Laps of a recording are on the
/// same road, so more lines would lie on top of each other.
pub struct Elevation {
    range: usize,
    road: Road,
    /// Thinned to what the drawing can show.
    drawn: Profile,
    text: String,
}

impl Elevation {
    /// `None` if the recording has no height, or no angles to tell the ground
    /// from.
    pub fn new(session: &Session, replay: &Replay) -> Option<Self> {
        replay.paths().find_map(|(range, _)| {
            let road = Road::new(session, replay, range, STATION_SPACING_M).ok()?;
            let full = road.profile();
            full.height_range_m?;
            let two_per_pixel = full.length_m / (2.0 * WIDTH);
            let text = summary(&full);
            let drawn = if two_per_pixel > STATION_SPACING_M {
                Road::new(session, replay, range, two_per_pixel)
                    .ok()?
                    .profile()
            } else {
                full
            };
            Some(Self {
                range,
                road,
                drawn,
                text,
            })
        })
    }

    /// The road that range `range` was driven on.
    pub fn road(&self, range: usize) -> Option<&Road> {
        (self.range == range).then_some(&self.road)
    }

    /// Show the profile, with a cursor where the car is.
    pub fn show(&self, window: &AppWindow, poses: &[Option<CarPose>]) {
        window.set_elevation_commands(self.drawn.path_commands(WIDTH, HEIGHT).into());
        window.set_elevation_text(self.text.as_str().into());
        let car = poses.get(self.range).and_then(Option::as_ref);
        let cursor = car
            .and_then(|pose| pose.position)
            .and_then(|at| self.drawn.point_at(at.distance_m, WIDTH, HEIGHT));
        let (x, y) = cursor.unwrap_or_default();
        window.set_elevation_cursor_visible(cursor.is_some());
        #[allow(clippy::cast_possible_truncation)]
        {
            window.set_elevation_cursor_x(x as f32);
            window.set_elevation_cursor_y(y as f32);
        }
    }
}

/// Without a profile its section is hidden.
pub fn clear(window: &AppWindow) {
    window.set_elevation_commands("".into());
    window.set_elevation_text("".into());
    window.set_elevation_cursor_visible(false);
}

fn summary(profile: &Profile) -> String {
    let (low, high) = profile.height_range_m.unwrap_or_default();
    let mut text = format!(
        "{:.0} m up, {:.0} m down, {:.0} m between lowest and highest",
        profile.climb_m,
        profile.descent_m,
        high - low
    );
    if profile.height_of == HeightOf::Car {
        text.push_str(" (height of the car, not the road)");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_says_whose_height_it_is() {
        let mut profile = Profile {
            pieces: vec![vec![(0.0, 100.0), (50.0, 130.4), (90.0, 110.0)]],
            height_of: HeightOf::Ground,
            length_m: 90.0,
            height_range_m: Some((100.0, 130.4)),
            climb_m: 30.4,
            descent_m: 20.4,
        };
        assert_eq!(
            summary(&profile),
            "30 m up, 20 m down, 30 m between lowest and highest"
        );
        profile.height_of = HeightOf::Car;
        assert!(summary(&profile).ends_with("(height of the car, not the road)"));
    }
}
