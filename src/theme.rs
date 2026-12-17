//! WierTheme: четыре темы (System, Dark, Light, Glass) и пользовательские цвета.
//!
//! Glass — независимый визуальный слой: применяется одинаково при любом
//! положении панелей вкладок. Смена положения панелей не меняет тему.

use egui::{Color32, CornerRadius, Stroke, Theme, ThemePreference, Visuals};

use crate::storage::{AnimationsMode, ColorOverrides, GlassSettings, ThemeChoice};

/// Длительности анимаций в секундах (раздел 15 ТЗ). `None` — анимации выключены.
pub fn animation_time(mode: AnimationsMode, fast: bool) -> Option<f32> {
    match mode {
        AnimationsMode::Off => None,
        AnimationsMode::Minimal => Some(if fast { 0.12 } else { 0.2 }),
        AnimationsMode::All => Some(match fast {
            true => 0.25,  // быстрые переходы
            false => 0.35, // обычные анимации
        }),
    }
}

/// Полный набор цветов интерфейса.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub background: Color32,
    /// Панель вкладок и панель навигации.
    pub panel: Color32,
    /// Адресная строка и поля ввода.
    pub address_bar: Color32,
    pub active_tab: Color32,
    pub inactive_tab: Color32,
    pub text: Color32,
    pub secondary_text: Color32,
    pub accent: Color32,
    pub border: Color32,
    /// Меню и всплывающие окна.
    pub popup: Color32,
}

fn base_dark() -> Palette {
    Palette {
        background: Color32::from_rgb(20, 20, 24),
        panel: Color32::from_rgb(28, 28, 33),
        address_bar: Color32::from_rgb(40, 40, 46),
        active_tab: Color32::from_rgb(52, 52, 60),
        inactive_tab: Color32::from_rgb(34, 34, 40),
        text: Color32::from_rgb(226, 226, 232),
        secondary_text: Color32::from_rgb(150, 150, 160),
        accent: Color32::from_rgb(90, 130, 255),
        border: Color32::from_rgb(48, 48, 56),
        popup: Color32::from_rgb(36, 36, 42),
    }
}

fn base_light() -> Palette {
    Palette {
        background: Color32::from_rgb(245, 245, 247),
        panel: Color32::from_rgb(235, 235, 239),
        address_bar: Color32::from_rgb(255, 255, 255),
        active_tab: Color32::from_rgb(255, 255, 255),
        inactive_tab: Color32::from_rgb(226, 226, 231),
        text: Color32::from_rgb(35, 35, 40),
        secondary_text: Color32::from_rgb(110, 110, 120),
        accent: Color32::from_rgb(60, 105, 230),
        border: Color32::from_rgb(205, 205, 212),
        popup: Color32::from_rgb(252, 252, 254),
    }
}

/// Собирает палитру для выбранной темы.
///
/// - `system_dark` — актуальная тема Windows (`None`, если система её не сообщила).
/// - Glass строится на тёмной базе и добавляет прозрачность цвету стекла.
pub fn palette(
    choice: ThemeChoice,
    system_dark: Option<bool>,
    glass: &GlassSettings,
    overrides: &ColorOverrides,
) -> Palette {
    let base = match choice {
        ThemeChoice::Light => base_light(),
        ThemeChoice::System => {
            if system_dark.unwrap_or(true) {
                base_dark()
            } else {
                base_light()
            }
        }
        ThemeChoice::Dark | ThemeChoice::Glass => base_dark(),
    };

    let mut p = base;
    if choice == ThemeChoice::Glass {
        let g = glass.clamped();
        // Общая прозрачность интерфейса; панели могут иметь собственную.
        let panel_alpha = if g.panel_opacity >= 100 {
            g.opacity
        } else {
            g.panel_opacity
        };
        let alpha = |percent: u8| ((percent as f32 / 100.0) * 255.0) as u8;
        // Цвет стекла с учётом насыщенности и яркости.
        let rgb = adjust_color(g.color, g.saturation, g.brightness);
        let glassed =
            |_c: Color32, a: u8| Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha(a));
        p.background = glassed(p.background, g.opacity);
        p.panel = glassed(p.panel, panel_alpha);
        p.address_bar = glassed(p.address_bar, g.opacity);
        p.active_tab = glassed(p.active_tab, g.opacity);
        p.inactive_tab = glassed(p.inactive_tab, g.opacity);
        p.popup = glassed(p.popup, g.opacity);
        p.border = glassed(p.border, g.opacity);
    }
    apply_overrides(&mut p, overrides);
    p
}

