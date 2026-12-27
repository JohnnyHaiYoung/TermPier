//! TermPier core library for the B01 desktop workspace batch.
//!
//! The crate is split into UI-independent state (model, config, workspace,
//! layout, shortcuts, menu, store, cli, demo) and the egui desktop layer
//! (app, theme). Core modules never open network connections or start shells.

pub mod app;
pub mod cli;
pub mod config;
pub mod credentials;
pub mod database;
pub mod demo;
pub mod host_tools;
pub mod layout;
pub mod m0;
pub mod m1;
pub mod menu;
pub mod model;
pub mod monitor;
pub mod sftp_ops;
pub mod sftp_transfer;
pub mod shortcuts;
pub mod ssh;
pub mod store;
pub mod theme;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
