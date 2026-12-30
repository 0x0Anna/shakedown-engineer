//! What the car was doing at one moment, from logged channels (UI-free).
//!
//! This is geometry, not a physics simulation. [`Replay`] prepares a session
//! once; [`Replay::pose`] then answers for any time, quickly enough to follow
//! a dragged cursor. [`draw`] turns a pose into outlines for a top and side
//! view and one of each axle.
//!
//! Position, steering, suspension travel and the car's angles against the
//! horizon are recorded. The body's lean on its wheels is estimated from travel
//! (see [`sde_analysis::AttitudeTrace`]), and so is camber, on a generic strut
//! suspension unless the simulator records it. The ground under the wheels is
//! measured or worked out, depending on the game (see [`Ground`]).

pub mod draw;
mod ground;
mod outline;
mod pose;
mod road;
pub mod scope;
mod suspension;

pub use ground::{Attitude, Ground, GroundSource, Steepest};
pub use outline::Outline;
pub use pose::{
    Body, Camber, CamberSource, CarPose, Replay, Steering, WheelTravel, Yaw, YawSource,
};
pub use road::{HeightOf, Profile, Road, Station, STATION_SPACING_M};