/// Простая коррекция цвета: насыщенность и яркость в процентах.
pub fn adjust_color(rgb: [u8; 3], saturation_pct: u8, brightness_pct: u8) -> [u8; 3] {
    let [r, g, b] = [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32];
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let s = saturation_pct as f32 / 100.0;
    let b_f = brightness_pct as f32 / 100.0;
    let channel = |c: f32| {
        let shifted = lum + (c - lum) * s;
        (shifted * b_f).round().clamp(0.0, 255.0) as u8
    };
    [channel(r), channel(g), channel(b)]
}

fn apply_overrides(p: &mut Palette, o: &ColorOverrides) {
    let rgba = |v: &[u8; 4]| Color32::from_rgba_unmultiplied(v[0], v[1], v[2], v[3]);
    if let Some(v) = &o.background {
        p.background = rgba(v);
    }
    if let Some(v) = &o.panel {
        p.panel = rgba(v);
    }
    if let Some(v) = &o.address_bar {
        p.address_bar = rgba(v);
    }
    if let Some(v) = &o.active_tab {
        p.active_tab = rgba(v);
    }
    if let Some(v) = &o.inactive_tab {
        p.inactive_tab = rgba(v);
    }
    if let Some(v) = &o.text {
        p.text = rgba(v);
    }
    if let Some(v) = &o.secondary_text {
        p.secondary_text = rgba(v);
    }
    if let Some(v) = &o.accent {
        p.accent = rgba(v);
    }
    if let Some(v) = &o.border {
        p.border = rgba(v);
    }
}

