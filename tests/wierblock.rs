//! Интеграционные проверки WierBlock против реального движка adblock-rust.
//!
//! GUI-сценарии (запуск окна, перетаскивание панели, kill -9) выполняются
//! вручную на Windows: сценарии перечислены в MASTER_SPEC.md, раздел «Испытания».

use std::fs;

use wierbrowser::block::Blocker;
use wierbrowser::storage::BlockSettings;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("wier-it-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn blocker_with_list(dir: &std::path::Path, list_text: &str, whitelist: &[&str]) -> Blocker {
    fs::write(dir.join("easylist.txt"), list_text).unwrap();
    let settings = BlockSettings {
        enabled: true,
        whitelist: whitelist.iter().map(|s| s.to_string()).collect(),
        custom_filters: Vec::new(),
    };
    Blocker::load(dir, &settings)
}

#[test]
fn easylist_style_rules_block_documents_and_scripts() {
    let dir = temp_dir("easylist");
    let list = "\
! заголовок списка
||adserver.example^
-ad-.
||tracker.example.com/path^";
    let b = blocker_with_list(&dir, list, &[]);
    assert!(b.should_block(
        "https://adserver.example/banner.gif",
        "image",
        "GET",
        "https://site.example/"
    ));
    assert!(b.should_block(
        "https://cdn.example/-ad-.js",
        "script",
        "GET",
        "https://site.example/"
    ));
    assert!(!b.should_block("https://site.example/article.html", "document", "GET", ""));
}

#[test]
fn whitelist_beats_list_rules() {
    let dir = temp_dir("whitelist");
    let list = "||ads.example^";
    let b = blocker_with_list(&dir, list, &["example.org"]);
    assert!(b.should_block(
        "https://ads.example/x.js",
        "script",
        "GET",
        "https://other.test/"
    ));
    // Запрос с сайта из белого списка не блокируется.
    assert!(!b.should_block(
        "https://ads.example/x.js",
        "script",
        "GET",
        "https://www.example.org/page"
    ));
    assert!(!b.should_block(
        "https://ads.example/x.js",
        "script",
        "GET",
        "https://example.org"
    ));
}

#[test]
fn disabling_takes_effect_immediately() {
    let dir = temp_dir("disable");
    let mut b = blocker_with_list(&dir, "||ads.example^", &[]);
    assert!(b.should_block("https://ads.example/x", "script", "GET", "https://a.test/"));
    let mut settings = BlockSettings::default();
    settings.enabled = false;
    b.apply_settings(&settings);
    assert!(!b.should_block("https://ads.example/x", "script", "GET", "https://a.test/"));
    settings.enabled = true;
    b.apply_settings(&settings);
    assert!(b.should_block("https://ads.example/x", "script", "GET", "https://a.test/"));
}

#[test]
fn custom_rules_load_together_with_lists() {
    let dir = temp_dir("custom");
    fs::write(dir.join("easylist.txt"), "||from-list.example^").unwrap();
    let settings = BlockSettings {
        enabled: true,
        whitelist: Vec::new(),
        custom_filters: vec!["||from-custom.example^".into()],
    };
    let b = Blocker::load(&dir, &settings);
    assert!(b.should_block(
        "https://from-list.example/x",
        "image",
        "GET",
        "https://a.test/"
    ));
    assert!(b.should_block(
        "https://from-custom.example/x",
        "image",
        "GET",
        "https://a.test/"
    ));
}

#[test]
fn missing_lists_mean_no_engine() {
    let dir = temp_dir("empty");
    let b = Blocker::load(&dir, &BlockSettings::default());
    assert!(!b.should_block(
        "https://anything.example/x",
        "other",
        "GET",
        "https://a.test/"
    ));
}

#[test]
fn request_types_map_to_ubo_cpt_names() {
    // Правило с ограничением по типу ресурса должно работать.
    let dir = temp_dir("types");
    let list = "||cdn.example^$script";
    let b = blocker_with_list(&dir, list, &[]);
    assert!(b.should_block(
        "https://cdn.example/lib.js",
        wierbrowser::block::request_type_from_destination("Script"),
        "GET",
        "https://page.test/"
    ));
    assert!(!b.should_block(
        "https://cdn.example/pic.png",
        wierbrowser::block::request_type_from_destination("Image"),
        "GET",
        "https://page.test/"
    ));
}
