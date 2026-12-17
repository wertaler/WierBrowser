//! Главный цикл WierBrowser: окно winit, интерфейс egui, движок Servo.
//!
//! Приложение не рисует в простое: перерисовка только по событиям Servo,
//! вводу пользователя, отложенной записи сессии и часам домашней страницы.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::history::History;
use crate::storage;
use crate::storage::{
    CacheMode, MAX_HISTORY, SavedSession, SavedTab, Settings, Side, Store, ThemeChoice,
};
use euclid::Scale;
use servo::{
    CreateNewWebViewRequest, DevicePoint, EventLoopWaker, InputEvent, LoadStatus,
    MediaSessionActionType, MediaSessionEvent, MediaSessionPlaybackState, MouseButtonAction,
    MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, OffscreenRenderingContext, Opts,
    PermissionRequest, Preferences, RenderingContext, Servo, ServoBuilder, StorageType,
    WebResourceLoad, WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate, WebViewId,
    WheelDelta, WheelEvent, WheelMode, WindowRenderingContext,
};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use winit::window::{Theme, Window, WindowId};

use crate::address;
use crate::block::{self, Blocker};
use crate::dock;
use crate::glass;
use crate::homepage::{self, Homepage};
use crate::input;
use crate::paths;
use crate::settings_ui::{self, EnvInfo, SettingsWindow, UiAction};
use crate::theme;
use crate::ui::{self, Toolbar};
use crate::wallpaper::{self, Wallpaper};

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
    Media(MediaSessionEvent),
    /// Запрос ресурса из сети: WierBlock решает, пропускать или блокировать.
    Resource(WebResourceLoad),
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
    fn notify_new_frame_ready(&self, w: WebView) {
        self.push(&w, Event::Frame);
    }
    fn notify_url_changed(&self, w: WebView, url: Url) {
        self.push(&w, Event::Url(url));
    }
    fn notify_page_title_changed(&self, w: WebView, title: Option<String>) {
        self.push(&w, Event::Title(title));
    }
    fn notify_load_status_changed(&self, w: WebView, status: LoadStatus) {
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

    /// WierBlock: каждый HTTP-запрос проходит через блокировщик.
    /// Если обработчик не перехватит загрузку, она продолжится штатно.
    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        self.push(&webview, Event::Resource(load));
    }

    /// Индикатор медиавоспроизведения на вкладке (Media Session API).
    fn notify_media_session_event(&self, webview: WebView, event: MediaSessionEvent) {
        self.push(&webview, Event::Media(event));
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
    /// Сайт сообщает о медиасессии: на вкладке есть индикатор и кнопка паузы.
    media: bool,
    /// Медиа воспроизводится (иначе на паузе).
    playing: bool,
    /// Вкладка закреплена для фонового воспроизведения: WierTabManager не выгружает её.
    pinned_media: bool,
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
            media: false,
            playing: false,
            pinned_media: false,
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

    /// Вкладка открыта (не восстановлена) и показывает пустую страницу: домашняя.
    fn is_home(&self) -> bool {
        self.crashed.is_none()
            && self
                .url
                .as_ref()
                .is_none_or(|u| u.as_str() == "about:blank")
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
    toolbar: Toolbar,
    dock: dock::Dock,
    home: Homepage,
    wallpaper: Wallpaper,
    settings_win: SettingsWindow,
    blocker: Blocker,
    update_rx: Option<mpsc::Receiver<block::UpdateOutcome>>,
    data_dir: PathBuf,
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
    /// Параметры Glass, применённые к окну последними (чтобы не вызывать DWM каждый кадр).
    glass_applied: Option<(u8, u8, [u8; 3], bool)>,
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
        let data_dir = paths::data_dir()?;
        let size = previous
            .as_ref()
            .map(|s| s.window)
            .filter(|(w, h)| *w >= 420 && *h >= 300)
            .unwrap_or((1200, 800));
        // Прозрачность окна нужна теме Glass (экспериментально, см. MASTER_SPEC.md).
        let window = Arc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title("WierBrowser")
                    .with_inner_size(LogicalSize::new(size.0, size.1))
                    .with_min_inner_size(LogicalSize::new(420.0, 300.0))
                    .with_transparent(true),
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

        let cache = settings.cache;
        let opts = Opts {
            config_dir: Some(paths::profile_dir()?),
            ..Opts::default()
        };
        let servo = ServoBuilder::default()
            .opts(opts)
            .preferences(Preferences {
                devtools_server_enabled: false,
                network_http_cache_enabled: cache != CacheMode::Off,
                network_http_disk_cache_enabled: cache != CacheMode::Off,
                network_http_disk_cache_size: cache.bytes(),
                ..Preferences::default()
            })
            .event_loop_waker(Box::new(waker))
            .build();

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

        let blocker = Blocker::load(&data_dir.join("Filters"), &settings.block);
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
            toolbar: Toolbar::default(),
            dock: dock::Dock::default(),
            home: Homepage::default(),
            wallpaper: Wallpaper::default(),
            settings_win: SettingsWindow::default(),
            blocker,
            update_rx: None,
            data_dir,
            store,
            saved_settings: settings.clone(),
            settings,
            save_at: None,
            recovery: None,
            page: [0.0, 0.0, inner.width as f32, inner.height as f32],
            frame_ready: false,
            cursor: PhysicalPosition::new(0.0, 0.0),
            pointer_in_page: false,
            buttons_in_page: 0,
            page_focused: false,
            modifiers: ModifiersState::empty(),
            glass_applied: None,
        };
        browser.apply_glass();
        match previous {
            Some(s) if clean || browser.settings.always_restore => browser.restore(s),
            Some(s) => {
                browser.recovery = Some(s);
                browser.new_tab(None);
            }
            None => browser.new_tab(None),
        }
        if let Some(url) = start {
            let only_blank = browser.tabs.len() == 1 && browser.tabs[0].url.is_none();
            if only_blank {
                browser.load(url);
            } else {
                browser.new_tab(Some(url));
            }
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
                        pinned_media: t.pinned_media,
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
            tab.pinned_media = saved.pinned_media;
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
        tab.loading = url.is_some() && url.as_ref().is_some_and(|u| u.as_str() != "about:blank");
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
        let is_home = self.tabs[index].is_home();
        self.toolbar.editing = false;
        self.toolbar.focus_requested = is_home && self.recovery.is_none();
        self.set_page_focus(!is_home);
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
            // Запросы ресурсов не привязаны к вкладке: их проверяет WierBlock.
            match event {
                Event::Resource(load) => {
                    self.handle_resource(load);
                    continue;
                }
                _ => {}
            }
            let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.webview.as_ref().is_some_and(|w| w.id() == id))
            else {
                continue;
            };
            let is_active = i == self.active;
            match event {
                Event::Resource(_) => unreachable!("обработан выше"),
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
                Event::Crashed(reason) => self.tabs[i].crashed = Some(reason),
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
                Event::Media(event) => match event {
                    MediaSessionEvent::PlaybackStateChange(state) => {
                        self.tabs[i].media = !matches!(state, MediaSessionPlaybackState::None_);
                        self.tabs[i].playing = matches!(state, MediaSessionPlaybackState::Playing);
                    }
                    MediaSessionEvent::SetMetadata(meta) => {
                        // Название композиции показывается в подсказке вкладки.
                        if !meta.title.is_empty() {
                            let media_title = meta.title;
                            let tab = &mut self.tabs[i];
                            tab.title = media_title;
                            if is_active {
                                self.sync_title();
                            }
                        }
                    }
                    MediaSessionEvent::SetPositionState(_) => {
                        self.tabs[i].media = true;
                    }
                },
            }
        }
    }

    /// Проверка одного сетевого запроса WierBlock'ом.
    fn handle_resource(&mut self, load: WebResourceLoad) {
        let request = load.request();
        let url = request.url.to_string();
        let method = request.method.as_str().to_string();
        let destination = format!("{:?}", request.destination);
        let rtype = block::request_type_from_destination(&destination);
        let source = request
            .referrer_url
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_default();
        if self.blocker.should_block(&url, rtype, &method, &source) {
            self.blocker.bump();
            if let Ok(blocked_url) = Url::parse(&url) {
                let response = WebResourceResponse::new(blocked_url)
                    .status_code(http::StatusCode::FORBIDDEN)
                    .status_message(b"Forbidden by WierBlock".to_vec());
                load.intercept(response).finish();
            }
        }
        // Не перехватили — загрузка продолжается сама: WebResourceLoad
        // отвечает DoNotIntercept при удалении (AutomaticResponder).
    }

    fn set_page_focus(&mut self, focused: bool) {
        self.page_focused = focused;
        if focused {
            if let Some(w) = self.webview() {
                w.set_focused(true);
            }
        } else {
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

    /// Курсор над страницей, и поверх неё нет меню, окна интерфейса или домашней страницы.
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
        tab.crashed = None;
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
        match self.webview() {
            Some(w) if w.can_go_back() => {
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
        match self.webview() {
            Some(w) if w.can_go_forward() => {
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
        self.tabs[self.active].crashed = None;
        if let Some(w) = self.webview() {
            w.reload();
        }
    }

    fn go_home(&mut self) {
        // Домашняя страница — служебный вид пустой вкладки: адреса в истории нет.
        self.load(blank());
        self.toolbar.focus_requested = false;
    }

    fn act(&mut self, action: ui::Action) {
        match action {
            ui::Action::Back => self.back(),
            ui::Action::Forward => self.forward(),
            ui::Action::ReloadPage => self.reload(),
            ui::Action::Home => self.go_home(),
            ui::Action::ToggleSettings => self.settings_win.toggle(),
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
            dock::Action::TogglePlay(i) => {
                // Media Session активен один на браузер (ограничение API Servo,
                // зафиксировано в MASTER_SPEC.md): команда уходит активной медиасессии.
                let action = if self.tabs.get(i).is_some_and(|t| t.playing) {
                    MediaSessionActionType::Pause
                } else {
                    MediaSessionActionType::Play
                };
                if let Some(w) = self.tabs[i].webview.as_ref() {
                    w.notify_media_session_action_event(action);
                }
            }
            dock::Action::TogglePinMedia(i) => {
                if let Some(tab) = self.tabs.get_mut(i) {
                    tab.pinned_media = !tab.pinned_media;
                }
            }
        }
        self.mark_dirty();
        self.window.request_redraw();
    }

    /// Действия из окна настроек.
    fn settings_act(&mut self, action: UiAction) {
        match action {
            UiAction::UpdateFilterLists => {
                self.update_rx = Some(self.blocker.update_lists());
                self.settings_win
                    .set_notice(Some("Обновление списков запущено…".into()));
            }
            UiAction::ClearCookies => {
                self.servo.site_data_manager().clear_cookies(None);
                self.settings_win
                    .set_notice(Some("Cookies очищены.".into()));
            }
            UiAction::ClearSiteData => {
                let manager = self.servo.site_data_manager();
                let sites: Vec<String> = manager
                    .site_data(StorageType::all())
                    .iter()
                    .map(|s| s.name().to_string())
                    .collect();
                let refs: Vec<&str> = sites.iter().map(|s| s.as_str()).collect();
                manager.clear_site_data(&refs, StorageType::all());
                self.settings_win
                    .set_notice(Some(format!("Данные {} сайтов очищены.", refs.len())));
            }
            UiAction::ClearHttpCache => {
                self.servo.network_manager().clear_cache();
                self.settings_win.set_notice(Some(
                    "HTTP-кеш очищен. Сессия и настройки не тронуты.".into(),
                ));
            }
            UiAction::ResetColors => {
                self.settings.colors = Default::default();
                self.settings_win
                    .set_notice(Some("Пользовательские цвета сброшены.".into()));
            }
        }
        self.mark_dirty();
        self.window.request_redraw();
    }

    /// Опрос результатов ручного обновления списков (фоновый поток).
    fn poll_updates(&mut self) {
        // Receiver вынимается из self: внутри цикла изменяем блокировщик.
        let mut rx = match self.update_rx.take() {
            Some(rx) => rx,
            None => return,
        };
        let mut notices: Vec<String> = Vec::new();
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(block::UpdateOutcome::Updated { name, rules }) => {
                    self.blocker.mark_updated(&name, rules);
                    notices.push(format!("{name}: загружено {rules} правил."));
                }
                Ok(block::UpdateOutcome::Failed { name, error }) => {
                    notices.push(format!("{name}: не удалось — {error}."));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // Обновление ещё идёт: возвращаем канал на место.
                    self.update_rx = Some(rx);
                    if !notices.is_empty() {
                        self.settings_win.set_notice(Some(notices.join(" ")));
                        self.window.request_redraw();
                    }
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        if done {
            self.blocker.rebuild();
            notices.push("Списки обновлены и применены.".into());
        }
        if !notices.is_empty() {
            self.settings_win.set_notice(Some(notices.join(" ")));
            self.window.request_redraw();
        }
    }

    /// Применяет системное размытие к окну при изменении настроек Glass.
    fn apply_glass(&mut self) {
        let g = self.settings.glass.clamped();
        let active = self.settings.theme == ThemeChoice::Glass && g.opacity < 100;
        let signature = (g.opacity, g.blur, g.color, active);
        if self.glass_applied == Some(signature) {
            return;
        }
        let hwnd = match self.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => {
                self.glass_applied = Some(signature);
                return;
            }
        };
        if active {
            let applied = glass::apply_blur(hwnd, g.color, g.opacity, g.blur);
            if !applied {
                // Система не приняла Acrylic: интерфейс остаётся полупрозрачным без размытия.
                eprintln!(
                    "Glass: системное размытие недоступно, применён прозрачный слой без размытия"
                );
            }
        } else {
            // Вернуть обычный вид окна.
            let _ = glass::apply_blur(hwnd, g.color, 100, 0);
        }
        self.glass_applied = Some(signature);
        self.window.request_redraw();
    }

    /// Актуальная тема Windows: Some(true) — тёмная, Some(false) — светлая.
    fn system_dark(&self) -> Option<bool> {
        self.window.theme().map(|t| matches!(t, Theme::Dark))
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
            KeyCode::Comma if ctrl => self.settings_win.toggle(),
            KeyCode::Escape if self.settings_win.open => self.settings_win.toggle(),
            _ => return false,
        }
        self.window.request_redraw();
        true
    }

    fn draw(&mut self) {
        // Тема применяется до построения UI: все виджеты этого кадра уже с новыми цветами.
        let system_dark = self.system_dark();
        let current = self.settings.clone();
        let palette = theme::apply(
            &self.egui.egui_ctx,
            current.theme,
            system_dark,
            &current.glass,
            &current.colors,
            current.animations,
        );

        let tab = &self.tabs[self.active];
        let w = tab.webview.as_ref();
        let can_back = w.is_some_and(|w| w.can_go_back()) || tab.history.has_past();
        let can_forward = w.is_some_and(|w| w.can_go_forward()) || tab.history.has_future();
        let loading = tab.loading;
        let crashed = tab.crashed.clone();
        let show_home = tab.is_home() && self.recovery.is_none();
        let infos: Vec<dock::TabInfo> = self
            .tabs
            .iter()
            .map(|t| dock::TabInfo {
                title: t.label(),
                loading: t.loading,
                media: t.media,
                playing: t.playing,
                pinned_media: t.pinned_media,
            })
            .collect();
        let active = self.active;
        let asking = self.recovery.is_some();
        let home_wallpaper = self.wallpaper.get(
            &self.egui.egui_ctx,
            &current.wallpaper.path,
            current.wallpaper.blur,
        );
        let wallpaper_snapshot = home_wallpaper.cloned();
        let mut env = EnvInfo {
            version: env!("CARGO_PKG_VERSION"),
            data_dir: self.data_dir.display().to_string(),
            blocked_count: self.blocker.blocked_count(),
            lists: self.blocker.lists.clone(),
        };

        let mut actions = Vec::new();
        let mut dock_actions = Vec::new();
        let mut settings_actions = Vec::new();
        let mut home_action = None;
        let mut answer = None;
        let mut page = egui::Rect::NOTHING;
        let Browser {
            toolbar,
            dock,
            settings_win,
            home,
            settings,
            ..
        } = self;
        self.egui.run(&self.window, |root| {
            // Верхняя панель вкладок идёт над адресной строкой, боковые и нижняя — под ней.
            let top = settings.side == Side::Top;
            if top {
                dock.show(root, settings, &infos, active, &mut dock_actions);
            }
            let buttons = ui::Buttons {
                back_forward: settings.show_back_forward_buttons,
                reload: settings.show_reload_button,
                home: settings.show_home_button,
            };
            actions.extend(toolbar.show(root, &buttons, can_back, can_forward, loading));
            if !top {
                dock.show(root, settings, &infos, active, &mut dock_actions);
            }
            page = root.available_rect_before_wrap();
            dock.overlay(root, &mut dock_actions);
            if show_home {
                if let Some(outcome) = home.show_layer(
                    root.ctx(),
                    page,
                    &settings.homepage,
                    wallpaper_snapshot.as_ref(),
                    settings.wallpaper.fit,
                    settings.wallpaper.dim,
                    &palette,
                ) {
                    home_action = Some(outcome);
                }
            }
            settings_actions.extend(settings_win.show(root.ctx(), settings, &env));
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
                        ui.label(reason);
                        ui.label("Нажмите «Обновить», чтобы загрузить её снова.");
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
        let glass_active = self.settings.theme == ThemeChoice::Glass
            && self.settings.glass.clamped().opacity < 100;
        if glass_active {
            // Стекло: альфа окна 0, непрозрачны только пиксели страницы и части интерфейса.
            // Экспериментальная функция; при отсутствии альфа-канала остаётся обычный вид.
            let gl = self.window_context.glow_gl_api();
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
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

        // Синхронизируем настройки блокировщика с настройками интерфейса.
        if self.settings.block != self.saved_settings.block {
            self.blocker.apply_settings(&self.settings.block);
        }
        self.apply_glass();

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
        for a in settings_actions {
            self.settings_act(a);
        }
        if let Some(homepage::Outcome::Go(text)) = home_action {
            if let Some(url) = address::resolve(&text) {
                self.load(url);
            } else {
                self.home.search.clear();
            }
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
            b.poll_updates();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(b) = &mut self.browser {
            b.servo.spin_event_loop();
            b.process_events();
            b.poll_updates();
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
            // Финальная запись HTTP-кеша на диск — по политике WierCache.
            if b.settings.cache != CacheMode::Off {
                b.servo.network_manager().store_http_cache_to_disk();
            }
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

/// GStreamer: если runtime лежит рядом с EXE (portable-сборка из GitHub Actions),
/// настраиваем пути плагинов и DLL до инициализации движка.
fn prepare_gstreamer_runtime() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let runtime = dir.join("gstreamer-runtime");
    if !runtime.join("lib").join("gstreamer-1.0").is_dir() {
        return;
    }
    let plugins = runtime.join("lib").join("gstreamer-1.0");
    // set_var в edition 2024 небезопасен; вызывается до появления других потоков.
    unsafe {
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH", &plugins);
        if let Some(bin) = runtime.join("bin").to_str() {
            let mut new_path = std::ffi::OsString::from(bin);
            new_path.push(";");
            new_path.push(std::env::var_os("PATH").unwrap_or_default());
            std::env::set_var("PATH", new_path);
        }
    }
}

/// Точка входа: собирает цикл событий и запускает приложение.
pub fn run(start: Option<Url>, store: Store) -> Result<(), Box<dyn Error>> {
    prepare_gstreamer_runtime();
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
        None => Ok(()),
    }
}
