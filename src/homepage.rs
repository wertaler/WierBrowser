//! Домашняя страница: поиск Google по явному запросу, быстрые ссылки, часы и обои.
//!
//! Страница рисуется интерфейсом (egui) поверх пустой вкладки `about:blank`,
//! поэтому она не создаёт сетевых запросов сама по себе: ни погоды, ни новостей,
//! ни предварительных подсказок (разделы 6 и 17 ТЗ).

use std::time::Duration;

use chrono::{Local, Timelike};
use egui::{Align2, FontId, Rect, Sense, TextEdit, Ui, Vec2, pos2};

use crate::address::resolve;
use crate::storage::WallpaperFit;
use crate::theme::Palette;

pub struct Homepage {
    pub search: String,
}

impl Default for Homepage {
    fn default() -> Self {
        Self {
            search: String::new(),
        }
    }
}

pub enum Outcome {
    Go(String),
}

impl Homepage {
    /// Рисует домашнюю страницу в области `rect` в отдельном слое интерфейса.
    /// Слой `Order::Middle` перехватывает щелчки: они не уходят в пустую веб-страницу.
    pub fn show_layer(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        settings: &crate::storage::HomepageSettings,
        wallpaper: Option<&egui::TextureHandle>,
        wallpaper_fit: WallpaperFit,
        wallpaper_dim: u8,
        palette: &Palette,
    ) -> Option<Outcome> {
        let mut outcome = None;
        egui::Area::new(egui::Id::unique("wier-homepage"))
            .order(egui::Order::Middle)
            .fixed_pos(rect.min)
            .constrain_to(rect)
            .interactable(true)
            .show(ctx, |ui| {
                // Регистрируем всю область: слой должен закрывать всю страницу.
                ui.allocate_rect(rect, Sense::hover());
                outcome = self.show(
                    ui,
                    rect,
                    settings,
                    wallpaper,
                    wallpaper_fit,
                    wallpaper_dim,
                    palette,
                );
            });
        outcome
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        settings: &crate::storage::HomepageSettings,
        wallpaper: Option<&egui::TextureHandle>,
        fit: WallpaperFit,
        dim: u8,
        palette: &Palette,
    ) -> Option<Outcome> {
        let painter = ui.painter_at(rect);
        // Фон: обои, если включены, иначе фон темы.
        match wallpaper {
            Some(t) => crate::wallpaper::paint(&painter, t, rect, fit, dim),
            None => {
                painter.rect_filled(rect, 0.0, palette.background);
            }
        }

        let now = Local::now();
        // Часы обновляются раз в 30 секунд: постоянных анимаций нет, перерисовка
        // запрашивается только пока открыта домашняя страница.
        ui.ctx().request_repaint_after(Duration::from_secs(30));

        let mut outcome = None;
        let center_x = rect.center().x;
        let mut top = rect.min.y + rect.height() * 0.16;

        if settings.show_clock {
            let time = now.format("%H:%M").to_string();
            let date = now.format("%d.%m.%Y").to_string();
            painter.text(
                pos2(center_x, top),
                Align2::CENTER_CENTER,
                time,
                FontId::proportional(52.0),
                palette.text,
            );
            top += 40.0;
            painter.text(
                pos2(center_x, top),
                Align2::CENTER_CENTER,
                date,
                FontId::proportional(16.0),
                palette.secondary_text,
            );
            top += 44.0;
        } else {
            painter.text(
                pos2(center_x, top),
                Align2::CENTER_CENTER,
                greeting_hour(now.hour()),
                FontId::proportional(30.0),
                palette.text,
            );
            top += 48.0;
        }

        // Центральная строка поиска: запрос отправляется только по Enter —
        // во время набора никаких обращений к Google нет.
        let search_width = (rect.width() * 0.5).clamp(320.0, 620.0);
        let search_rect =
            Rect::from_center_size(pos2(center_x, top), Vec2::new(search_width, 36.0));
        let edit = TextEdit::singleline(&mut self.search)
            .id(egui::Id::unique("wier-homepage-search"))
            .hint_text("Поиск в Google или адрес сайта")
            .margin(egui::Margin::symmetric(10, 6))
            .desired_width(search_width);
        let response = ui.put(search_rect, edit);
        // Фокус забираем только если никто другой его не занял (адресная строка важнее).
        if !ui.ctx().memory(|m| m.focused().is_some()) {
            response.request_focus();
        }
        if response.changed() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            outcome = Some(Outcome::Go(self.search.clone()));
        }
        top += 52.0;

        // Сетка быстрых ссылок: буквенные плитки без загрузки favicon из сети.
        let columns = settings.columns.max(1) as usize;
        let tile = Vec2::new(92.0, 76.0);
        let gap = 10.0;
        let grid_w = (columns as f32) * (tile.x + gap) - gap;
        let start_x = center_x - grid_w / 2.0;
        for (i, link) in settings.links.iter().enumerate() {
            let row = i / columns;
            let col = i % columns;
            let center = pos2(
                start_x + col as f32 * (tile.x + gap) + tile.x / 2.0,
                top + row as f32 * (tile.y + gap) + tile.y / 2.0,
            );
            let tile_rect = Rect::from_center_size(center, tile);
            let id = egui::Id::unique("wier-homepage-link").with(i);
            let response = ui.interact(tile_rect, id, Sense::click());
            let fill = if response.hovered() {
                palette.active_tab
            } else {
                palette.inactive_tab
            };
            painter.rect_filled(tile_rect, 10.0, fill);
            let letter: String = link.title.chars().take(1).collect();
            painter.text(
                tile_rect.center() + Vec2::new(0.0, -8.0),
                Align2::CENTER_CENTER,
                letter.to_uppercase(),
                FontId::proportional(22.0),
                palette.accent,
            );
            painter.text(
                tile_rect.center() + Vec2::new(0.0, 16.0),
                Align2::CENTER_CENTER,
                &link.title,
                FontId::proportional(12.0),
                palette.text,
            );
            if response.clicked() {
                outcome = Some(Outcome::Go(link.url.clone()));
            }
            response.on_hover_text(&link.url);
        }
        outcome
    }
}

/// Приветствие по времени суток (часы локального времени Windows).
pub fn greeting_hour(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Доброе утро",
        12..=17 => "Добрый день",
        18..=23 => "Добрый вечер",
        _ => "Доброй ночи",
    }
}

/// Разбор содержимого строки поиска домашней страницы (тот же алгоритм, что у адресной строки).
pub fn submit(text: &str) -> Option<url::Url> {
    resolve(text)
}

pub fn link_is_blank(link: &crate::storage::HomeLink) -> bool {
    link.title.trim().is_empty() && link.url.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_by_time_of_day() {
        assert_eq!(greeting_hour(7), "Доброе утро");
        assert_eq!(greeting_hour(13), "Добрый день");
        assert_eq!(greeting_hour(21), "Добрый вечер");
        assert_eq!(greeting_hour(3), "Доброй ночи");
    }

    #[test]
    fn submit_uses_address_resolver() {
        let u = submit("servo.org").unwrap();
        assert_eq!(u.as_str(), "https://servo.org/");
        let s = submit("погода завтра").unwrap();
        assert!(s.as_str().starts_with("https://www.google.com/search?q="));
        assert!(submit("").is_none());
    }

    #[test]
    fn defaults_have_valid_links() {
        let h = crate::storage::HomepageSettings::default();
        assert!(!h.links.is_empty());
        assert!((1..=10).contains(&h.columns));
        for l in &h.links {
            assert!(
                resolve(&l.url).is_some(),
                "ссылка {} должна открываться",
                l.url
            );
        }
    }
}
