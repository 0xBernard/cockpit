//! Phase 0 contracts, observed wire-format parsers, and local persistence skeleton.
//! No provider processes or HTTP services are started by this crate.
pub mod backend;
pub mod config;
pub mod migrations;
pub mod parsers;
pub mod quota;
pub use backend::*;
pub use quota::{ProviderQuota, QuotaStatus, QuotaWindow, QuotaWindowKind};