/// Применяет тему и палитру к egui. Вызывается каждый кадр: применения дёшево,
/// а изменение настроек действует сразу, без перезапуска.
pub fn apply(
    ctx: &egui::Context,
    choice: ThemeChoice,
    system_dark: Option<bool>,
    glass: &GlassSettings,
    overrides: &ColorOverrides,
    animations: AnimationsMode,
) -> Palette {
    // Базовый (dark/light) режим egui: нужен для курсора, теней и системных деталей.
    let pref = match choice {
        ThemeChoice::System => ThemePreference::System,
        ThemeChoice::Light => ThemePreference::Light,
        ThemeChoice::Dark | ThemeChoice::Glass => ThemePreference::Dark,
    };
    ctx.options_mut(|o| o.theme_preference = pref);
    let egui_theme = match choice {
        ThemeChoice::System => {
            if system_dark.unwrap_or(true) {
                Theme::Dark
            } else {
                Theme::Light
            }
        }
        ThemeChoice::Light => Theme::Light,
        ThemeChoice::Dark | ThemeChoice::Glass => Theme::Dark,
    };
    ctx.set_theme(egui_theme);

    let p = palette(choice, system_dark, glass, overrides);
    let dark_mode = match choice {
        ThemeChoice::Light => false,
        ThemeChoice::Dark | ThemeChoice::Glass => true,
        ThemeChoice::System => system_dark.unwrap_or(true),
    };
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        let base = if dark_mode {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        // Начинаем от эталонных visuals: сохраняем согласованность теней, скроллбаров
        // и состояний виджетов, затем накладываем свою палитру.
        *v = base;
        v.dark_mode = dark_mode;
        v.panel_fill = p.panel;
        v.window_fill = p.popup;
        v.extreme_bg_color = p.address_bar;
        v.faint_bg_color = p.inactive_tab;
        v.window_stroke = Stroke::new(1.0, p.border);
        v.selection.bg_fill = p.accent.gamma_multiply(0.4);
        v.selection.stroke = Stroke::new(1.0, p.accent);
        v.override_text_color = Some(p.text);
        v.widgets.noninteractive.bg_fill = p.panel;
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        v.widgets.inactive.weak_bg_fill = p.inactive_tab;
        v.widgets.inactive.bg_fill = p.inactive_tab;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.hovered.weak_bg_fill = p.active_tab.gamma_multiply(0.7);
        v.widgets.hovered.bg_fill = p.active_tab.gamma_multiply(0.7);
        v.widgets.active.weak_bg_fill = p.active_tab;
        v.widgets.active.bg_fill = p.active_tab;
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        v.text_cursor.stroke = Stroke::new(2.0, p.accent);
        // Меню и окна без тяжёлых теней: меньше перерисовки и нагрузки GPU.
        v.window_shadow = egui::Shadow::NONE;
        v.popup_shadow = egui::Shadow::NONE;
        style.animation_time = animation_time(animations, false).unwrap_or(0.0);
    });
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_follows_windows_theme() {
        let glass = GlassSettings::default();
        let o = ColorOverrides::default();
        let dark = palette(ThemeChoice::System, Some(true), &glass, &o);
        let light = palette(ThemeChoice::System, Some(false), &glass, &o);
        assert!(dark.background.r() < light.background.r());
        // Если система не сообщила тему, по умолчанию тёмная.
        assert_eq!(palette(ThemeChoice::System, None, &glass, &o), dark);
    }

    #[test]
    fn glass_is_transparent_and_colored() {
        let mut g = GlassSettings::default();
        g.color = [10, 20, 30];
        g.opacity = 50;
        let p = palette(ThemeChoice::Glass, None, &g, &ColorOverrides::default());
        assert!(p.panel.a() < 255, "панель Glass должна быть полупрозрачной");
        // Color32 хранится в premultiplied-виде: сравниваем через тот же конструктор.
        assert_eq!(
            p.panel,
            Color32::from_rgba_unmultiplied(10, 20, 30, 127),
            "цвет стекла переносится в панель"
        );
        // Тёмная база для контента не меняется: текст остаётся светлым.
        assert!(p.text.r() > 150);
    }

    #[test]
    fn glass_independent_of_side() {
        // Glass не зависит от Side: палитра строится без ссылки на положение панелей.
        let mut g = GlassSettings::default();
        g.opacity = 30;
        let a = palette(ThemeChoice::Glass, None, &g, &ColorOverrides::default());
        g.opacity = 90;
        let b = palette(ThemeChoice::Glass, None, &g, &ColorOverrides::default());
        assert!(a.panel.a() < b.panel.a());
    }

    #[test]
    fn overrides_replace_colors() {
        let o = ColorOverrides {
            panel: Some([1, 2, 3, 255]),
            accent: Some([200, 10, 10, 255]),
            ..Default::default()
        };
        let p = palette(ThemeChoice::Dark, None, &GlassSettings::default(), &o);
        assert_eq!(p.panel, Color32::from_rgb(1, 2, 3));
        assert_eq!(p.accent, Color32::from_rgb(200, 10, 10));
        assert_ne!(p.text, Color32::from_rgb(0, 0, 0));
    }

    #[test]
    fn adjust_color_extremes() {
        assert_eq!(adjust_color([100, 100, 100], 100, 100), [100, 100, 100]);
        assert_eq!(adjust_color([100, 100, 100], 100, 200), [200, 200, 200]);
        // Насыщенность 0 даёт оттенки серого на яркости люминанты (≈93).
        assert_eq!(adjust_color([50, 100, 150], 0, 100), [93, 93, 93]);
    }

    #[test]
    fn animation_modes() {
        assert_eq!(animation_time(AnimationsMode::Off, false), None);
        assert!(animation_time(AnimationsMode::All, true).unwrap() <= 0.25);
        assert!(animation_time(AnimationsMode::All, false).unwrap() <= 0.35);
        assert!(animation_time(AnimationsMode::Minimal, false).unwrap() < 0.25);
    }
}
