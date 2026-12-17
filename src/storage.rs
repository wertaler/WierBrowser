//! WierSession, WierTheme и настройки: атомарная запись JSON, резервная копия, метка чистого завершения.
//!
//! Все новые поля настроек объявлены через `#[serde(default)]`, поэтому settings.json
//! версии 0.1.0 читается без ошибок: отсутствующие поля получают значения по умолчанию.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_HISTORY: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab {
    pub id: u64,
    pub title: String,
    pub history: Vec<String>,
    pub index: usize,
    pub last_active: u64,
    /// Вкладка вручную закреплена для фонового воспроизведения (WierTabManager).
    pub pinned_media: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSession {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
    pub window: (u32, u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

/// Тема оформления. Glass — независимый визуальный слой: работает при любом положении панелей.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    /// Следует за темой Windows.
    #[default]
    System,
    Dark,
    Light,
    Glass,
}

/// Режим анимаций интерфейса.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimationsMode {
    #[default]
    All,
    Minimal,
    Off,
}

/// Политика дискового HTTP-кеша. Сессия от кеша не зависит и при очистке не удаляется.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheMode {
    Off,
    #[default]
    Mb16,
    Mb32,
    Mb64,
}

impl CacheMode {
    pub fn bytes(self) -> u64 {
        match self {
            CacheMode::Off => 0,
            CacheMode::Mb16 => 16 * 1024 * 1024,
            CacheMode::Mb32 => 32 * 1024 * 1024,
            CacheMode::Mb64 => 64 * 1024 * 1024,
        }
    }

    pub const ALL: [(&'static str, CacheMode); 4] = [
        ("Выключен", CacheMode::Off),
        ("16 МБ", CacheMode::Mb16),
        ("32 МБ", CacheMode::Mb32),
        ("64 МБ", CacheMode::Mb64),
    ];
}

/// Тема Glass: прозрачность, размытие и цвет стекла.
///
/// Размытие — системное (DWM Acrylic на Windows 10/11). На системах, где DWM-размытие
/// недоступно, применяется только полупрозрачный слой без размытия.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassSettings {
    /// Прозрачность интерфейса, 0..=100. 100 — полностью непрозрачный.
    pub opacity: u8,
    /// Интенсивность размытия, 0 (выключено)..=5 (максимальное).
    pub blur: u8,
    /// Цвет стекла, RGB.
    pub color: [u8; 3],
    /// Насыщенность цветового слоя, 50..=200 (%).
    pub saturation: u8,
    /// Яркость цветового слоя, 50..=200 (%).
    pub brightness: u8,
    /// Индивидуальная прозрачность панелей, 0..=100. 100 — как общая.
    pub panel_opacity: u8,
    /// Экспериментально: применять прозрачность и к веб-страницам, а не только к интерфейсу.
    pub web_pages: bool,
}

impl Default for GlassSettings {
    fn default() -> Self {
        Self {
            opacity: 55,
            blur: 3,
            color: [28, 28, 38],
            saturation: 100,
            brightness: 100,
            panel_opacity: 100,
            web_pages: false,
        }
    }
}

impl GlassSettings {
    pub fn clamped(&self) -> Self {
        let clamp = |v: u8, lo: u8, hi: u8| v.clamp(lo, hi);
        Self {
            opacity: self.opacity.min(100),
            blur: self.blur.min(5),
            color: self.color,
            saturation: clamp(self.saturation, 50, 200),
            brightness: clamp(self.brightness, 50, 200),
            panel_opacity: self.panel_opacity.min(100),
            web_pages: self.web_pages,
        }
    }
}

/// Способ вписывания обоев в область страницы.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperFit {
    /// Растянуть на всю область.
    #[default]
    Stretch,
    /// Вписать целиком, сохранив пропорции.
    Contain,
    /// Заполнить область, обрезав лишнее.
    Cover,
}

/// WierWallpaper: локальные обои домашней страницы и фон Glass.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperSettings {
    /// Путь к файлу PNG/JPG/WebP. Пустая строка — обои выключены.
    pub path: String,
    /// Затемнение поверх обоев, 0..=100 (%).
    pub dim: u8,
    /// Размытие обоев, 0..=5 (реализовано уменьшением разрешения текстуры).
    pub blur: u8,
    pub fit: WallpaperFit,
}

/// Быстрая ссылка домашней страницы.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HomeLink {
    pub title: String,
    pub url: String,
}

/// Домашняя страница.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HomepageSettings {
    pub show_clock: bool,
    pub links: Vec<HomeLink>,
    /// Число колонок сетки ссылок, 1..=10.
    pub columns: u8,
}

