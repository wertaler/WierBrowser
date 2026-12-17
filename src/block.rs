//! WierBlock: блокировка рекламы и трекеров на базе adblock-rust.
//!
//! - Синтаксис фильтров uBlock Origin (EasyList/EasyPrivacy читаются напрямую).
//! - Списки обновляются ТОЛЬКО вручную: браузер не выполняет сетевых запросов
//!   сам по себе (приватность, раздел 6 ТЗ).
//! - Перехват запросов — через `WebViewDelegate::load_web_resource` Servo 0.9.0:
//!   заблокированному запросу возвращается пустой ответ 403.
//! - CSS-косметическая фильтрация в этой версии не подключена: у публичного API
//!   Servo нет способа внедрить CSS в страницу без инъекции скриптов.
//!   Ограничение зафиксировано в MASTER_SPEC.md, фиктивная настройка не создаётся.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use adblock::engine::Engine;
use adblock::lists::{FilterFormat, ParseOptions};
use adblock::request::Request as AdblockRequest;
use serde::{Deserialize, Serialize};

use crate::storage::BlockSettings;

pub fn easylist() -> ListMeta {
    ListMeta {
        name: "EasyList".into(),
        url: "https://easylist.to/easylist/easylist.txt".to_string(),
        file: "easylist.txt".to_string(),
        updated: None,
        rules: 0,
    }
}

pub fn easyprivacy() -> ListMeta {
    ListMeta {
        name: "EasyPrivacy".into(),
        url: "https://easylist.to/easylist/easyprivacy.txt".to_string(),
        file: "easyprivacy.txt".to_string(),
        updated: None,
        rules: 0,
    }
}

/// Метаданные одного списка фильтров.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListMeta {
    pub name: String,
    pub url: String,
    /// Имя файла в каталоге Filters/.
    pub file: String,
    /// Время последнего успешного обновления (unix, сек).
    pub updated: Option<u64>,
    /// Число правил (без комментариев) после последней загрузки.
    pub rules: usize,
}

/// Содержимое Filters/lists.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListsFile {
    pub lists: Vec<ListMeta>,
}

impl ListsFile {
    pub fn default_lists() -> Self {
        Self {
            lists: vec![easylist(), easyprivacy()],
        }
    }
}

/// Результат загрузки одного списка.
#[derive(Clone, Debug)]
pub enum UpdateOutcome {
    Updated { name: String, rules: usize },
    Failed { name: String, error: String },
}

pub struct Blocker {
    pub enabled: bool,
    whitelist: Vec<String>,
    custom_filters: Vec<String>,
    engine: Option<Engine>,
    lists_dir: PathBuf,
    pub lists: Vec<ListMeta>,
    blocked: Arc<AtomicU64>,
}

impl Blocker {
    /// Загружает метаданные списков и строит движок из уже скачанных файлов.
    /// Первичная загрузка EasyList/EasyPrivacy выполняется пользователем в настройках.
    pub fn load(lists_dir: &Path, settings: &BlockSettings) -> Self {
        let clamped = settings.clamped();
        let lists: Vec<ListMeta> = read_lists_file(lists_dir)
            .unwrap_or_else(ListsFile::default_lists)
            .lists;
        let mut blocker = Self {
            enabled: clamped.enabled,
            whitelist: clamped.whitelist,
            custom_filters: clamped.custom_filters,
            engine: None,
            lists_dir: lists_dir.to_path_buf(),
            lists,
            blocked: Arc::new(AtomicU64::new(0)),
        };
        blocker.rebuild();
        blocker
    }

    /// Перестраивает движок из файлов списков + пользовательских правил.
    /// Ошибки чтения/разбора отдельных списков не мешают остальным.
    pub fn rebuild(&mut self) {
        let mut set = adblock::FilterSet::new(false);
        let mut any = false;
        for meta in &self.lists {
            let path = self.lists_dir.join(&meta.file);
            if let Ok(text) = fs::read_to_string(&path) {
                set.add_filter_list(
                    text,
                    ParseOptions {
                        format: FilterFormat::Standard,
                        ..ParseOptions::default()
                    },
                );
                any = true;
            }
        }
        if !self.custom_filters.is_empty() {
            set.add_filter_list(
                self.custom_filters.join("\n"),
                ParseOptions {
                    format: FilterFormat::Standard,
                    ..ParseOptions::default()
                },
            );
            any = true;
        }
        self.engine = if any {
            Some(Engine::new_with_filter_set(set))
        } else {
            None
        };
    }

