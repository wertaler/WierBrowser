#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! WierBrowser: оболочка на winit + egui, веб-движок Servo.

mod address;
mod diag;
mod dock;
mod glprobe;
mod history;
mod input;
mod logs;
mod migrate;
mod paths;
mod secret;
mod storage;
mod ui;

use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use euclid::Scale;
use history::History;
use servo::{
    CreateNewWebViewRequest, DevicePoint, EventLoopWaker, InputEvent, LoadStatus,
    MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent,
    OffscreenRenderingContext, Opts, PermissionRequest, Preferences, RenderingContext, Servo,
    ServoBuilder, WebView, WebViewBuilder, WebViewDelegate, WebViewId, WheelDelta, WheelEvent,
    WheelMode, WindowRenderingContext,
};
use storage::{MAX_HISTORY, SavedSession, SavedTab, Settings, Store};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

/// Отложенная запись сессии: изменения копятся и пишутся одним разом.
const SAVE_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug)]
struct Wake;

#[derive(Clone)]
struct Waker(EventLoopProxy<Wake>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        // Ошибка возможна только когда цикл событий уже завершён.
        let _ = self.0.send_event(Wake);
    }
}

enum Event {
    Frame,
    Url(Url),
    Title(Option<String>),
    Loading(bool),
    History(Vec<Url>, usize),
    Cursor(servo::Cursor),
    Crashed(String),
    Closed,
    Opened(WebView),
}

/// Колбэки Servo только складывают события в очередь; разбирает их `Browser`.
struct Shared {
    window: Arc<Window>,
    page_context: Rc<OffscreenRenderingContext>,
    events: RefCell<Vec<(WebViewId, Event)>>,
    this: RefCell<std::rc::Weak<Shared>>,
}

impl Shared {
    fn push(&self, webview: &WebView, event: Event) {
        self.events.borrow_mut().push((webview.id(), event));
        self.window.request_redraw();
    }
}

impl WebViewDelegate for Shared {
    // Ошибки и предупреждения из консоли страницы (в том числе необработанные исключения JavaScript)
    // идут в журнал: без них не видно, почему сайт показывается пустым. Строки проходят через
    // редактор секретов; число строк за запуск и длина строки ограничены.
    fn show_console_message(&self, _w: WebView, level: servo::ConsoleLogLevel, message: String) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LOGGED: AtomicUsize = AtomicUsize::new(0);
        if matches!(
            level,
            servo::ConsoleLogLevel::Trace | servo::ConsoleLogLevel::Debug
        ) {
            return;
        }
        if LOGGED.fetch_add(1, Ordering::Relaxed) >= 1500 {
            return;
        }
        let short: String = message.chars().take(400).collect();
        eprintln!("[страница {level:?}] {}", logs::redact(&short));
    }
    fn notify_new_frame_ready(&self, w: WebView) {
        self.push(&w, Event::Frame);
    }
    fn notify_url_changed(&self, w: WebView, url: Url) {
        eprintln!("[переход] {}", logs::redact(url.as_str()));
        self.push(&w, Event::Url(url));
    }
    fn notify_page_title_changed(&self, w: WebView, title: Option<String>) {
        self.push(&w, Event::Title(title));
    }
    fn notify_load_status_changed(&self, w: WebView, status: LoadStatus) {
        eprintln!("[загрузка] {status:?}");
        self.push(&w, Event::Loading(!matches!(status, LoadStatus::Complete)));
    }
    fn notify_history_changed(&self, w: WebView, entries: Vec<Url>, current: usize) {
        self.push(&w, Event::History(entries, current));
    }
    fn notify_cursor_changed(&self, w: WebView, cursor: servo::Cursor) {
        self.push(&w, Event::Cursor(cursor));
    }
    fn notify_crashed(&self, w: WebView, reason: String, _: Option<String>) {
        self.push(&w, Event::Crashed(reason));
    }
    fn notify_closed(&self, w: WebView) {
        self.push(&w, Event::Closed);
    }

    /// `target="_blank"` и `window.open` открываются новой вкладкой.
    fn request_create_new(&self, parent: WebView, request: CreateNewWebViewRequest) {
        let Some(delegate) = self.this.borrow().upgrade() else {
            return;
        };
        let webview = request
            .builder(self.page_context.clone())
            .hidpi_scale_factor(Scale::new(self.window.scale_factor() as f32))
            .delegate(delegate)
            .build();
        self.push(&parent, Event::Opened(webview));
    }

    /// Геолокация, камера, микрофон и остальные разрешения запрещены.
    /// Исключения для сайтов появятся в WierPrivacy (Этап 5).
    fn request_permission(&self, _: WebView, request: PermissionRequest) {
        request.deny();
    }
}

