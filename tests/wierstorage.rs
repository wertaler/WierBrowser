//! Интеграционные проверки WierSession: атомарность, резервная копия, миграция настроек.

use std::fs;

use wierbrowser::storage::{Settings, Store};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("wier-store-it-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn session_survives_corruption_and_updates() {
    let dir = temp_dir("session");
    let store = Store::open(&dir).unwrap();
    let mut session = wierbrowser::storage::SavedSession::default();
    session.tabs = vec![wierbrowser::storage::SavedTab {
        id: 1,
        title: "Страница".into(),
        history: vec![
            "https://servo.org/".into(),
            "https://github.com/servo/servo".into(),
        ],
        index: 1,
        last_active: 100,
        pinned_media: true,
    }];
    session.active = 0;
    session.window = (1280, 900);
    store.save_session(&session).unwrap();
    assert_eq!(store.load_session().as_ref(), Some(&session));

    // Повреждаем основной файл: восстановление из резервной копии.
    fs::write(dir.join("Session").join("session.json"), b"{\"broken\":").unwrap();
    let recovered = store.load_session().unwrap();
    assert_eq!(recovered.tabs.len(), 1);
    assert!(recovered.tabs[0].pinned_media);
    assert_eq!(recovered.tabs[0].history.len(), 2);
}

#[test]
fn settings_roundtrip_with_all_modules() {
    let dir = temp_dir("settings");
    let store = Store::open(&dir).unwrap();
    let mut s = Settings::default();
    s.theme = wierbrowser::storage::ThemeChoice::Glass;
    s.glass.opacity = 33;
    s.glass.color = [200, 100, 50];
    s.glass.web_pages = true;
    s.wallpaper.path = "C:\\фон.png".into();
    s.wallpaper.fit = wierbrowser::storage::WallpaperFit::Cover;
    s.homepage.show_clock = false;
    s.homepage.links.push(wierbrowser::storage::HomeLink {
        title: "Тест".into(),
        url: "https://test.example".into(),
    });
    s.animations = wierbrowser::storage::AnimationsMode::Minimal;
    s.cache = wierbrowser::storage::CacheMode::Mb64;
    s.block.enabled = true;
    s.block.whitelist = vec!["bank.example".into()];
    s.colors.accent = Some([255, 0, 0, 255]);
    s.side = wierbrowser::storage::Side::Bottom;
    s.pinned = false;
    store.save_settings(&s).unwrap();
    let back = store.load_settings();
    assert_eq!(back, s);
}

#[test]
fn v010_settings_file_migrates_without_loss() {
    let dir = temp_dir("migrate");
    fs::write(
        dir.join("settings.json"),
        r#"{ "side": "Right", "pinned": false, "left_width": 310.0, "right_width": 280.0, "always_restore": true }"#,
    )
    .unwrap();
    let store = Store::open(&dir).unwrap();
    let s = store.load_settings();
    assert_eq!(s.side, wierbrowser::storage::Side::Right);
    assert!(!s.pinned);
    assert!((s.right_width - 280.0).abs() < 0.01);
    assert!(s.always_restore);
    // Новые модули получили значения по умолчанию.
    assert_eq!(s.theme, wierbrowser::storage::ThemeChoice::System);
    assert_eq!(s.cache, wierbrowser::storage::CacheMode::Mb16);
    assert!(!s.block.enabled);
    // Перезапись не теряет новые поля.
    store.save_settings(&s).unwrap();
    let raw: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(raw["theme"], "System");
    assert_eq!(raw["cache"], "Mb16");
}

#[test]
fn crash_marker_flow() {
    let dir = temp_dir("marker");
    let store = Store::open(&dir).unwrap();
    assert!(store.was_clean(), "первый запуск считается чистым");
    store.mark(false).unwrap();
    assert!(!store.was_clean());
    store.mark(true).unwrap();
    assert!(store.was_clean());
}
