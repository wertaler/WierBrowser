//! Окно настроек: 9 групп, поиск по настройкам, краткое описание у каждого параметра
//! (раздел 16 ТЗ). Изменения применяются сразу: настройки живут в одном `Settings`,
//! а палитра/панели перечитываются каждый кадр.

use egui::{Color32, Ui};

use crate::storage::{AnimationsMode, CacheMode, Settings, ThemeChoice, WallpaperFit};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Group {
    #[default]
    Appearance,
    Panels,
    Privacy,
    Blocker,
    Performance,
    Sessions,
    Extensions,
    Data,
    About,
}

impl Group {
    pub const ALL: [(Group, &'static str); 9] = [
        (Group::Appearance, "Внешний вид"),
        (Group::Panels, "Панели и вкладки"),
        (Group::Privacy, "Приватность и безопасность"),
        (Group::Blocker, "Блокировка рекламы"),
        (Group::Performance, "Производительность"),
        (Group::Sessions, "Сессии и запуск"),
        (Group::Extensions, "Расширения"),
        (Group::Data, "Данные и хранилище"),
        (Group::About, "О браузере"),
    ];

    fn title(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(g, _)| *g == self)
            .map(|(_, t)| *t)
            .unwrap_or("")
    }
}

/// Действия, которые настройщик не может выполнить сам и отдаёт браузеру.
pub enum UiAction {
    UpdateFilterLists,
    ClearCookies,
    ClearSiteData,
    ClearHttpCache,
    ResetColors,
}

#[derive(Default)]
pub struct SettingsWindow {
    pub open: bool,
    query: String,
    group: Group,
    /// Сообщение о результате действия (обновление списков, очистка).
    notice: Option<String>,
}

