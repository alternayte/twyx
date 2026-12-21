//! The terminal client: compositor, emitter and chrome widgets.
//!
//! Ratatui draws the chrome into a buffer. Pane cells go into the frame grid
//! directly, through the twyx emitter.

pub mod app;
pub mod chrome;
pub mod clipboard;
pub mod compositor;
pub mod document;
pub mod emitter;
pub mod input;
pub mod mouse;
pub mod notify;
pub mod opener;
pub mod overlay;
pub mod probe;
pub mod reader;
pub mod recolour;
pub mod review;
pub mod specimen;
pub mod terminal;