struct Tab {
    id: u64,
    /// `None`, пока вкладку ни разу не открывали после восстановления: она не занимает память движка.
    webview: Option<WebView>,
    history: History,
    title: String,
    url: Option<Url>,
    loading: bool,
    crashed: Option<String>,
    last_active: u64,
}

impl Tab {
    fn empty(id: u64) -> Self {
        Self {
            id,
            webview: None,
            history: History::default(),
            title: String::new(),
            url: None,
            loading: false,
            crashed: None,
            last_active: now(),
        }
    }

    fn label(&self) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        match &self.url {
            Some(u) if u.as_str() != "about:blank" => u.to_string(),
            _ => "Новая вкладка".into(),
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn blank() -> Url {
    Url::parse("about:blank").expect("постоянный корректный адрес")
}

struct Browser {
    // Порядок полей важен: вкладки и GL-ресурсы освобождаются раньше Servo и окна.
    tabs: Vec<Tab>,
    egui: egui_glow::EguiGlow,
    shared: Rc<Shared>,
    page_context: Rc<OffscreenRenderingContext>,
    window_context: Rc<WindowRenderingContext>,
    servo: Servo,
    window: Arc<Window>,
    active: usize,
    next_id: u64,
    toolbar: ui::Toolbar,
    dock: dock::Dock,
    store: Store,
    settings: Settings,
    saved_settings: Settings,
    save_at: Option<Instant>,
    /// Сессия прошлого запуска, о которой ещё спрашиваем. Пока она здесь, файл не перезаписываем.
    recovery: Option<SavedSession>,
    /// Область страницы в физических пикселях: x, y, ширина, высота.
    page: [f32; 4],
    frame_ready: bool,
    cursor: PhysicalPosition<f64>,
    pointer_in_page: bool,
    buttons_in_page: u8,
    page_focused: bool,
    modifiers: ModifiersState,
}

impl Browser {
    fn new(
        event_loop: &ActiveEventLoop,
        waker: Waker,
        start: Option<Url>,
        store: Store,
    ) -> Result<Self, Box<dyn Error>> {
        let previous = store.load_session();
        let settings = store.load_settings();
        let size = previous
            .as_ref()
            .map(|s| s.window)
            .filter(|(w, h)| *w >= 420 && *h >= 300)
            .unwrap_or((1200, 800));
        let window = Arc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title("WierBrowser")
                    .with_inner_size(LogicalSize::new(size.0, size.1))
                    .with_min_inner_size(LogicalSize::new(420.0, 300.0)),
            )?,
        );
        let window_context = Rc::new(
            WindowRenderingContext::new(
                event_loop.display_handle()?,
                window.window_handle()?,
                window.inner_size(),
            )
            .map_err(|e| format!("не удалось создать OpenGL-контекст: {e:?}"))?,
        );
        window_context
            .make_current()
            .map_err(|e| format!("не удалось активировать OpenGL-контекст: {e:?}"))?;
        let page_context = Rc::new(window_context.offscreen_context(window.inner_size()));

        let opts = Opts {
            config_dir: Some(paths::profile_dir()?),
            // По умолчанию Servo завершает весь процесс при панике любой страницы
            // (режим для тестов). Браузеру нужно закрыть только упавшую страницу.
            hard_fail: false,
            ..Opts::default()
        };
        let servo = ServoBuilder::default()
            .opts(opts)
            .preferences(Preferences {
                devtools_server_enabled: false,
                // Скрипты YouTube (и многих сайтов) проверяют window.IntersectionObserver и без него
                // падают; в Servo 0.9 реализация есть, но выключена по умолчанию.
                dom_intersection_observer_enabled: true,
                // Сайты (lichess, YouTube) проверяют window.indexedDB; в Servo 0.9 он выключен по умолчанию.
                dom_indexeddb_enabled: true,
                ..Preferences::default()
            })
            .event_loop_waker(Box::new(waker))
            .build();
        servo.setup_logging();
        logs::install_panic_hook();

        let shared = Rc::new(Shared {
            window: window.clone(),
            page_context: page_context.clone(),
            events: RefCell::new(Vec::new()),
            this: RefCell::new(std::rc::Weak::new()),
        });
        *shared.this.borrow_mut() = Rc::downgrade(&shared);

        let egui =
            egui_glow::EguiGlow::new(event_loop, window_context.glow_gl_api(), None, None, false);

        // egui просит дополнительный кадр, например чтобы показать только что открытое меню.
        // Отложенные запросы (мигание курсора) не обслуживаем: в простое браузер не рисует.
        let repaint_window = window.clone();
        egui.egui_ctx.set_request_repaint_callback(move |info| {
            if info.delay < Duration::from_millis(100) {
                repaint_window.request_redraw();
            }
        });
        egui.egui_ctx
            .all_styles_mut(|style| style.visuals.text_cursor.blink = false);

        let clean = store.was_clean();
        store.mark(false)?;
        let inner = window.inner_size();
        let mut browser = Self {
            tabs: Vec::new(),
            egui,
            shared,
            page_context,
            window_context,
            servo,
            window,
            active: 0,
            next_id: 1,
            toolbar: ui::Toolbar::default(),
            dock: dock::Dock::default(),
            saved_settings: settings.clone(),
            settings,
            store,
            save_at: None,
            recovery: None,
            page: [0.0, 0.0, inner.width as f32, inner.height as f32],
            frame_ready: false,
            cursor: PhysicalPosition::new(0.0, 0.0),
            pointer_in_page: false,
            buttons_in_page: 0,
            page_focused: false,
            modifiers: ModifiersState::empty(),
        };
        match previous {
            Some(s) if clean || browser.settings.always_restore => browser.restore(s),
            Some(s) => {
                browser.recovery = Some(s);
                browser.new_tab(None);
            }
            None => {
                // Нет сессии для восстановления: временные cookie прошлого запуска не нужны.
                browser
                    .servo
                    .site_data_manager()
                    .clear_session_cookies(None);
                browser.new_tab(None);
            }
        }
        if let Some(url) = start {
            let only_blank = browser.tabs.len() == 1 && browser.tabs[0].url.is_none();
            // Вкладка сразу создаётся с адресом: `load()` поверх ещё не готовой about:blank теряется.
            if only_blank {
                browser.tabs.clear();
            }
            browser.new_tab(Some(url));
        }
        browser.window.request_redraw();
        Ok(browser)
    }