    /// Применяет новые настройки (переключатель, белый список, правила) без пересборки списков.
    pub fn apply_settings(&mut self, settings: &BlockSettings) {
        let clamped = settings.clamped();
        self.enabled = clamped.enabled;
        self.whitelist = clamped.whitelist;
        self.custom_filters = clamped.custom_filters;
        self.rebuild();
    }

    /// Домен в белом списке? Совпадение по суффиксу: example.com покрывает www.example.com.
    pub fn is_whitelisted(&self, url: &str) -> bool {
        let Some(host) = host_of(url) else {
            return false;
        };
        self.whitelist.iter().any(|w| {
            let w = w.trim().trim_start_matches("www.").to_lowercase();
            !w.is_empty() && (host == w || host.ends_with(&format!(".{w}")))
        })
    }

    /// Проверяет запрос. Возвращает `true`, если запрос нужно заблокировать.
    pub fn should_block(&self, url: &str, request_type: &str, method: &str, source: &str) -> bool {
        if !self.enabled {
            return false;
        }
        // Локальные служебные адреса не блокируются никогда.
        let lower = url.to_lowercase();
        if lower.starts_with("about:") || lower.starts_with("data:") || lower.starts_with("file:") {
            return false;
        }
        // Белый список действует и на адрес запроса, и на сайт-источник:
        // «разрешить рекламу на конкретном сайте» пропускает запросы этого сайта.
        if self.is_whitelisted(url) || self.is_whitelisted(source) {
            return false;
        }
        let Some(engine) = &self.engine else {
            return false;
        };
        // Без источника запрос считается сторонним — adblock сам вычислит по source_url.
        let parsed = AdblockRequest::new(url, source, request_type, method);
        match parsed {
            Ok(req) => engine.check_network_request(&req).should_block(),
            Err(_) => false,
        }
    }

    pub fn bump(&self) {
        self.blocked.fetch_add(1, Ordering::Relaxed);
    }

    pub fn blocked_count(&self) -> u64 {
        self.blocked.load(Ordering::Relaxed)
    }

    /// Запускает ручное обновление всех списков в фоновом потоке.
    /// Возвращает канал с результатами; UI опрашивает его без блокировки.
    /// Сетевые запросы выполняются только этим явным действием пользователя.
    pub fn update_lists(&self) -> mpsc::Receiver<UpdateOutcome> {
        let jobs: Vec<(String, String, PathBuf)> = self
            .lists
            .iter()
            .map(|m| (m.name.clone(), m.url.clone(), self.lists_dir.join(&m.file)))
            .collect();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (name, url, path) in jobs {
                match fetch_text(&url) {
                    Ok(text) => {
                        let rules = count_rules(&text);
                        if rules == 0 {
                            let _ = tx.send(UpdateOutcome::Failed {
                                name,
                                error: "список пуст или не распознан".into(),
                            });
                            continue;
                        }
                        if fs::write(&path, text).is_ok() {
                            let _ = tx.send(UpdateOutcome::Updated { name, rules });
                        } else {
                            let _ = tx.send(UpdateOutcome::Failed {
                                name,
                                error: format!("не удалось записать {}", path.display()),
                            });
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(UpdateOutcome::Failed { name, error: e });
                    }
                }
            }
        });
        rx
    }

    /// Сохраняет метаданные списков после обновления.
    pub fn mark_updated(&mut self, name: &str, rules: usize) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .ok();
        for meta in &mut self.lists {
            if meta.name == name {
                meta.updated = now;
                meta.rules = rules;
            }
        }
        let _ = fs::create_dir_all(&self.lists_dir);
        let _ = crate::storage::write_atomic(
            &self.lists_dir.join("lists.json"),
            &ListsFile {
                lists: self.lists.clone(),
            },
        );
    }
}

fn read_lists_file(dir: &Path) -> Option<ListsFile> {
    serde_json::from_slice(&fs::read(dir.join("lists.json")).ok()?).ok()
}

/// Загрузка текста списка. Вызывается только в фоновом потоке обновления.
fn fetch_text(url: &str) -> Result<String, String> {
    let mut response = ureq::get(url).call().map_err(|e| format!("сеть: {e}"))?;
    response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("чтение: {e}"))
}

/// Число правил: строки без комментариев и пустых строк.
pub fn count_rules(text: &str) -> usize {
    text.lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('!') && !t.starts_with('[') && !t.starts_with('#')
        })
        .count()
}

/// Имя хоста из URL без разбора полной грамматики: достаточно для белого списка.
fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if host.is_empty() { None } else { Some(host) }
}

