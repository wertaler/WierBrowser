//! Панель навигации. Иконки рисуются линиями: не нужны ни шрифт иконок, ни картинки.
//! Цвета берутся из темы (WierTheme), поэтому настройка цветов действует сразу.

use egui::{
    Color32, Frame, Key, Margin, Panel, Pos2, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};

const TOOLBAR_HEIGHT: f32 = 44.0;

#[derive(Default)]
pub struct Toolbar {
    pub address: String,
    pub editing: bool,
    pub focus_requested: bool,
}

pub enum Action {
    Back,
    Forward,
    ReloadPage,
    Home,
    ToggleSettings,
    Go(String),
}

/// Какой набор кнопок показывать. Видимость каждого элемента настраивается
/// в разделе «Панели и вкладки» (раздел 14 ТЗ).
pub struct Buttons {
    pub back_forward: bool,
    pub reload: bool,
    pub home: bool,
}

#[derive(Clone, Copy)]
enum Icon {
    Back,
    Forward,
    Reload,
    Home,
    Gear,
}

fn icon_button(ui: &mut Ui, icon: Icon, enabled: bool, hint: &str) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), sense);
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, 8.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let base = ui.visuals().text_color();
    let color: Color32 = if enabled {
        base
    } else {
        base.gamma_multiply(0.3)
    };
    let stroke = Stroke::new(1.6, color);
    let c = rect.center();
    let p = ui.painter();
    let line = |points: Vec<Pos2>| {
        p.add(egui::Shape::line(points, stroke));
    };
    match icon {
        Icon::Back | Icon::Forward => {
            let d = if matches!(icon, Icon::Back) {
                1.0
            } else {
                -1.0
            };
            line(vec![c + vec2(-6.0 * d, 0.0), c + vec2(7.0 * d, 0.0)]);
            line(vec![
                c + vec2(0.0, -6.0),
                c + vec2(-6.0 * d, 0.0),
                c + vec2(0.0, 6.0),
            ]);
        }
        Icon::Reload => {
            let arc: Vec<Pos2> = (0..=28)
                .map(|i| {
                    let a = i as f32 / 28.0 * 5.2;
                    pos2(c.x + 6.5 * a.cos(), c.y + 6.5 * a.sin())
                })
                .collect();
            let tip = *arc.last().unwrap();
            line(arc);
            line(vec![tip + vec2(-4.5, -1.0), tip, tip + vec2(0.5, 4.5)]);
        }
        Icon::Home => {
            // Домик: крыша + основание.
            line(vec![
                c + vec2(-8.0, 0.0),
                c + vec2(0.0, -7.0),
                c + vec2(8.0, 0.0),
            ]);
            line(vec![
                c + vec2(-5.5, -1.5),
                c + vec2(-5.5, 7.0),
                c + vec2(5.5, 7.0),
                c + vec2(5.5, -1.5),
            ]);
        }
        Icon::Gear => {
            // Шестерня: окружность с зубцами и осью.
            let r = 6.0;
            let teeth: Vec<Pos2> = (0..8)
                .map(|i| {
                    let a = i as f32 / 8.0 * std::f32::consts::TAU + 0.39;
                    pos2(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            for t in &teeth {
                line(vec![c + vec2(0.0, 0.0), *t]);
            }
            let circle: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = i as f32 / 24.0 * std::f32::consts::TAU;
                    pos2(c.x + 4.0 * a.cos(), c.y + 4.0 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(circle, stroke));
            p.circle_filled(c, 1.6, color);
        }
    }
    let clicked = enabled && response.clicked();
    response.on_hover_text(hint);
    clicked
}

impl Toolbar {
    pub fn show(
        &mut self,
        root: &mut Ui,
        buttons: &Buttons,
        can_back: bool,
        can_forward: bool,
        loading: bool,
    ) -> Option<Action> {
        let mut action = None;
        let frame = Frame::new()
            .fill(root.visuals().panel_fill)
            .inner_margin(Margin::symmetric(8, 7));
        Panel::top("toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(frame)
            .show(root, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if buttons.back_forward {
                        if icon_button(ui, Icon::Back, can_back, "Назад (Alt+←)") {
                            action = Some(Action::Back);
                        }
                        if icon_button(ui, Icon::Forward, can_forward, "Вперёд (Alt+→)") {
                            action = Some(Action::Forward);
                        }
                    }
                    if buttons.reload {
                        if icon_button(ui, Icon::Reload, true, "Обновить (F5)") {
                            action = Some(Action::ReloadPage);
                        }
                    }
                    if buttons.home {
                        if icon_button(ui, Icon::Home, true, "Домашняя страница") {
                            action = Some(Action::Home);
                        }
                    }
                    ui.add_space(4.0);
                    let id = egui::Id::unique("address");
                    let output = TextEdit::singleline(&mut self.address)
                        .id(id)
                        .hint_text("Адрес или поиск в Google")
                        .desired_width(ui.available_width() - 42.0)
                        .margin(Margin::symmetric(10, 6))
                        .show(ui);
                    let response = output.response;
                    if self.focus_requested {
                        self.focus_requested = false;
                        response.request_focus();
                        let mut state = output.state;
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(self.address.chars().count()),
                            )));
                        state.store(ui.ctx(), id);
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        action = Some(Action::Go(self.address.clone()));
                    }
                    self.editing = response.has_focus();
                    // Индикатор загрузки без анимации: не заставляет интерфейс перерисовываться.
                    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    if loading {
                        ui.painter().circle_filled(
                            dot.center(),
                            3.5,
                            ui.visuals().selection.stroke.color,
                        );
                    }
                    if icon_button(ui, Icon::Gear, true, "Настройки (Ctrl+,)") {
                        action = Some(Action::ToggleSettings);
                    }
                });
            });
        action
    }
}
