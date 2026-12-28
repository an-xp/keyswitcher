//! Модуль macOS: реализация доступа к системе (активное окно, раскладка),
//! меню-бар UI и режим печати (event tap).

mod code_context;
pub mod event_tap;
pub mod ffi;
pub mod headless;
pub mod keymap;
mod mixed;
pub mod pasteboard;
pub mod sound;
pub mod suggest_panel;
pub mod system;
pub mod ui;

pub use system::MacSystem;