    fn make_webview(&self, url: Url) -> WebView {
        WebViewBuilder::new(&self.servo, self.page_context.clone())
            .url(url)
            .hidpi_scale_factor(Scale::new(self.window.scale_factor() as f32))
            .delegate(self.shared.clone())
            .build()
    }

    fn mark_dirty(&mut self) {
        self.save_at
            .get_or_insert_with(|| Instant::now() + SAVE_DELAY);
    }

    fn snapshot(&self) -> SavedSession {
        let size: LogicalSize<u32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        SavedSession {
            tabs: self
                .tabs
                .iter()
                .map(|t| {
                    let (entries, index) = t.history.snapshot(MAX_HISTORY);
                    SavedTab {
                        id: t.id,
                        title: t.title.clone(),
                        history: entries.iter().map(storage::sanitize).collect(),
                        index,
                        last_active: t.last_active,
                    }
                })
                .collect(),
            active: self.active,
            window: (size.width, size.height),
        }
    }

    fn save(&mut self) -> bool {
        self.save_at = None;
        let mut ok = true;
        if self.settings != self.saved_settings {
            match self.store.save_settings(&self.settings) {
                Ok(()) => self.saved_settings = self.settings.clone(),
                Err(e) => {
                    eprintln!("не удалось сохранить настройки: {e}");
                    ok = false;
                }
            }
        }
        if self.recovery.is_none() {
            if let Err(e) = self.store.save_session(&self.snapshot()) {
                eprintln!("не удалось сохранить сессию: {e}");
                ok = false;
            }
        }
        ok
    }