impl Default for HomepageSettings {
    fn default() -> Self {
        Self {
            show_clock: true,
            links: vec![
                HomeLink {
                    title: "Servo".into(),
                    url: "https://servo.org".into(),
                },
                HomeLink {
                    title: "GitHub".into(),
                    url: "https://github.com".into(),
                },
                HomeLink {
                    title: "Wikipedia".into(),
                    url: "https://www.wikipedia.org".into(),
                },
            ],
            columns: 5,
        }
    }
}

/// Пользовательская замена цвета отдельного элемента интерфейса.
/// `None` — используется цвет темы. Хранится как RGBA.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorOverrides {
    pub background: Option<[u8; 4]>,
    pub panel: Option<[u8; 4]>,
    pub address_bar: Option<[u8; 4]>,
    pub active_tab: Option<[u8; 4]>,
    pub inactive_tab: Option<[u8; 4]>,
    pub text: Option<[u8; 4]>,
    pub secondary_text: Option<[u8; 4]>,
    pub accent: Option<[u8; 4]>,
    pub border: Option<[u8; 4]>,
}

/// Настройки WierBlock. Списки EasyList/EasyPrivacy обновляются только вручную.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockSettings {
    pub enabled: bool,
    /// Белый список доменов: suffix-совпадение (example.com покрывает www.example.com).
    pub whitelist: Vec<String>,
    /// Пользовательские правила в синтаксисе uBlock Origin.
    pub custom_filters: Vec<String>,
}

impl BlockSettings {
    pub fn clamped(&self) -> Self {
        Self {
            enabled: self.enabled,
            whitelist: self
                .whitelist
                .iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
            custom_filters: self
                .custom_filters
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub side: Side,
    pub pinned: bool,
    pub left_width: f32,
    pub right_width: f32,
    pub always_restore: bool,
    // Этап 4: темы, кастомизация, панели.
    pub theme: ThemeChoice,
    pub glass: GlassSettings,
    pub wallpaper: WallpaperSettings,
    pub homepage: HomepageSettings,
    pub animations: AnimationsMode,
    pub colors: ColorOverrides,
    pub show_home_button: bool,
    pub show_back_forward_buttons: bool,
    pub show_reload_button: bool,
    // Геометрия панелей для каждой стороны отдельно.
    pub top_height: f32,
    pub bottom_height: f32,
    pub tab_width: f32,
    // Этап 3: производительность и медиа.
    pub cache: CacheMode,
    // Этап 5: блокировка рекламы.
    pub block: BlockSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            side: Side::Top,
            pinned: true,
            left_width: 220.0,
            right_width: 220.0,
            always_restore: false,
            theme: ThemeChoice::System,
            glass: GlassSettings::default(),
            wallpaper: WallpaperSettings::default(),
            homepage: HomepageSettings::default(),
            animations: AnimationsMode::All,
            colors: ColorOverrides::default(),
            show_home_button: true,
            show_back_forward_buttons: true,
            show_reload_button: true,
            top_height: 40.0,
            bottom_height: 40.0,
            tab_width: 190.0,
            cache: CacheMode::Mb16,
            block: BlockSettings::default(),
        }
    }
}

