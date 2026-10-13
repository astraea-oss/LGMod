//! Disposable M0a projection spike.
//!
//! This crate intentionally proves filesystem and lifecycle contracts before
//! LGMod commits to its production daemon/API structure.

pub mod baseline;
pub mod cp77;
pub mod launch;
pub mod manifest;
pub mod mountinfo;
pub mod projection;
pub mod reservation;