    fn restore(&mut self, session: SavedSession) {
        for old in self.tabs.drain(..) {
            drop(old.webview);
        }
        for saved in session.tabs {
            let entries: Vec<Url> = saved
                .history
                .iter()
                .filter_map(|u| Url::parse(u).ok())
                .collect();
            let history = History::restore(entries, saved.index);
            let mut tab = Tab::empty(saved.id);
            tab.url = history.current().cloned();
            tab.history = history;
            tab.title = saved.title;
            tab.last_active = saved.last_active;
            self.next_id = self.next_id.max(saved.id + 1);
            self.tabs.push(tab);
        }
        if self.tabs.is_empty() {
            return self.new_tab(None);
        }
        self.select(session.active.min(self.tabs.len() - 1));
    }

    fn new_tab(&mut self, url: Option<Url>) {
        let mut tab = Tab::empty(self.next_id);
        self.next_id += 1;
        let target = url.clone().unwrap_or_else(blank);
        tab.history = History::restore(vec![target.clone()], 0);
        tab.url = url.clone();
        tab.loading = url.is_some();
        tab.webview = Some(self.make_webview(target));
        self.tabs.push(tab);
        self.select(self.tabs.len() - 1);
    }

    fn select(&mut self, index: usize) {
        self.active = index;
        if self.tabs[index].webview.is_none() {
            let url = self.tabs[index]
                .history
                .current()
                .cloned()
                .unwrap_or_else(blank);
            let webview = self.make_webview(url);
            self.tabs[index].webview = Some(webview);
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            if let Some(w) = &tab.webview {
                if i == index {
                    w.show();
                } else {
                    w.hide();
                }
            }
        }
        let size = self.page_context.size();
        if let Some(w) = &self.tabs[index].webview {
            w.resize(size);
        }
        self.tabs[index].last_active = now();
        let is_blank = self.tabs[index]
            .url
            .as_ref()
            .is_none_or(|u| u.as_str() == "about:blank");
        self.toolbar.editing = false;
        self.toolbar.focus_requested = is_blank && self.recovery.is_none();
        self.set_page_focus(!is_blank);
        self.sync_address();
        self.sync_title();
        self.frame_ready = true;
        self.mark_dirty();
        self.window.request_redraw();
    }