/// Приводит тип ресурса CSP-перехватчика к строке формата uBO (cpt).
/// Имена берутся из Debug-форматирования `Destination`, поэтому словарь
/// не привязан к конкретному варианту enum и не сломается при его расширении.
pub fn request_type_from_destination(destination_debug: &str) -> &'static str {
    let d = destination_debug.to_ascii_lowercase();
    match d.as_str() {
        "document" | "main_frame" | "navigate" => "document",
        "script" => "script",
        "image" | "imageset" => "image",
        "stylesheet" | "style" => "stylesheet",
        "font" => "font",
        "media" | "video" | "audio" => "media",
        "subdocument" | "iframe" | "frame" | "embed" | "object" => "sub_frame",
        "websocket" => "websocket",
        "xmlhttprequest" | "xhr" | "fetch" => "xhr",
        "ping" | "beacon" => "ping",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocker(rules: &[&str], whitelist: &[&str], enabled: bool) -> Blocker {
        let settings = BlockSettings {
            enabled,
            whitelist: whitelist.iter().map(|s| s.to_string()).collect(),
            custom_filters: rules.iter().map(|s| s.to_string()).collect(),
        };
        let dir = std::env::temp_dir().join(format!("wier-block-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Blocker::load(&dir, &settings)
    }

    #[test]
    fn blocks_matching_custom_rule() {
        let b = blocker(&["||ads.example.com^"], &[], true);
        assert!(b.should_block(
            "https://ads.example.com/banner.js",
            "script",
            "GET",
            "https://news.example.com/"
        ));
        assert!(
            b.blocked_count() == 0,
            "счётчик увеличивает только перехватчик"
        );
        b.bump();
        assert_eq!(b.blocked_count(), 1);
    }

    #[test]
    fn allows_unmatched_requests() {
        let b = blocker(&["||ads.example.com^"], &[], true);
        assert!(!b.should_block("https://news.example.com/article", "document", "GET", ""));
    }

    #[test]
    fn disabled_engine_never_blocks() {
        let b = blocker(&["||ads.example.com^"], &[], false);
        assert!(!b.should_block("https://ads.example.com/x.js", "script", "GET", ""));
    }

    #[test]
    fn whitelist_by_suffix() {
        let b = blocker(&["||ads.example.com^"], &["example.com"], true);
        assert!(b.is_whitelisted("https://www.example.com/page"));
        assert!(b.is_whitelisted("https://example.com"));
        assert!(!b.is_whitelisted("https://notexample.com"));
        // Белый список перекрывает даже явные правила.
        assert!(!b.should_block("https://ads.example.com/x.js", "script", "GET", ""));
    }

    #[test]
    fn local_schemes_never_blocked() {
        let b = blocker(&["||localhost^"], &[], true);
        assert!(!b.should_block("about:blank", "other", "GET", ""));
        assert!(!b.should_block("file:///tmp/x", "other", "GET", ""));
        assert!(!b.should_block("data:text/plain,x", "other", "GET", ""));
    }

    #[test]
    fn exception_rules_respected() {
        // uBO: блокировка с исключением @@.
        let b = blocker(
            &["||doubleclick.net^", "@@||ads.doubleclick.net/allowed"],
            &[],
            true,
        );
        assert!(b.should_block(
            "https://ad.doubleclick.net/px",
            "script",
            "GET",
            "https://site.test/"
        ));
        assert!(!b.should_block(
            "https://ads.doubleclick.net/allowed/1",
            "script",
            "GET",
            "https://site.test/"
        ));
    }

    #[test]
    fn without_lists_engine_is_empty() {
        let b = blocker(&[], &[], true);
        assert!(!b.should_block("https://example.com/x", "other", "GET", ""));
    }

    #[test]
    fn destination_mapping() {
        assert_eq!(request_type_from_destination("Script"), "script");
        assert_eq!(request_type_from_destination("Stylesheet"), "stylesheet");
        assert_eq!(request_type_from_destination("Iframe"), "sub_frame");
        assert_eq!(request_type_from_destination("UnknownNewKind"), "other");
    }

    #[test]
    fn rules_counter() {
        let text = "! заголовок\n||a.test^\n\n##.banner\n||b.test^\n[AdBlock Plus 2.0]";
        assert_eq!(count_rules(text), 2);
    }

    #[test]
    fn host_extraction() {
        assert_eq!(
            host_of("https://Ads.Example.com:443/x").as_deref(),
            Some("ads.example.com")
        );
        assert_eq!(
            host_of("http://user:pw@host.test/y").as_deref(),
            Some("host.test")
        );
        assert_eq!(host_of("about:blank"), None);
    }

    #[test]
    fn lists_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("wier-block-lists-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lists.json");
        crate::storage::write_atomic(&file, &ListsFile::default_lists()).unwrap();
        let loaded: ListsFile = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(loaded.lists.len(), 2);
        assert_eq!(loaded.lists[0].name, "EasyList");
    }
}
