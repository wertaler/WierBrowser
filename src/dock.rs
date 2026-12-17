//! WierDock: панель вкладок у любой из четырёх сторон окна.
//!
//! Ориентация меняется автоматически: слева/справа — вертикальные вкладки,
//! сверху/снизу — горизонтальные. Для каждой стороны сохраняются свои размеры.
//! Тема Glass работает при любом положении панели.

use egui::{
    Color32, Frame, Id, LayerId, Margin, Order, Panel, Rect, ScrollArea, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};

use crate::storage::{Settings, Side};

pub struct TabInfo {
    pub title: String,
    pub loading: bool,
    /// Сайт сообщает о медиасессии (Media Session API).
    pub media: bool,
    /// Медиа сейчас воспроизводится (иначе — на паузе).
    pub playing: bool,
    /// Вкладка закреплена для фонового воспроизведения.
    pub pinned_media: bool,
}

pub enum Action {
    New,
    Select(usize),
    Close(usize),
    SetPinned(bool),
    Dock(Side),
    /// Кнопка паузы/воспроизведения на вкладке.
    TogglePlay(usize),
    /// ПКМ по вкладке: закрепить для фонового воспроизведения.
    TogglePinMedia(usize),
}

pub struct Dock {
    pub dragging: bool,
}

/// Вертикальные размеры вкладок заданы константой; горизонтальные
/// и ширина/высота панелей настраиваются.
const TAB_MIN_VERTICAL_HEIGHT: f32 = 30.0;

impl Dock {
    pub fn show(
        &mut self,
        root: &mut Ui,
        settings: &mut Settings,
        tabs: &[TabInfo],
        active: usize,
        actions: &mut Vec<Action>,
    ) {
        let side = settings.side;
        let frame = Frame::new()
            .fill(root.visuals().panel_fill)
            .inner_margin(Margin::same(5));
        let panel = match side {
            Side::Top => Panel::top("tabs-top")
                .exact_size(settings.top_height)
                .resizable(false),
            Side::Bottom => Panel::bottom("tabs-bottom")
                .exact_size(settings.bottom_height)
                .resizable(false),
            Side::Left => Panel::left("tabs-left")
                .default_size(settings.left_width)
                .size_range(150.0..=400.0)
                .resizable(true),
            Side::Right => Panel::right("tabs-right")
                .default_size(settings.right_width)
                .size_range(150.0..=400.0)
                .resizable(true),
        };
        let shown = panel
            .show_separator_line(false)
            .frame(frame)
            .show(root, |ui| {
                // Свободная область панели: ПКМ по ней открывает меню панели.
                // Регистрируется до вкладок, поэтому клики по вкладкам сюда не попадают.
                let free = ui.interact(
                    ui.max_rect(),
                    Id::unique("tab-panel-free-area"),
                    Sense::click(),
                );
                free.context_menu(|ui| {
                    if settings.pinned {
                        if ui.button("Открепить панель").clicked() {
                            actions.push(Action::SetPinned(false));
                            ui.close();
                        }
                    } else if ui.button("Закрепить панель").clicked() {
                        actions.push(Action::SetPinned(true));
                        ui.close();
                    }
                });
                let vertical = matches!(side, Side::Left | Side::Right);
                if vertical {
                    ui.set_min_width(ui.available_width());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            if !settings.pinned {
                                self.handle(ui);
                            }
                            if plus(ui) {
                                actions.push(Action::New);
                            }
                        });
                        ScrollArea::vertical()
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let width = ui.available_width();
                                for (i, tab) in tabs.iter().enumerate() {
                                    tab_widget(
                                        ui,
                                        i,
                                        tab,
                                        i == active,
                                        width,
                                        TAB_MIN_VERTICAL_HEIGHT,
                                        actions,
                                    );
                                }
                            });
                    });
                } else {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if !settings.pinned {
                            self.handle(ui);
                        }
                        if plus(ui) {
                            actions.push(Action::New);
                        }
                        ScrollArea::horizontal().show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let width = settings.tab_width;
                                let height = match side {
                                    Side::Top => settings.top_height,
                                    _ => settings.bottom_height,
                                } - 10.0;
                                for (i, tab) in tabs.iter().enumerate() {
                                    tab_widget(ui, i, tab, i == active, width, height, actions);
                                }
                            });
                        });
                    });
                }
            });
        // Ширина запоминается отдельно для левой и правой стороны.
        let width = shown.response.rect.width().round();
        match side {
            Side::Left => settings.left_width = width,
            Side::Right => settings.right_width = width,
            _ => {}
        }
    }

    /// Отдельный маркер перетаскивания: виден только у откреплённой панели.
    fn handle(&mut self, ui: &mut Ui) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(22.0, TAB_MIN_VERTICAL_HEIGHT), Sense::drag());
        let color = ui.visuals().selection.stroke.color;
        for x in [-3.0, 3.0] {
            for y in [-6.0, 0.0, 6.0] {
                ui.painter()
                    .circle_filled(rect.center() + vec2(x, y), 1.7, color);
            }
        }
        if response.drag_started() {
            self.dragging = true;
        }
        response.on_hover_text("Потяните панель к любому краю окна");
    }

    /// Подсказка четырёх зон поверх окна; рисуется после всех панелей.
    pub fn overlay(&mut self, root: &mut Ui, actions: &mut Vec<Action>) {
        if !self.dragging {
            return;
        }
        let ctx = root.ctx().clone();
        let screen = ctx.content_rect();
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        let target = pointer.map(|p| nearest_side(screen, p));
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("dock-zones")));
        let t = 70.0;
        let zones = [
            (
                Side::Top,
                Rect::from_min_max(screen.min, pos2(screen.max.x, screen.min.y + t)),
            ),
            (
                Side::Bottom,
                Rect::from_min_max(pos2(screen.min.x, screen.max.y - t), screen.max),
            ),
            (
                Side::Left,
                Rect::from_min_max(screen.min, pos2(screen.min.x + t, screen.max.y)),
            ),
            (
                Side::Right,
                Rect::from_min_max(pos2(screen.max.x - t, screen.min.y), screen.max),
            ),
        ];
        let accent = root.visuals().selection.bg_fill;
        for (side, rect) in zones {
            let alpha = if Some(side) == target { 0.55 } else { 0.18 };
            painter.rect(
                rect.shrink(4.0),
                10.0,
                accent.gamma_multiply(alpha),
                Stroke::new(1.0, accent),
                StrokeKind::Inside,
            );
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.dragging = false;
            if let Some(side) = target {
                actions.push(Action::Dock(side));
            }
        }
    }
}

