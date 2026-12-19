//! Read-only Kubernetes data layer for kubeUI.
//!
//! Nothing in this crate mutates the cluster, execs into pods, or reads Secrets.

pub mod client;
pub mod error;
pub mod logs;
pub mod metrics;
pub mod model;
pub mod overview;
pub mod registry;
pub mod state;
pub mod util;

pub use client::Cluster;
pub use error::{Error, Result};
pub use registry::{ClusterStatus, Registry};
pub use state::ClusterState;
