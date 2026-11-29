//! The cogs app: one Rust program for Android (and, later, desktop and the web).
//! The audio callback owns the engine and runs the machine; everything else talks to it through rings and a lock
//! it never waits on.
pub mod midi;
pub mod play;
/// Each sounding part's spectrum, for the stage's glow.
pub mod glow;
pub mod out;
#[cfg(feature = "gui")]
pub mod rec;
#[cfg(not(target_arch = "wasm32"))]
pub mod sample;
#[cfg(feature = "gui")]
pub mod stage;
#[cfg(feature = "gui")]
pub mod wave_ui;
#[cfg(all(feature = "gui", target_os = "android"))]
pub mod ui;
#[cfg(all(feature = "gui", target_arch = "wasm32"))]
pub mod web;
/// The bridge between the web page's UI and its audio worklet: the messages both sides speak.
pub mod link;
#[cfg(all(feature = "gui", target_os = "android"))]
mod android;
#[cfg(all(feature = "gui", target_os = "android"))]
mod aaudio;

/// The worlds that ship with the app; the first is the one it starts with.
pub const WORLDS: [(&str, &str); 2] = [
    ("Minimal Dub House", include_str!("../worlds/minimal-dub-house.json")),
    ("Deep Dub House", include_str!("../../../../cogs/src/default-world.json")),
];
