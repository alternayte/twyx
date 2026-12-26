//! Headless models that both clients share.
//!
//! Commands and keymap, layout tree, inbox, review and diff model, Markdown
//! AST, theme tokens, tuning values. No I/O beyond config parsing.

pub mod agent;
pub mod check;
pub mod config;
pub mod diff;
pub mod inbox;
pub mod integration;
pub mod keys;
pub mod landing;
pub mod launch;
pub mod layout;
pub mod links;
pub mod loops;
pub mod machine;
pub mod markdown;
pub mod palette;
pub mod pane;
pub mod paths;
pub mod quote;
pub mod recipe;
pub mod review;
pub mod runs;
pub mod select;
pub mod setup;
pub mod specimen;
pub mod task;
pub mod text;
pub mod theme;
pub mod tuning;
