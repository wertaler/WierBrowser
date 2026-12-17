//! Библиотека WierBrowser: вся логика приложения на Rust.
//!
//! Разделение lib/bin позволяет запускать интеграционные тесты (`tests/`)
//! без дублирования кода; бинарник — только точка входа.

pub mod address;
pub mod app;
pub mod block;
pub mod dock;
pub mod glass;
pub mod history;
pub mod homepage;
pub mod input;
pub mod paths;
pub mod settings_ui;
pub mod storage;
pub mod theme;
pub mod ui;
pub mod wallpaper;
