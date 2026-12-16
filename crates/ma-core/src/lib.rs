pub mod config;
pub mod detect;
pub mod keys;
pub mod manager;
pub mod palette;
pub mod pane;
pub mod procenv;
pub mod pty;
pub mod responder;
pub mod screen;
pub mod server;
pub mod tap;
pub mod mirror;

pub use config::Config;
pub use manager::{Manager, UiEvent};
