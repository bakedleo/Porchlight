//! Porchlight core: everything that does not touch Windows, so it can be unit-tested anywhere.

pub mod core {
    pub mod address;
    pub mod appearance;
    pub mod clip;
    pub mod past;
    pub mod events;
    pub mod hold;
    pub mod icon;
    pub mod lifecycle;
    pub mod misc;
    pub mod model;
    pub mod panel;
    pub mod monitor;
    pub mod placement;
    pub mod problem;
    pub mod protect;
    pub mod rules;
    pub mod settings;
    pub mod shared_stack;
    pub mod snooze;
    pub mod thumbs;
    pub mod update;
    pub mod zoom;
    pub mod layout;
}

pub use crate::core::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
