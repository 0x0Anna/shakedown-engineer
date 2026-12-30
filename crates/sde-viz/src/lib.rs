//! What the car was doing at one moment, from logged channels (UI-free).
//!
//! This is geometry, not a physics simulation. [`Replay`] prepares a session
//! once; [`Replay::pose`] then answers for any time, quickly enough to follow
//! a dragged cursor. [`draw`] turns a pose into outlines for a top and side
//! view and one of each axle.
//!
//! Position, steering, suspension travel and the car's angles against the
//! horizon are recorded. The ground under the wheels is measured or worked out,
//! depending on the game (see [`Ground`]). The car's lean against it is measured
//! too, or estimated from travel with a factor fitted on the recording (see
//! [`BodySource`] and [`Calibration`]). Camber is estimated on a generic strut
//! suspension unless the simulator records it.

mod calibration;
pub mod draw;
mod fit;
mod ground;
mod lift;
mod outline;
mod pose;
mod road;
mod scene;
pub mod scope;
mod suspension;

pub use calibration::{Calibration, CalibrationSource, Line};
pub use ground::{Attitude, DimensionsSource, Ground, GroundSource, Steepest};
pub use lift::Lift;
pub use outline::Outline;
pub use pose::{
    Body, BodySource, Camber, CamberSource, CarPose, Replay, Steering, WheelTravel, Yaw, YawSource,
};
pub use road::{HeightOf, Profile, Road, Station, STATION_SPACING_M};
pub use scene::{scene, Surroundings};
