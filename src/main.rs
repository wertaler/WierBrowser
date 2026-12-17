#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Точка входа WierBrowser. Вся логика — в библиотеке (`src/lib.rs`).

use std::error::Error;

use wierbrowser::address;
use wierbrowser::app::{self, App};
use wierbrowser::paths;
use wierbrowser::storage::Store;

fn main() -> Result<(), Box<dyn Error>> {
    let arg = std::env::args().nth(1);
    if arg.as_deref() == Some("--version") {
        println!("WierBrowser {} (Servo 0.9.0)", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let start = arg.as_deref().and_then(address::resolve);
    let store = Store::open(&paths::data_dir()?)?;
    app::run(start, store)
}