impl Settings {
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        s.glass = s.glass.clamped();
        s.block = s.block.clamped();
        s.left_width = s.left_width.clamp(150.0, 400.0);
        s.right_width = s.right_width.clamp(150.0, 400.0);
        s.top_height = s.top_height.clamp(32.0, 80.0);
        s.bottom_height = s.bottom_height.clamp(32.0, 80.0);
        s.tab_width = s.tab_width.clamp(120.0, 400.0);
        s.homepage.columns = s.homepage.columns.clamp(1, 10);
        s.wallpaper.dim = s.wallpaper.dim.min(100);
        s.wallpaper.blur = s.wallpaper.blur.min(5);
        s
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Запись через временный файл: при обрыве питания на диске остаётся
/// либо старая версия целиком, либо новая целиком.
pub fn write_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut file = File::create(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

pub struct Store {
    main: PathBuf,
    backup: PathBuf,
    state: PathBuf,
    settings: PathBuf,
    // Держит блокировку, пока браузер работает: второй экземпляр не затрёт сессию.
    _lock: File,
}

impl Store {
    pub fn open(data: &Path) -> io::Result<Self> {
        let dir = data.join("Session");
        fs::create_dir_all(&dir)?;
        let lock = File::create(dir.join("instance.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::new(io::ErrorKind::AddrInUse, "WierBrowser уже запущен"))?;
        Ok(Self {
            main: dir.join("session.json"),
            backup: dir.join("session.backup.json"),
            state: dir.join("shutdown-state"),
            settings: data.join("settings.json"),
            _lock: lock,
        })
    }

    pub fn was_clean(&self) -> bool {
        fs::read_to_string(&self.state).map_or(true, |s| s.trim() == "clean")
    }

    pub fn mark(&self, clean: bool) -> io::Result<()> {
        let mut f = File::create(&self.state)?;
        f.write_all(if clean { b"clean" } else { b"running" })?;
        f.sync_all()
    }

    pub fn load_session(&self) -> Option<SavedSession> {
        [&self.main, &self.backup]
            .into_iter()
            .filter_map(|p| read::<SavedSession>(p))
            .find(|s| !s.tabs.is_empty())
    }

    pub fn save_session(&self, session: &SavedSession) -> io::Result<()> {
        // В резервную копию уходит только читаемый файл: повреждённый её не заменит.
        // Если предыдущей версии нет (первая запись) или main повреждён, а копии
        // ещё нет — кладём текущую сессию: сбой после одной записи не теряет данные.
        match read::<SavedSession>(&self.main) {
            Some(previous) => write_atomic(&self.backup, &previous)?,
            None if read::<SavedSession>(&self.backup).is_none() => {
                write_atomic(&self.backup, session)?
            }
            None => {}
        }
        write_atomic(&self.main, session)
    }

    pub fn load_settings(&self) -> Settings {
        read::<Settings>(&self.settings)
            .unwrap_or_default()
            .clamped()
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        write_atomic(&self.settings, settings)
    }
}

/// Логин и пароль из адреса вида https://user:pass@host на диск не попадают.
pub fn sanitize(url: &Url) -> String {
    let mut clean = url.clone();
    let _ = clean.set_username("");
    let _ = clean.set_password(None);
    clean.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wier-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn session(title: &str) -> SavedSession {
        SavedSession {
            tabs: vec![SavedTab {
                title: title.into(),
                history: vec!["https://servo.org/".into()],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn roundtrip() {
        let d = dir("roundtrip");
        let s = Store::open(&d).unwrap();
        s.save_session(&session("a")).unwrap();
        assert_eq!(s.load_session(), Some(session("a")));
    }

    #[test]
    fn corrupted_main_falls_back_to_backup() {
        let d = dir("corrupt");
        let s = Store::open(&d).unwrap();
        s.save_session(&session("old")).unwrap();
        s.save_session(&session("new")).unwrap();
        fs::write(&s.main, b"{ \"tabs\": [ {").unwrap();
        assert_eq!(s.load_session(), Some(session("old")));
        s.save_session(&session("newer")).unwrap();
        assert_eq!(read::<SavedSession>(&s.backup), Some(session("old")));
    }

    #[test]
    fn clean_marker() {
        let d = dir("marker");
        let s = Store::open(&d).unwrap();
        assert!(s.was_clean());
        s.mark(false).unwrap();
        assert!(!s.was_clean());
        s.mark(true).unwrap();
        assert!(s.was_clean());
    }

    #[test]
    fn second_instance_is_refused() {
        let d = dir("lock");
        let _first = Store::open(&d).unwrap();
        assert!(Store::open(&d).is_err());
    }

    #[test]
    fn credentials_are_stripped() {
        let u = Url::parse("https://ivan:secret@example.com/x").unwrap();
        assert_eq!(sanitize(&u), "https://example.com/x");
    }

    /// Настройки версии 0.1.0 не содержат новых полей: они получают значения по умолчанию.
    #[test]
    fn old_settings_file_gets_defaults() {
        let old = r#"{ "side": "Left", "pinned": false, "left_width": 260.0, "right_width": 220.0, "always_restore": true }"#;
        let parsed: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.side, Side::Left);
        assert!(!parsed.pinned);
        assert!(parsed.always_restore);
        assert_eq!(parsed.theme, ThemeChoice::System);
        assert_eq!(parsed.cache, CacheMode::Mb16);
        assert_eq!(parsed.glass.opacity, 55);
        assert!(!parsed.block.enabled);
    }

    #[test]
    fn new_fields_survive_roundtrip() {
        let mut s = Settings::default();
        s.theme = ThemeChoice::Glass;
        s.block.enabled = true;
        s.block.whitelist = vec!["example.com".into()];
        s.cache = CacheMode::Off;
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn clamped_keeps_ranges() {
        let mut s = Settings::default();
        s.glass.opacity = 200;
        s.glass.blur = 9;
        s.glass.saturation = 10;
        s.left_width = 100.0;
        s.homepage.columns = 50;
        let c = s.clamped();
        assert_eq!(c.glass.opacity, 100);
        assert_eq!(c.glass.blur, 5);
        assert_eq!(c.glass.saturation, 50);
        assert_eq!(c.left_width, 150.0);
        assert_eq!(c.homepage.columns, 10);
    }

    #[test]
    fn cache_sizes() {
        assert_eq!(CacheMode::Off.bytes(), 0);
        assert_eq!(CacheMode::Mb16.bytes(), 16_777_216);
        assert_eq!(CacheMode::Mb64.bytes(), 64 * 1024 * 1024);
    }
}
