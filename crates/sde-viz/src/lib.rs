//! What the car was doing at one moment, from logged channels (UI-free).
//!
//! This is geometry, not a physics simulation. [`Replay`] prepares a session
//! once; [`Replay::pose`] then answers for any time, quickly enough to follow
//! a dragged cursor. [`draw`] turns a pose into outlines for a top, side and
//! rear view.
//!
//! Position, steering and suspension travel are recorded. Roll and pitch are
//! estimated from travel (see [`sde_analysis::AttitudeTrace`]).

pub mod draw;
mod pose;

pub use pose::{Body, CarPose, Replay, Steering, WheelTravel, Yaw, YawSource};