fn nearest_side(screen: Rect, p: egui::Pos2) -> Side {
    let x = (p.x - screen.min.x) / screen.width();
    let y = (p.y - screen.min.y) / screen.height();
    [
        (Side::Left, x),
        (Side::Right, 1.0 - x),
        (Side::Top, y),
        (Side::Bottom, 1.0 - y),
    ]
    .into_iter()
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .map(|(s, _)| s)
    .unwrap_or_default()
}

fn plus(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        vec2(TAB_MIN_VERTICAL_HEIGHT, TAB_MIN_VERTICAL_HEIGHT),
        Sense::click(),
    );
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 8.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let s = Stroke::new(1.6, ui.visuals().text_color());
    let c = rect.center();
    ui.painter()
        .line_segment([c - vec2(6.0, 0.0), c + vec2(6.0, 0.0)], s);
    ui.painter()
        .line_segment([c - vec2(0.0, 6.0), c + vec2(0.0, 6.0)], s);
    let clicked = response.clicked();
    response.on_hover_text("Новая вкладка (Ctrl+T)");
    clicked
}

fn tab_widget(
    ui: &mut Ui,
    i: usize,
    tab: &TabInfo,
    active: bool,
    width: f32,
    height: f32,
    actions: &mut Vec<Action>,
) {
    let id = Id::unique("wier-tab").with(i);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let visuals = ui.visuals();
    let fill = if active {
        visuals.widgets.active.weak_bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let text = if active {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    if tab.loading {
        ui.painter().circle_filled(
            pos2(rect.min.x + 7.0, rect.center().y),
            2.5,
            visuals.selection.stroke.color,
        );
    }
    // Индикатор воспроизведения с кнопкой паузы/пуска (раздел 3 ТЗ).
    if tab.media {
        let play_rect =
            Rect::from_center_size(pos2(rect.max.x - 42.0, rect.center().y), vec2(20.0, 20.0));
        let play_response = ui.interact(play_rect, id.with("play"), Sense::click());
        let color = visuals.selection.stroke.color;
        let p = ui.painter();
        if play_response.hovered() {
            p.rect_filled(play_rect, 6.0, visuals.widgets.hovered.bg_fill);
        }
        let c = play_rect.center();
        if tab.playing {
            // Пауза: две полоски.
            p.line_segment(
                [c + vec2(-2.5, -4.0), c + vec2(-2.5, 4.0)],
                Stroke::new(2.0, color),
            );
            p.line_segment(
                [c + vec2(2.5, -4.0), c + vec2(2.5, 4.0)],
                Stroke::new(2.0, color),
            );
        } else {
            // Треугольник воспроизведения.
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + vec2(-3.0, -4.0),
                    c + vec2(4.0, 0.0),
                    c + vec2(-3.0, 4.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        if play_response.clicked() {
            actions.push(Action::TogglePlay(i));
        }
        play_response.on_hover_text(if tab.playing {
            "Пауза"
        } else {
            "Продолжить"
        });
    }
    let close = Rect::from_center_size(pos2(rect.max.x - 15.0, rect.center().y), vec2(22.0, 22.0));
    let close_response = ui.interact(close, id.with("close"), Sense::click());
    if close_response.hovered() {
        ui.painter()
            .rect_filled(close, 6.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let s = Stroke::new(1.3, text);
    let c = close.center();
    ui.painter()
        .line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], s);
    ui.painter()
        .line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], s);
    let label = Rect::from_min_max(
        rect.min + vec2(14.0, 0.0),
        pos2(
            if tab.media {
                close.min.x - 24.0
            } else {
                close.min.x - 2.0
            },
            rect.max.y,
        ),
    );
    let mut job = egui::text::LayoutJob::simple_singleline(
        tab.title.clone(),
        egui::TextStyle::Body.resolve(ui.style()),
        text,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(label.width());
    let galley = ui.painter().layout_job(job);
    let origin = pos2(label.min.x, label.center().y - galley.size().y / 2.0);
    ui.painter().galley(origin, galley, text);
    // Контекстное меню вкладки: закрепление как медиавкладки, закрытие.
    response.context_menu(|ui| {
        let pinned = tab.pinned_media;
        if ui
            .button(if pinned {
                "Убрать закрепление медиа"
            } else {
                "Закрепить как медиавкладку"
            })
            .clicked()
        {
            actions.push(Action::TogglePinMedia(i));
            ui.close();
        }
        if ui.button("Закрыть вкладку").clicked() {
            actions.push(Action::Close(i));
            ui.close();
        }
    });
    if close_response.clicked() || response.middle_clicked() {
        actions.push(Action::Close(i));
    } else if response.clicked() {
        actions.push(Action::Select(i));
    }
    let mut hint = tab.title.clone();
    if tab.pinned_media {
        hint.push_str(" (закреплена для фонового воспроизведения)");
    }
    response.on_hover_text(&hint);
}
