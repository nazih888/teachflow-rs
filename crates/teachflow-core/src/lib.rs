//! Teachflow core — domain model and pure engine logic.
//!
//! Five cooperating systems:
//!   Perception -> World Model -> Reasoning -> Execution -> Verification
//!
//! Everything in this crate is deterministic and testable without a browser.
//! Browser/terminal adapters live in `teachflow-computer`; orchestration, the
//! brain providers and the local web UI live in `teachflow-app`.

pub mod completion;
pub mod computer;
pub mod context;
pub mod credentials;
pub mod desktop;
pub mod diff;
pub mod intent;
pub mod intervention;
pub mod permissions;
pub mod planner;
pub mod progress;
pub mod protocol;
pub mod provider;
pub mod recovery;
pub mod types;
pub mod world;

pub use types::*;
