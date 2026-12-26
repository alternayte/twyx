//! The one per-user daemon: layouts, workspaces, worktrees, agents, the inbox,
//! review, checks, recipes, trust, the API, SQLite and the Git CLI.
//!
//! This crate is the only place that opens the database or runs Git.

mod adoption;
mod agents;
mod api;
mod away;
mod bells;
mod checks;
mod colours;
pub mod daemon;
mod documents;
mod files;
mod git;
mod github;
mod holders;
mod inbox;
mod inject;
mod landing;
mod logs;
mod loops;
mod names;
mod notes;
mod origin;
mod outgoing;
pub mod peer;
mod ports;
mod reads;
mod reap;
mod recipes;
mod resume;
mod review;
mod reviewers;
mod revive;
mod setup;
mod ship;
mod store;
mod tabs;
mod tasks;
mod workspaces;
mod worktrees;