impl SettingsWindow {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.query.clear();
            self.notice = None;
        }
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    /// Рисует окно. Возвращает действия для браузера.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        info: &EnvInfo,
    ) -> Vec<UiAction> {
        let mut actions = Vec::new();
        if !self.open {
            return actions;
        }
        // Локальные копии: окно держит изменяемые заёмы всё время своей работы.
        let mut open = self.open;
        let mut query = self.query.clone();
        let mut group = self.group;
        let notice = self.notice.clone();
        let searching = !query.trim().is_empty();
        egui::Window::new("Настройки")
            .open(&mut open)
            .collapsible(false)
            .default_size([720.0, 520.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Поиск по настройкам: фильтрует все параметры по названию и описанию.
                    ui.add_sized(
                        [ui.available_width() - 8.0, 24.0],
                        egui::TextEdit::singleline(&mut query)
                            .hint_text("Поиск по настройкам…")
                            .margin(egui::Margin::symmetric(8, 4)),
                    );
                });
                ui.add_space(6.0);
                if !searching {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_min_width(180.0);
                            for (g, title) in Group::ALL {
                                let label = if group == g {
                                    egui::RichText::new(title).strong()
                                } else {
                                    egui::RichText::new(title)
                                };
                                if ui.button(label).clicked() {
                                    group = g;
                                }
                            }
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                Self::body(ui, &query, group, settings, info, &mut actions);
                            });
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.label(format!("Результаты поиска: «{}»", query.trim()));
                            ui.add_space(4.0);
                            Self::body(ui, &query, group, settings, info, &mut actions);
                        });
                }
                if let Some(n) = &notice {
                    ui.add_space(6.0);
                    ui.weak(n);
                }
            });
        // Обратная запись состояния окна.
        self.open = open;
        self.query = query;
        self.group = group;
        actions
    }

    fn body(
        ui: &mut Ui,
        query: &str,
        group: Group,
        s: &mut Settings,
        info: &EnvInfo,
        actions: &mut Vec<UiAction>,
    ) {
        let searching = !query.trim().is_empty();
        if searching {
            // Поиск: показываем параметры всех групп подряд, заголовки опускаем.
            Self::appearance(ui, query, s, actions);
            Self::panels(ui, query, s);
            Self::privacy(ui, query, info, actions);
            Self::blocker(ui, query, s, info, actions);
            Self::performance(ui, query, s);
            Self::sessions(ui, query, s);
            Self::extensions(ui);
            Self::data(ui, query, info, actions);
            Self::about(ui, query, info);
        } else {
            match group {
                Group::Appearance => Self::appearance(ui, query, s, actions),
                Group::Panels => Self::panels(ui, query, s),
                Group::Privacy => Self::privacy(ui, query, info, actions),
                Group::Blocker => Self::blocker(ui, query, s, info, actions),
                Group::Performance => Self::performance(ui, query, s),
                Group::Sessions => Self::sessions(ui, query, s),
                Group::Extensions => Self::extensions(ui),
                Group::Data => Self::data(ui, query, info, actions),
                Group::About => Self::about(ui, query, info),
            }
        }
    }

    // ——— вспомогательные контролы ——————————————————————————————————————

    fn row(ui: &mut Ui, query: &str, label: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
        // Поиск по настройкам: показываем только совпадающие по названию или описанию.
        if !query.is_empty() {
            let hay = format!("{label} {desc}").to_lowercase();
            if !hay.contains(query) {
                return;
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.set_min_width(260.0);
                ui.label(egui::RichText::new(label).strong());
                ui.small(desc);
            });
            control(ui);
        });
        ui.add_space(6.0);
    }

    fn radio<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, options: &[(T, &'static str)]) {
        ui.horizontal_wrapped(|ui| {
            for (value, name) in options {
                let chosen = *current == *value;
                // В egui 0.38 radio — только индикатор выбора (не переключатель).
                if ui.radio(chosen, *name).clicked() {
                    *current = *value;
                }
            }
        });
    }

    // ——— группы ——————————————————————————————————————————————————————

    fn appearance(ui: &mut Ui, query: &str, s: &mut Settings, actions: &mut Vec<UiAction>) {
        Self::row(
            ui,
            query,
            "Тема оформления",
            "System — как в Windows; Glass — прозрачный интерфейс с размытием.",
            |ui| {
                Self::radio(
                    ui,
                    &mut s.theme,
                    &[
                        (ThemeChoice::System, "System"),
                        (ThemeChoice::Dark, "Dark"),
                        (ThemeChoice::Light, "Light"),
                        (ThemeChoice::Glass, "Glass"),
                    ],
                );
            },
        );
        Self::row(
            ui,
            query,
            "Анимации интерфейса",
            "Плавность переходов. «Без анимаций» экономит заряд батареи.",
            |ui| {
                Self::radio(
                    ui,
                    &mut s.animations,
                    &[
                        (AnimationsMode::All, "Все"),
                        (AnimationsMode::Minimal, "Минимальные"),
                        (AnimationsMode::Off, "Без анимаций"),
                    ],
                );
            },
        );
        if s.theme == ThemeChoice::Glass {
            ui.separator();
            ui.strong("Тема Glass");
            Self::row(
                ui,
                query,
                "Прозрачность интерфейса",
                "0–100 %. 100 % — обычный непрозрачный интерфейс.",
                |ui| {
                    ui.add_sized(
                        [220.0, 20.0],
                        egui::Slider::new(&mut s.glass.opacity, 0..=100).suffix(" %"),
                    );
                },
            );
            Self::row(
                ui,
                query,
                "Интенсивность размытия",
                "Системное размытие окна (Acrylic). 0 — без размытия. На Windows 10 1803+ / Windows 11.",
                |ui| {
                    ui.add_sized([220.0, 20.0], egui::Slider::new(&mut s.glass.blur, 0..=5));
                },
            );
            Self::row(
                ui,
                query,
                "Цвет стекла",
                "Цвет полупрозрачного слоя интерфейса.",
                |ui| {
                    let mut c =
                        Color32::from_rgb(s.glass.color[0], s.glass.color[1], s.glass.color[2]);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        s.glass.color = [c.r(), c.g(), c.b()];
                    }
                },
            );
            Self::row(
                ui,
                query,
                "Насыщенность стекла",
                "50–200 %.",
                |ui| {
                    ui.add_sized(
                        [220.0, 20.0],
                        egui::Slider::new(&mut s.glass.saturation, 50..=200).suffix(" %"),
                    );
                },
            );
            Self::row(
                ui,
                query,
                "Яркость стекла",
                "50–200 %.",
                |ui| {
                    ui.add_sized(
                        [220.0, 20.0],
                        egui::Slider::new(&mut s.glass.brightness, 50..=200).suffix(" %"),
                    );
                },
            );
            Self::row(
                ui,
                query,
                "Прозрачность панелей",
                "Индивидуальная прозрачность панелей вкладок. 100 % — как общая.",
                |ui| {
                    ui.add_sized(
                        [220.0, 20.0],
                        egui::Slider::new(&mut s.glass.panel_opacity, 0..=100).suffix(" %"),
                    );
                },
            );
            Self::row(
                ui,
                query,
                "Прозрачные веб-страницы",
                "Экспериментально. Применять прозрачность и к страницам, а не только к интерфейсу. Может не работать на некоторых драйверах.",
                |ui| {
                    ui.checkbox(&mut s.glass.web_pages, "");
                },
            );
            ui.separator();
        }
        ui.strong("Обои");
        Self::row(
            ui,
            query,
            "Файл обоев",
            "Локальный файл JPG, PNG или WebP. Пусто — обои выключены. Обои из интернета не загружаются.",
            |ui| {
                ui.add_sized(
                    [340.0, 20.0],
                    egui::TextEdit::singleline(&mut s.wallpaper.path)
                        .hint_text("C:\\Users\\…\\фон.png"),
                );
            },
        );
        if !s.wallpaper.path.trim().is_empty() && !crate::wallpaper::is_readable(&s.wallpaper.path)
        {
            ui.colored_label(
                Color32::from_rgb(230, 120, 110),
                "Файл не найден или не читается.",
            );
        }
        Self::row(
            ui,
            query,
            "Затемнение обоев",
            "0–100 %, помогает выделить текст поверх картинки.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.wallpaper.dim, 0..=100).suffix(" %"),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Размытие обоев",
            "Реализовано уменьшением разрешения: без шейдеров и нагрузки GPU.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.wallpaper.blur, 0..=5),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Вписывание обоев",
            "Как картинка заполняет фон домашней страницы.",
            |ui| {
                Self::radio(
                    ui,
                    &mut s.wallpaper.fit,
                    &[
                        (WallpaperFit::Stretch, "Растянуть"),
                        (WallpaperFit::Contain, "Вписать"),
                        (WallpaperFit::Cover, "Заполнить"),
                    ],
                );
            },
        );
        ui.separator();
        ui.strong("Домашняя страница");
        Self::row(
            ui,
            query,
            "Часы и дата",
            "Показывать часы и дату на домашней странице.",
            |ui| {
                ui.checkbox(&mut s.homepage.show_clock, "");
            },
        );
        Self::row(
            ui,
            query,
            "Колонки быстрых ссылок",
            "От 1 до 10.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.homepage.columns, 1..=10),
                );
            },
        );
        ui.label("Быстрые ссылки (название = адрес, по одной в строке):");
        let mut buffer = s
            .homepage
            .links
            .iter()
            .map(|l| format!("{} = {}", l.title, l.url))
            .collect::<Vec<_>>()
            .join("\n");
        let response = ui.add(
            egui::TextEdit::multiline(&mut buffer)
                .hint_text("Wikipedia = https://www.wikipedia.org")
                .desired_rows(4)
                .desired_width(380.0),
        );
        if response.changed() {
            s.homepage.links = buffer
                .lines()
                .filter_map(|line| {
                    let (title, url) = line.split_once('=')?;
                    let (title, url) = (title.trim(), url.trim());
                    if title.is_empty() || url.is_empty() {
                        return None;
                    }
                    Some(crate::storage::HomeLink {
                        title: title.into(),
                        url: url.into(),
                    })
                })
                .collect();
        }
        ui.separator();
        ui.strong("Цвета интерфейса");
        ui.small("Галочка включает собственный цвет элемента; иначе используется цвет темы. Применяется сразу.");
        let colors: [(&str, Option<[u8; 4]>, &mut Option<[u8; 4]>); 9] = [
            ("Фон", s.colors.background, &mut s.colors.background),
            ("Панели", s.colors.panel, &mut s.colors.panel),
            (
                "Адресная строка",
                s.colors.address_bar,
                &mut s.colors.address_bar,
            ),
            (
                "Активная вкладка",
                s.colors.active_tab,
                &mut s.colors.active_tab,
            ),
            (
                "Неактивные вкладки",
                s.colors.inactive_tab,
                &mut s.colors.inactive_tab,
            ),
            ("Текст", s.colors.text, &mut s.colors.text),
            (
                "Вторичный текст",
                s.colors.secondary_text,
                &mut s.colors.secondary_text,
            ),
            ("Выделение", s.colors.accent, &mut s.colors.accent),
            ("Границы", s.colors.border, &mut s.colors.border),
        ];
        for (name, value, slot) in colors {
            ui.horizontal(|ui| {
                let mut enabled = value.is_some();
                if ui.checkbox(&mut enabled, name).changed() {
                    *slot = if enabled {
                        Some([128, 128, 132, 255])
                    } else {
                        None
                    };
                }
                if enabled {
                    let mut c = value.map_or(Color32::GRAY, |v| {
                        Color32::from_rgba_unmultiplied(v[0], v[1], v[2], v[3])
                    });
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        *slot = Some([c.r(), c.g(), c.b(), c.a()]);
                    }
                }
            });
        }
        if ui.button("Сбросить пользовательские цвета").clicked() {
            actions.push(UiAction::ResetColors);
        }
    }

    fn panels(ui: &mut Ui, query: &str, s: &mut Settings) {
        Self::row(
            ui,
            query,
            "Положение панели вкладок",
            "Сверху и снизу — горизонтальные вкладки, слева и справа — вертикальные. Ориентация меняется автоматически.",
            |ui| {
                Self::radio(
                    ui,
                    &mut s.side,
                    &[
                        (crate::storage::Side::Top, "Сверху"),
                        (crate::storage::Side::Bottom, "Снизу"),
                        (crate::storage::Side::Left, "Слева"),
                        (crate::storage::Side::Right, "Справа"),
                    ],
                );
            },
        );
        Self::row(
            ui,
            query,
            "Закрепить панель",
            "Закреплённую панель нельзя случайно перетащить. Открепить: ПКМ по панели → «Открепить панель».",
            |ui| {
                ui.checkbox(&mut s.pinned, "");
            },
        );
        Self::row(
            ui,
            query,
            "Ширина левой панели",
            "150–400 px.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.left_width, 150.0..=400.0),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Ширина правой панели",
            "150–400 px.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.right_width, 150.0..=400.0),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Высота верхней панели",
            "32–80 px.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.top_height, 32.0..=80.0),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Высота нижней панели",
            "32–80 px.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.bottom_height, 32.0..=80.0),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Ширина горизонтальных вкладок",
            "120–400 px.",
            |ui| {
                ui.add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut s.tab_width, 120.0..=400.0),
                );
            },
        );
        Self::row(
            ui,
            query,
            "Кнопки «Назад» и «Вперёд»",
            "Показывать кнопки навигации.",
            |ui| {
                ui.checkbox(&mut s.show_back_forward_buttons, "");
            },
        );
        Self::row(ui, query, "Кнопка «Обновить»", "", |ui| {
            ui.checkbox(&mut s.show_reload_button, "");
        });
        Self::row(ui, query, "Кнопка «Домой»", "", |ui| {
            ui.checkbox(&mut s.show_home_button, "");
        });
    }

    fn privacy(ui: &mut Ui, query: &str, info: &EnvInfo, actions: &mut Vec<UiAction>) {
        ui.label("Разрешения сайтов: геолокация, камера и микрофон запрещены для всех сайтов по умолчанию.");
        ui.label("Телеметрия: WierBrowser не отправляет никаких данных разработчикам. Обновление списков фильтров — только по вашей команде.");
        ui.small("Заголовки Do Not Track и Global Privacy Control в Servo 0.9.0 недоступны без патча движка — ограничение зафиксировано в MASTER_SPEC.md.");
        ui.add_space(6.0);
        Self::row(
            ui,
            query,
            "Очистить cookies",
            "Выйти со всех сайтов. Сессия и настройки не затрагиваются.",
            |ui| {
                if ui.button("Очистить").clicked() {
                    actions.push(UiAction::ClearCookies);
                }
            },
        );
        Self::row(
            ui,
            query,
            "Очистить данные сайтов",
            "localStorage и sessionStorage всех сайтов. Cookies и сессия не затрагиваются.",
            |ui| {
                if ui.button("Очистить").clicked() {
                    actions.push(UiAction::ClearSiteData);
                }
            },
        );
        let _ = info;
    }

    fn blocker(
        ui: &mut Ui,
        query: &str,
        s: &mut Settings,
        info: &EnvInfo,
        actions: &mut Vec<UiAction>,
    ) {
        Self::row(
            ui,
            query,
            "Включить WierBlock",
            "Блокировка рекламы и трекеров по правилам uBlock Origin (adblock-rust).",
            |ui| {
                ui.checkbox(&mut s.block.enabled, "");
            },
        );
        ui.label(format!(
            "Заблокировано запросов за сеанс: {}",
            info.blocked_count
        ));
        Self::row(
            ui,
            query,
            "Списки фильтров",
            "EasyList и EasyPrivacy. Загрузка выполняется только вручную.",
            |ui| {
                if ui.button("Обновить списки").clicked() {
                    actions.push(UiAction::UpdateFilterLists);
                }
            },
        );
        for meta in &info.lists {
            let when = meta.updated.map_or(
                "никогда не обновлялся".to_string(),
                |t| {
                    chrono::DateTime::from_timestamp(t as i64, 0)
                        .map(|d| {
                            d.with_timezone(&chrono::Local)
                                .format("%d.%m.%Y %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default()
                },
            );
            ui.small(format!(
                "{} — правил: {}, обновлён: {}",
                meta.name, meta.rules, when
            ));
        }
        Self::row(
            ui,
            query,
            "Белый список сайтов",
            "По одному домену в строке. example.com покрывает и www.example.com.",
            |ui| {
                let mut buffer = s.block.whitelist.join("\n");
                let r = ui.add(
                    egui::TextEdit::multiline(&mut buffer)
                        .desired_rows(3)
                        .desired_width(380.0),
                );
                if r.changed() {
                    s.block.whitelist = buffer
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                }
            },
        );
        Self::row(
            ui,
            query,
            "Свои правила",
            "Синтаксис uBlock Origin, по одному правилу в строке.",
            |ui| {
                let mut buffer = s.block.custom_filters.join("\n");
                let r = ui.add(
                    egui::TextEdit::multiline(&mut buffer)
                        .desired_rows(3)
                        .desired_width(380.0),
                );
                if r.changed() {
                    s.block.custom_filters = buffer
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                }
            },
        );
    }

    fn performance(ui: &mut Ui, query: &str, s: &mut Settings) {
        Self::row(
            ui,
            query,
            "Дисковый HTTP-кеш",
            "Малый временный кеш. Применяется после перезапуска браузера. Сессия от кеша не зависит и не удаляется.",
            |ui| {
                Self::radio(ui, &mut s.cache, &CacheMode::ALL.map(|(n, v)| (v, n)));
            },
        );
        ui.label("Вкладки с музыкой и видео не выгружаются из памяти и продолжают воспроизведение на других вкладках.");
        ui.small("Вытеснение старых записей кеша по LRU в Servo 0.9.0 недоступно без патча: лимит размера применяется самим кешем при переполнении.");
    }

    fn sessions(ui: &mut Ui, query: &str, s: &mut Settings) {
        Self::row(
            ui,
            query,
            "Всегда восстанавливать сессию",
            "Открыть вкладки прошлого запуска без вопроса. Иначе вопрос показывается только после сбоя.",
            |ui| {
                ui.checkbox(&mut s.always_restore, "");
            },
        );
        ui.label("Сессия сохраняется автоматически (задержка около секунды) и переживает аварийное завершение.");
    }

    fn extensions(ui: &mut Ui) {
        ui.label("WierExtensions (установка расширений из ZIP) — Этап 6 плана разработки, в этой версии ещё не реализован.");
        ui.small("Страница появится в этой же группе после реализации. Ограничения формата описаны в MASTER_SPEC.md.");
    }

    fn data(ui: &mut Ui, query: &str, info: &EnvInfo, actions: &mut Vec<UiAction>) {
        ui.label(format!("Каталог данных: {}", info.data_dir));
        Self::row(
            ui,
            query,
            "Очистить HTTP-кеш",
            "Временные файлы кеша. Сессия, настройки, расширения и профиль сайтов не удаляются.",
            |ui| {
                if ui.button("Очистить").clicked() {
                    actions.push(UiAction::ClearHttpCache);
                }
            },
        );
        ui.small("Session\\ — сессия, Profile\\ — данные сайтов, Filters\\ — списки блокировки, settings.json — настройки.");
    }

    fn about(ui: &mut Ui, _query: &str, info: &EnvInfo) {
        ui.label(format!("WierBrowser {}", info.version));
        ui.label(format!("Движок Servo 0.9.0 (закреплён в Cargo.lock)"));
        ui.label("Интерфейс: Rust + winit + egui. Без Python, Electron, WebView2, CEF и Chromium.");
        ui.label("Лицензия: MPL-2.0. Вся история, сессия и настройки хранятся только локально.");
        ui.small("Сборка выполняется GitHub Actions: на компьютере пользователя не нужны Rust, Cargo, Python или Node.js.");
    }
}

/// Сведения, которые окно настроек показывает, но не изменяет.
pub struct EnvInfo {
    pub version: &'static str,
    pub data_dir: String,
    pub blocked_count: u64,
    pub lists: Vec<crate::block::ListMeta>,
}

impl EnvInfo {
    pub fn empty() -> Self {
        Self {
            version: "",
            data_dir: String::new(),
            blocked_count: 0,
            lists: Vec::new(),
        }
    }
}

impl Default for EnvInfo {
    fn default() -> Self {
        Self::empty()
    }
}