    fn close_tab(&mut self, index: usize) {
        let was_active = index == self.active;
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            return self.new_tab(None);
        }
        if was_active {
            self.select(index.min(self.tabs.len() - 1));
        } else if index < self.active {
            self.active -= 1;
        }
        self.mark_dirty();
        self.window.request_redraw();
    }

    fn webview(&self) -> Option<&WebView> {
        self.tabs.get(self.active)?.webview.as_ref()
    }

    fn sync_address(&mut self) {
        self.toolbar.address = match &self.tabs[self.active].url {
            Some(u) if u.as_str() != "about:blank" => u.to_string(),
            _ => String::new(),
        };
    }

    fn sync_title(&self) {
        let tab = &self.tabs[self.active];
        if tab.title.is_empty() {
            self.window.set_title("WierBrowser");
        } else {
            self.window
                .set_title(&format!("{} — WierBrowser", tab.title));
        }
    }

    fn process_events(&mut self) {
        let events = std::mem::take(&mut *self.shared.events.borrow_mut());
        for (id, event) in events {
            let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.webview.as_ref().is_some_and(|w| w.id() == id))
            else {
                continue;
            };
            let is_active = i == self.active;
            match event {
                Event::Frame => self.frame_ready |= is_active,
                Event::Url(url) => {
                    self.tabs[i].url = Some(url);
                    if is_active && !self.toolbar.editing {
                        self.sync_address();
                    }
                    self.mark_dirty();
                }
                Event::Title(title) => {
                    self.tabs[i].title = title.unwrap_or_default();
                    if is_active {
                        self.sync_title();
                    }
                    self.mark_dirty();
                }
                Event::Loading(loading) => self.tabs[i].loading = loading,
                Event::History(entries, current) => {
                    self.tabs[i].history.update(entries, current);
                    self.mark_dirty();
                }
                Event::Cursor(cursor) if is_active => match input::cursor(cursor) {
                    Some(icon) => {
                        self.window.set_cursor_visible(true);
                        self.window.set_cursor(icon);
                    }
                    None => self.window.set_cursor_visible(false),
                },
                Event::Cursor(_) => {}
                Event::Crashed(reason) => {
                    let tab = &mut self.tabs[i];
                    tab.crashed = Some(reason);
                    tab.loading = false;
                    // Освобождаем упавший WebView сразу: у вкладки нет живого движка, а повторное
                    // открытие создаёт новый. Остальные вкладки не затрагиваются.
                    tab.webview = None;
                    tab.history.detach();
                }
                Event::Closed => self.close_tab(i),
                Event::Opened(webview) => {
                    let mut tab = Tab::empty(self.next_id);
                    self.next_id += 1;
                    tab.webview = Some(webview);
                    self.tabs.push(tab);
                    self.select(self.tabs.len() - 1);
                    self.set_page_focus(true);
                    self.toolbar.focus_requested = false;
                }
            }
        }
    }

    fn set_page_focus(&mut self, focused: bool) {
        self.page_focused = focused;
        if focused {
            if let Some(w) = self.webview() {
                w.set_focused(true);
            }
            self.egui.egui_ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
    }

    fn page_point(&self) -> DevicePoint {
        DevicePoint::new(
            self.cursor.x as f32 - self.page[0],
            self.cursor.y as f32 - self.page[1],
        )
    }

    /// Курсор над страницей, и поверх неё нет меню или окна интерфейса.
    fn over_page(&self) -> bool {
        let [x, y, w, h] = self.page;
        let (cx, cy) = (self.cursor.x as f32, self.cursor.y as f32);
        if cx < x || cy < y || cx >= x + w || cy >= y + h {
            return false;
        }
        let ctx = &self.egui.egui_ctx;
        let scale = ctx.pixels_per_point();
        let floating = ctx
            .layer_id_at(egui::pos2(cx / scale, cy / scale))
            .is_some_and(|l| l.order != egui::Order::Background);
        !floating && !ctx.any_popup_open() && !self.dock.dragging && self.recovery.is_none()
    }

    fn load(&mut self, url: Url) {
        let tab = &mut self.tabs[self.active];
        if tab.crashed.is_some() {
            // У упавшей страницы нет движка, который принял бы переход.
            tab.history.navigate(url.clone());
            return self.reopen(url);
        }
        tab.url = Some(url.clone());
        if let Some(w) = &tab.webview {
            w.load(url);
        }
        self.toolbar.editing = false;
        self.sync_address();
        self.set_page_focus(true);
    }

    /// Переход по части истории, которую Servo не знает: создаём WebView заново.
    fn reopen(&mut self, url: Url) {
        let webview = self.make_webview(url.clone());
        let size = self.page_context.size();
        webview.resize(size);
        webview.show();
        let tab = &mut self.tabs[self.active];
        tab.webview = Some(webview);
        tab.url = Some(url);
        tab.title.clear();
        tab.crashed = None;
        self.sync_address();
        self.sync_title();
        self.set_page_focus(true);
        self.mark_dirty();
    }

    fn back(&mut self) {
        let alive = self.tabs[self.active].crashed.is_none();
        match self.webview() {
            Some(w) if alive && w.can_go_back() => {
                w.go_back(1);
            }
            _ => {
                if let Some(url) = self.tabs[self.active].history.step_back() {
                    self.reopen(url);
                }
            }
        }
    }

    fn forward(&mut self) {
        let alive = self.tabs[self.active].crashed.is_none();
        match self.webview() {
            Some(w) if alive && w.can_go_forward() => {
                w.go_forward(1);
            }
            _ => {
                if let Some(url) = self.tabs[self.active].history.step_forward() {
                    self.reopen(url);
                }
            }
        }
    }

    fn reload(&mut self) {
        let tab = &self.tabs[self.active];
        if tab.crashed.is_some() {
            if let Some(url) = tab.history.current().cloned().or_else(|| tab.url.clone()) {
                self.reopen(url);
            }
            return;
        }
        if let Some(w) = self.webview() {
            w.reload();
        }
    }

    fn act(&mut self, action: ui::Action) {
        match action {
            ui::Action::Back => self.back(),
            ui::Action::Forward => self.forward(),
            ui::Action::ReloadPage => self.reload(),
            ui::Action::Go(text) => {
                if let Some(url) = address::resolve(&text) {
                    self.load(url);
                }
            }
        }
        self.window.request_redraw();
    }

    fn dock_act(&mut self, action: dock::Action) {
        match action {
            dock::Action::New => self.new_tab(None),
            dock::Action::Select(i) => self.select(i),
            dock::Action::Close(i) => self.close_tab(i),
            dock::Action::SetPinned(pinned) => self.settings.pinned = pinned,
            dock::Action::Dock(side) => self.settings.side = side,
        }
        self.mark_dirty();
        self.window.request_redraw();
    }

    // Сочетания привязаны к физическим клавишам, поэтому работают и в русской раскладке.
    fn shortcut(&mut self, key: PhysicalKey) -> bool {
        let PhysicalKey::Code(code) = key else {
            return false;
        };
        if self.recovery.is_some() {
            return false;
        }
        let (ctrl, alt, shift) = (
            self.modifiers.control_key(),
            self.modifiers.alt_key(),
            self.modifiers.shift_key(),
        );
        let count = self.tabs.len();
        match code {
            KeyCode::F12 if ctrl && shift => {
                if let Some(w) = self.webview() {
                    w.evaluate_javascript(diag::PAGE_DUMP_SCRIPT, diag::save);
                }
            }
            KeyCode::F5 => self.reload(),
            KeyCode::KeyR if ctrl && !alt => self.reload(),
            KeyCode::ArrowLeft if alt => self.back(),
            KeyCode::ArrowRight if alt => self.forward(),
            KeyCode::KeyT if ctrl && !alt => self.new_tab(None),
            KeyCode::KeyW if ctrl && !alt => self.close_tab(self.active),
            KeyCode::Tab if ctrl && shift => self.select((self.active + count - 1) % count),
            KeyCode::Tab if ctrl => self.select((self.active + 1) % count),
            KeyCode::KeyL if ctrl && !alt => {
                self.page_focused = false;
                self.toolbar.focus_requested = true;
            }
            _ => return false,
        }
        self.window.request_redraw();
        true
    }

    fn draw(&mut self) {
        let tab = &self.tabs[self.active];
        let w = tab.webview.as_ref();
        let alive = tab.crashed.is_none();
        let can_back = alive && w.is_some_and(|w| w.can_go_back()) || tab.history.has_past();
        let can_forward =
            alive && w.is_some_and(|w| w.can_go_forward()) || tab.history.has_future();
        let loading = tab.loading;
        let crashed = tab.crashed.clone();
        let infos: Vec<dock::TabInfo> = self
            .tabs
            .iter()
            .map(|t| dock::TabInfo {
                title: t.label(),
                loading: t.loading,
            })
            .collect();
        let active = self.active;
        let asking = self.recovery.is_some();

        let mut actions = Vec::new();
        let mut dock_actions = Vec::new();
        let mut answer = None;
        let mut page = egui::Rect::NOTHING;
        let (toolbar, dock, settings) = (&mut self.toolbar, &mut self.dock, &mut self.settings);
        self.egui.run(&self.window, |root| {
            // Верхняя панель вкладок идёт над адресной строкой, боковые и нижняя — под ней.
            let top = settings.side == storage::Side::Top;
            if top {
                dock.show(root, settings, &infos, active, &mut dock_actions);
            }
            actions.extend(toolbar.show(root, can_back, can_forward, loading));
            if !top {
                dock.show(root, settings, &infos, active, &mut dock_actions);
            }
            page = root.available_rect_before_wrap();
            dock.overlay(root, &mut dock_actions);
            if asking {
                egui::Window::new("Восстановление сессии")
                    .collapsible(false)
                    .resizable(false)
                    .title_bar(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(root.ctx(), |ui| {
                        ui.add_space(6.0);
                        ui.label(
                            "WierBrowser был закрыт некорректно. Восстановить предыдущую сессию?",
                        );
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.button("Восстановить").clicked() {
                                answer = Some((true, false));
                            }
                            if ui.button("Начать заново").clicked() {
                                answer = Some((false, false));
                            }
                            if ui.button("Не спрашивать снова").clicked() {
                                answer = Some((true, true));
                            }
                        });
                        ui.add_space(4.0);
                        ui.small("«Не спрашивать снова» — всегда восстанавливать автоматически.");
                    });
            } else if let Some(reason) = &crashed {
                egui::Window::new("Страница аварийно завершилась")
                    .collapsible(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(root.ctx(), |ui| {
                        ui.label(
                            "Эта вкладка упала из-за ошибки движка. Остальные вкладки работают.",
                        );
                        ui.label(reason);
                        if let Ok(path) = logs::file() {
                            ui.small(format!("Подробности: {}", path.display()));
                        }
                        if ui.button("Перезагрузить страницу").clicked() {
                            actions.push(ui::Action::ReloadPage);
                        }
                    });
            }
        });

        let scale = self.egui.egui_ctx.pixels_per_point();
        let px = |v: f32| (v * scale).round();
        self.page = [
            px(page.min.x),
            px(page.min.y),
            px(page.width()).max(1.0),
            px(page.height()).max(1.0),
        ];
        let size = PhysicalSize::new(self.page[2] as u32, self.page[3] as u32);
        if self.page_context.size() != size {
            if let Some(w) = self.webview() {
                w.resize(size);
            }
            self.window.request_redraw();
        }
        if std::mem::take(&mut self.frame_ready) {
            if let Some(w) = self.webview() {
                w.paint();
            }
        }

        if self.window_context.make_current().is_err() {
            return;
        }
        self.window_context.prepare_for_rendering();
        if let Some(blit) = self.page_context.render_to_parent_callback() {
            // В OpenGL начало координат снизу.
            let window_height = self.window.inner_size().height as i32;
            let [x, y, w, h] = self.page.map(|v| v as i32);
            blit(
                &self.window_context.glow_gl_api(),
                euclid::default::Rect::new(
                    euclid::default::Point2D::new(x, window_height - y - h),
                    euclid::default::Size2D::new(w, h),
                ),
            );
        }
        self.egui.paint(&self.window);
        self.window_context.present();

        match answer {
            Some((true, always)) => {
                self.settings.always_restore |= always;
                if let Some(session) = self.recovery.take() {
                    self.restore(session);
                }
                self.mark_dirty();
            }
            Some((false, _)) => {
                self.recovery = None;
                // «Начать заново»: вход, державшийся на временных cookie, не восстанавливается.
                self.servo.site_data_manager().clear_session_cookies(None);
                self.toolbar.focus_requested = true;
                self.mark_dirty();
                self.window.request_redraw();
            }
            None => {}
        }
        for a in actions {
            self.act(a);
        }
        for a in dock_actions {
            self.dock_act(a);
        }
        if self.settings != self.saved_settings {
            self.mark_dirty();
        }
    }

    fn leave_page(&mut self) {
        if self.pointer_in_page {
            self.pointer_in_page = false;
            if let Some(w) = self.webview() {
                w.notify_input_event(InputEvent::MouseLeftViewport(
                    MouseLeftViewportEvent::default(),
                ));
            }
            self.window.set_cursor_visible(true);
        }
    }

    fn event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                return;
            }
            WindowEvent::Resized(size) => {
                if size.width == 0 || size.height == 0 {
                    return; // окно свёрнуто
                }
                self.window_context.resize(*size);
                self.mark_dirty();
                self.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                for tab in &self.tabs {
                    if let Some(w) = &tab.webview {
                        w.set_hidpi_scale_factor(Scale::new(*scale_factor as f32));
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = *position;
                if self.over_page() || self.buttons_in_page > 0 {
                    let point = self.page_point();
                    if let Some(w) = self.webview() {
                        w.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(
                            point.into(),
                        )));
                    }
                    self.pointer_in_page = true;
                    if self.buttons_in_page > 0 {
                        return;
                    }
                } else {
                    self.leave_page();
                }
            }
            WindowEvent::CursorLeft { .. } => self.leave_page(),
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = *state == ElementState::Pressed;
                if pressed && self.recovery.is_none() {
                    match button {
                        winit::event::MouseButton::Back => return self.act(ui::Action::Back),
                        winit::event::MouseButton::Forward => return self.act(ui::Action::Forward),
                        _ => {}
                    }
                }
                let to_page = if pressed {
                    self.over_page()
                } else {
                    self.buttons_in_page > 0
                };
                if to_page {
                    if let Some(b) = input::mouse_button(*button) {
                        if pressed {
                            self.buttons_in_page += 1;
                            self.set_page_focus(true);
                            self.window.request_redraw();
                        } else {
                            self.buttons_in_page -= 1;
                        }
                        let action = if pressed {
                            MouseButtonAction::Down
                        } else {
                            MouseButtonAction::Up
                        };
                        let point = self.page_point();
                        if let Some(w) = self.webview() {
                            w.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                                action,
                                b,
                                point.into(),
                            )));
                        }
                        return;
                    }
                } else if pressed {
                    self.page_focused = false;
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.over_page() => {
                let (x, y, mode) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        (*x as f64 * 76.0, *y as f64 * 76.0, WheelMode::DeltaLine)
                    }
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y, WheelMode::DeltaPixel),
                };
                let event = InputEvent::Wheel(WheelEvent::new(
                    WheelDelta { x, y, z: 0.0, mode },
                    self.page_point().into(),
                    input::modifiers(self.modifiers),
                ));
                if let Some(w) = self.webview() {
                    w.notify_input_event(event);
                }
                return;
            }
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } => {
                if key.state == ElementState::Pressed && self.shortcut(key.physical_key) {
                    return;
                }
                if self.page_focused && self.recovery.is_none() {
                    if let Some(w) = self.webview() {
                        w.notify_input_event(InputEvent::Keyboard(input::keyboard(
                            key,
                            self.modifiers,
                        )));
                    }
                    return;
                }
            }
            _ => {}
        }
        if self.egui.on_window_event(&self.window, &event).repaint {
            self.window.request_redraw();
        }
    }
}

