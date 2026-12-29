//! What the car was doing at one moment, from logged channels (UI-free).
//!
//! This is geometry, not a physics simulation. [`Replay`] prepares a session
//! once; [`Replay::pose`] then answers for any time, quickly enough to follow
//! a dragged cursor. [`draw`] turns a pose into outlines for a top and side
//! view and one of each axle.
//!
//! Position, steering and suspension travel are recorded. Roll and pitch are
//! estimated from travel (see [`sde_analysis::AttitudeTrace`]), and so is camber, on a generic strut
//! suspension unless the simulator records it.

pub mod draw;
mod outline;
mod pose;
pub mod scope;
mod suspension;

pub use outline::Outline;
pub use pose::{
    Body, Camber, CamberSource, CarPose, Replay, Steering, WheelTravel, Yaw, YawSource,
};
