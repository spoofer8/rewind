#[cfg(windows)]
mod aac;
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod background;
pub mod config;
pub mod tags;
pub mod export;
pub mod media;
pub mod mp4;
#[cfg(windows)]
pub mod player;
#[cfg(windows)]
pub mod recorder;
#[cfg(windows)]
pub mod review;
pub mod share;
#[cfg(windows)]
pub mod theme;
#[cfg(windows)]
pub mod video;

#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod update;
