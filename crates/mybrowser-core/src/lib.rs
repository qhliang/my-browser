//! Core library for the mybrowser CLI/server.

pub mod config;
pub mod cookies;
pub mod engine;
pub mod error;
pub mod paths;
pub mod pool;
pub mod snapshot;

pub use config::Config;
pub use error::{Error, Result};
