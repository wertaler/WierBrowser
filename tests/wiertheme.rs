//! Интеграционные проверки WierTheme (палитры, Glass, замены цветов) и настроек.

use wierbrowser::storage::{
    AnimationsMode, BlockSettings, CacheMode, ColorOverrides, GlassSettings, Settings, Side,
    ThemeChoice,
};
use wierbrowser::theme;

#[test]
fn palette_switches_between_light_and_dark() {
    let glass = GlassSettings::default();
    let o = ColorOverrides::default();
    let dark = theme::palette(ThemeChoice::System, Some(true), &glass, &o);
    let light = theme::palette(ThemeChoice::System, Some(false), &glass, &o);
    assert!(dark.background.r() < light.background.r());
    assert!(dark.text.r() > light.text.r());
}

#[test]
fn glass_opacity_follows_settings_and_is_side_independent() {
    let mut glass = GlassSettings::default();
    glass.opacity = 20;
    let a = theme::palette(ThemeChoice::Glass, None, &glass, &ColorOverrides::default());
    glass.opacity = 80;
    let b = theme::palette(ThemeChoice::Glass, None, &glass, &ColorOverrides::default());
    assert!(a.panel.a() < b.panel.a());
    // Side не входит в расчёт палитры: одно и то же стекло при любом положении панели.
    for side in [Side::Top, Side::Bottom, Side::Left, Side::Right] {
        let mut s = Settings::default();
        s.side = side;
        s.theme = ThemeChoice::Glass;
        s.glass.opacity = 40;
        let p1 = theme::palette(s.theme, None, &s.glass, &s.colors);
        s.side = match side {
            Side::Top => Side::Left,
            Side::Left => Side::Top,
            other => other,
        };
        let p2 = theme::palette(s.theme, None, &s.glass, &s.colors);
        assert_eq!(
            p1.panel, p2.panel,
            "Glass не должен зависеть от положения панелей"
        );
    }
}

#[test]
fn glass_saturation_and_brightness_change_tint() {
    let mut glass = GlassSettings::default();
    glass.color = [100, 150, 200];
    let base = theme::palette(ThemeChoice::Glass, None, &glass, &ColorOverrides::default());
    glass.saturation = 200;
    let saturated = theme::palette(ThemeChoice::Glass, None, &glass, &ColorOverrides::default());
    // При повышенной насыщенности разброс каналов увеличивается.
    let spread = |p: theme::Palette| {
        let [r, g, b] = [p.panel.r() as i32, p.panel.g() as i32, p.panel.b() as i32];
        (r - g).abs() + (g - b).abs() + (r - b).abs()
    };
    assert!(spread(saturated) > spread(base));
}

#[test]
fn color_overrides_apply_to_palette() {
    let o = ColorOverrides {
        text: Some([10, 200, 30, 255]),
        background: Some([1, 1, 2, 255]),
        ..Default::default()
    };
    let p = theme::palette(ThemeChoice::Dark, None, &GlassSettings::default(), &o);
    assert_eq!(p.text, egui::Color32::from_rgb(10, 200, 30));
    assert_eq!(p.background, egui::Color32::from_rgb(1, 1, 2));
}

#[test]
fn animation_durations_within_spec() {
    // Раздел 15 ТЗ: быстрые 250 мс, обычные 350 мс, меню до 500 мс.
    assert_eq!(theme::animation_time(AnimationsMode::All, true), Some(0.25));
    assert_eq!(
        theme::animation_time(AnimationsMode::All, false),
        Some(0.35)
    );
    assert!(theme::animation_time(AnimationsMode::Minimal, false).unwrap() < 0.25);
    assert_eq!(theme::animation_time(AnimationsMode::Off, false), None);
}

#[test]
fn settings_defaults_match_spec() {
    let s = Settings::default();
    assert_eq!(s.theme, ThemeChoice::System);
    assert_eq!(s.cache, CacheMode::Mb16);
    assert!(!s.block.enabled);
    assert!(s.homepage.show_clock);
    assert_eq!(s.homepage.columns, 5);
    // Кеш по умолчанию 16 МБ (раздел 5 ТЗ).
    assert_eq!(s.cache.bytes(), 16 * 1024 * 1024);
    let _ = BlockSettings::default();
}
