//! WierSession и настройки: атомарная запись JSON, резервная копия, метка чистого завершения.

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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub side: Side,
    pub pinned: bool,
    pub left_width: f32,
    pub right_width: f32,
    pub always_restore: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            side: Side::Top,
            pinned: true,
            left_width: 220.0,
            right_width: 220.0,
            always_restore: false,
        }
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

/// Результат чтения защищённого файла. Каждый вид отказа различим и пишется в журнал
/// (без содержимого файла); молча терять данные нельзя.
#[derive(Debug)]
pub enum Sealed<T> {
    Missing,
    /// Прочитано; `legacy_plain` — файл был открытым JSON 0.1.0 и должен быть перезаписан защищённым.
    Ok {
        value: T,
        legacy_plain: bool,
    },
    Io(io::Error),
    Protection(crate::secret::OpenError),
    /// Расшифровано (или открытый файл), но JSON не разобрался.
    BadJson(String),
}

impl<T> Sealed<T> {
    fn value(self) -> Option<T> {
        match self {
            Self::Ok { value, .. } => Some(value),
            _ => None,
        }
    }
}

/// Файл сессии содержит адреса целиком, поэтому хранится в защищённом виде (см. `secret`).
fn read_sealed<T: DeserializeOwned>(path: &Path) -> Sealed<T> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Sealed::Missing,
        Err(error) => return Sealed::Io(error),
    };
    let opened = match crate::secret::open(&raw) {
        Ok(opened) => opened,
        Err(error) => return Sealed::Protection(error),
    };
    match serde_json::from_slice(&opened.data) {
        Ok(value) => Sealed::Ok {
            value,
            legacy_plain: opened.legacy_plain,
        },
        Err(error) => Sealed::BadJson(error.to_string()),
    }
}

fn report<T>(path: &Path, outcome: &Sealed<T>) {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    match outcome {
        Sealed::Missing => {}
        Sealed::Ok {
            legacy_plain: true, ..
        } => log::warn!("{name}: открытый файл версии 0.1.0, будет перезаписан защищённым"),
        Sealed::Ok { .. } => {}
        Sealed::Io(error) => log::error!("{name}: не удалось прочитать: {error}"),
        Sealed::Protection(error) => log::error!("{name}: {error}"),
        Sealed::BadJson(error) => log::error!("{name}: содержимое повреждено: {error}"),
    }
}

fn write_sealed<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let result = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(&crate::secret::seal(&serde_json::to_vec(value)?)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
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
        let mut found = None;
        for path in [&self.main, &self.backup] {
            let outcome = read_sealed::<SavedSession>(path);
            report(path, &outcome);
            let legacy = matches!(
                outcome,
                Sealed::Ok {
                    legacy_plain: true,
                    ..
                }
            );
            if let Some(session) = outcome.value().filter(|s| !s.tabs.is_empty()) {
                if legacy {
                    // Открытый файл заменяем защищённым сразу, а не «при следующем сохранении».
                    if let Err(error) = write_sealed(path, &session) {
                        log::error!("не удалось защитить старый файл сессии: {error}");
                    }
                }
                if found.is_none() {
                    found = Some(session);
                }
            }
        }
        found
    }

    pub fn save_session(&self, session: &SavedSession) -> io::Result<()> {
        // В резервную копию уходит только читаемый файл: повреждённый её не заменит.
        let previous = read_sealed::<SavedSession>(&self.main);
        report(&self.main, &previous);
        if let Some(previous) = previous.value() {
            write_sealed(&self.backup, &previous)?;
        }
        write_sealed(&self.main, session)
    }

    pub fn load_settings(&self) -> Settings {
        read(&self.settings).unwrap_or_default()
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
        assert_eq!(
            read_sealed::<SavedSession>(&s.backup).value(),
            Some(session("old"))
        );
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

    #[test]
    fn failure_kinds_are_distinguished() {
        let d = dir("kinds");
        let s = Store::open(&d).unwrap();
        assert!(matches!(
            read_sealed::<SavedSession>(&s.main),
            Sealed::Missing
        ));
        fs::write(&s.main, b"{ broken").unwrap();
        assert!(matches!(
            read_sealed::<SavedSession>(&s.main),
            Sealed::BadJson(_)
        ));
        let mut foreign = if cfg!(windows) {
            b"WIERPLN1"
        } else {
            b"WIERENC1"
        }
        .to_vec();
        foreign.extend(b"zz");
        fs::write(&s.main, &foreign).unwrap();
        assert!(matches!(
            read_sealed::<SavedSession>(&s.main),
            Sealed::Protection(crate::secret::OpenError::ForeignPlatform)
        ));
        fs::write(
            &s.main,
            if cfg!(windows) {
                b"WIERENC1"
            } else {
                b"WIERPLN1"
            },
        )
        .unwrap();
        assert!(matches!(
            read_sealed::<SavedSession>(&s.main),
            Sealed::Protection(crate::secret::OpenError::Truncated)
        ));
        fs::remove_file(&s.main).unwrap();
        fs::create_dir(&s.main).unwrap();
        assert!(matches!(
            read_sealed::<SavedSession>(&s.main),
            Sealed::Io(_)
        ));
    }

    #[test]
    fn legacy_plain_files_are_protected_on_load_including_backup() {
        let d = dir("legacy");
        let s = Store::open(&d).unwrap();
        let json = serde_json::to_vec(&session("legacy-token-abc")).unwrap();
        fs::write(&s.main, &json).unwrap();
        fs::write(&s.backup, &json).unwrap();
        assert_eq!(s.load_session(), Some(session("legacy-token-abc")));
        for path in [&s.main, &s.backup] {
            let raw = fs::read(path).unwrap();
            assert!(raw.starts_with(b"WIERENC1") || raw.starts_with(b"WIERPLN1"));
            assert!(matches!(
                read_sealed::<SavedSession>(path),
                Sealed::Ok {
                    legacy_plain: false,
                    ..
                }
            ));
        }
    }

    #[test]
    fn undecryptable_main_does_not_destroy_backup() {
        let d = dir("undecryptable");
        let s = Store::open(&d).unwrap();
        s.save_session(&session("good")).unwrap();
        s.save_session(&session("good2")).unwrap();
        let mut foreign = if cfg!(windows) {
            b"WIERPLN1"
        } else {
            b"WIERENC1"
        }
        .to_vec();
        foreign.extend(b"zz");
        fs::write(&s.main, &foreign).unwrap();
        assert_eq!(s.load_session(), Some(session("good")));
        s.save_session(&session("after")).unwrap();
        assert_eq!(
            read_sealed::<SavedSession>(&s.backup).value(),
            Some(session("good"))
        );
    }
}
