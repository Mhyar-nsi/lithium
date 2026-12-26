//! Core domain logic for Lithium.
//!
//! This crate has no dependency on HTTP, the database implementation or any
//! runtime adapter. It defines the domain types, configuration, validation,
//! path layout and the deployment state machine shared by every component.

pub mod config;
pub mod detect;
pub mod error;
pub mod model;
pub mod paths;
pub mod project;
pub mod resource;
pub mod state;
pub mod validation;

pub use error::{LithiumError, Result};
