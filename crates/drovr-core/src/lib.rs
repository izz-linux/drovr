//! drovr core: shared state, agent lifecycle, the coordination MCP server,
//! and Jira / Confluence / Slack lookups. Used by the desktop app and the CLI.

pub mod catalogue;
pub mod cleanup;
pub mod config;
pub mod confluence;
pub mod context;
pub mod datadog;
pub mod engine;
pub mod harness;
pub mod insights;
pub mod ledger;
pub mod mcp;
pub mod memory;
pub mod models;
pub mod outcomes;
pub mod pr_review;
pub mod prompts;
pub mod push;
pub mod quick_wins;
pub mod quota;
pub mod releases;
pub mod remote;
pub mod reports;
pub mod retro;
pub mod review;
pub mod rules;
pub mod self_improve;
pub mod sessions;
pub mod shell;
pub mod skills;
pub mod sources;
pub mod spend;
pub mod stages;
pub mod store;
pub mod watch;

pub use config::Config;
pub use engine::{Engine, NewAgent};
pub use store::Store;