struct App {
    waker: Waker,
    start: Option<Url>,
    store: Option<Store>,
    browser: Option<Browser>,
    error: Option<String>,
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(store) = self.store.take() else {
            return;
        };
        match Browser::new(event_loop, self.waker.clone(), self.start.take(), store) {
            Ok(b) => self.browser = Some(b),
            Err(e) => {
                self.error = Some(e.to_string());
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: Wake) {
        if let Some(b) = &mut self.browser {
            b.servo.spin_event_loop();
            b.process_events();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(b) = &mut self.browser {
            b.servo.spin_event_loop();
            b.process_events();
            b.event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(b) = &mut self.browser else { return };
        if b.save_at.is_some_and(|t| Instant::now() >= t) {
            b.save();
        }
        event_loop.set_control_flow(match b.save_at {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(mut b) = self.browser.take() {
            // Метка «чисто» ставится только после успешной записи сессии.
            // Если вопрос о восстановлении остался без ответа, зададим его снова.
            if b.save() && b.recovery.is_none() {
                if let Err(e) = b.store.mark(true) {
                    eprintln!("не удалось записать метку завершения: {e}");
                }
            }
            b.egui.destroy();
        }
    }
}

/// Версия, коммит и дата сборки (то же самое записано в BUILD-INFO.txt пакета).
fn version_line() -> String {
    format!(
        "WierBrowser {} (commit {}, Servo 0.9.0, {}, {}, built {})",
        env!("CARGO_PKG_VERSION"),
        env!("WIER_GIT_SHA"),
        std::env::consts::ARCH,
        if cfg!(feature = "angle") {
            "ANGLE"
        } else {
            "WGL"
        },
        env!("WIER_BUILD_DATE")
    )
}

fn main() -> Result<std::process::ExitCode, Box<dyn Error>> {
    // Use only the private set of GStreamer plugins in the distributed build.
    if let Some(dir) = std::env::current_exe()?.parent() {
        let plugins = dir.join("gst-plugins");
        if plugins.is_dir() {
            // SAFETY: process entry point, before winit, Servo and worker threads.
            unsafe {
                std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", plugins);
                std::env::set_var("GST_PLUGIN_PATH_1_0", "");
                std::env::set_var("GST_REGISTRY_FORK", "no");
            }
        }
    }
    let arg = std::env::args().nth(1);
    if arg.as_deref() == Some("--gl-probe") {
        return Ok(glprobe::run());
    }
    if arg.as_deref() == Some("--version") {
        println!("{}", version_line());
        return Ok(std::process::ExitCode::SUCCESS);
    }
    if !logs::is_child() {
        if let Ok(code) = logs::supervise() {
            return Ok(code);
        }
        // Журнал или дочерний процесс недоступны — работаем без наблюдателя.
    }
    let start = arg.as_deref().and_then(address::resolve);
    let store = Store::open(&paths::data_dir()?)?;

    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| "не удалось установить TLS-провайдер")?;

    let event_loop = EventLoop::<Wake>::with_user_event().build()?;
    let mut app = App {
        waker: Waker(event_loop.create_proxy()),
        start,
        store: Some(store),
        browser: None,
        error: None,
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e.into()),
        None => Ok(std::process::ExitCode::SUCCESS),
    }
}
