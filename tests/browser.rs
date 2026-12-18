//! Проверки на настоящем браузере. Нужен графический сеанс (на Linux — `xvfb-run`), поэтому
//! тесты помечены `#[ignore]` и запускаются командой `cargo test --test browser -- --ignored`.
//!
//! Браузер запускается как обычный процесс с адресом в командной строке, локальный
//! HTTP-сервер видит запросы, а «авария» — это принудительное завершение процесса.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Hit {
    path: String,
    cookie: String,
}

struct Site {
    port: u16,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Site {
    fn start() -> Site {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let log = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || serve(stream, &log));
            }
        });
        Site { port, hits }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn mark(&self) -> usize {
        self.hits.lock().unwrap().len()
    }

    fn hits_since(&self, mark: usize) -> Vec<String> {
        self.hits.lock().unwrap()[mark..]
            .iter()
            .map(|h| h.path.clone())
            .collect()
    }

    /// Ждёт запрос `path`, пришедший после метки `mark`. Если браузер завершился раньше, чем
    /// пришёл запрос, ожидание прекращается сразу, а в сообщении об ошибке есть код
    /// завершения, stderr браузера и его журнал.
    fn wait_for(&self, browser: &mut Browser, mark: usize, path: &str, seconds: u64) -> Hit {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            if let Some(hit) = self.hits.lock().unwrap()[mark..]
                .iter()
                .find(|h| h.path == path)
            {
                return hit.clone();
            }
            let exited = browser.child.try_wait().unwrap();
            if exited.is_some() || Instant::now() >= end {
                let why = match exited {
                    Some(status) => format!("браузер завершился сам: {status}"),
                    None => format!("прошло {seconds} с, браузер ещё работает"),
                };
                let seen = self.hits.lock().unwrap()[mark..].to_vec();
                let report = browser.report();
                panic!("сайт не получил запрос {path}: {why}\nзапросы сайта: {seen:?}\n{report}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn serve(mut stream: std::net::TcpStream, log: &Mutex<Vec<Hit>>) {
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
    let cookie = request
        .lines()
        .find_map(|l| {
            l.strip_prefix("Cookie: ")
                .or_else(|| l.strip_prefix("cookie: "))
        })
        .unwrap_or("")
        .to_string();
    let route = path.split('?').next().unwrap_or("/");
    log.lock().unwrap().push(Hit {
        path: route.to_string(),
        cookie,
    });
    let done = "<!DOCTYPE html><title>t</title><script>fetch('/done')</script>ok";
    let (kind, extra, body): (&str, &str, String) = match route {
        "/login" => (
            "text/html",
            "Set-Cookie: login=1; Max-Age=3600; HttpOnly; Path=/\r\nSet-Cookie: temp=1; Path=/\r\n",
            done.into(),
        ),
        "/logout" => (
            "text/html",
            "Set-Cookie: login=; Max-Age=0; Path=/\r\n",
            done.into(),
        ),
        "/echo" => ("text/html", "", done.into()),
        // Страница меняет href у <link>, пока грузится @import старого файла (исходная причина краша).
        "/swap" => (
            "text/html",
            "",
            "<!DOCTYPE html><title>swap</title><script>\
             setTimeout(function(){document.getElementById('l').href='/b.css'},2000);\
             setTimeout(function(){fetch('/alive')},6500);</script>\
             <link id=l rel=stylesheet href=/a.css><p>hello"
                .into(),
        ),
        // Несколько смен href подряд, пока грузятся параллельные @import (один из них ломаный).
        // Итог: действует только последний файл, и страница сообщает об этом.
        "/swap2" => (
            "text/html",
            "",
            "<!DOCTYPE html><title>swap2</title><script>\
             var l=function(){return document.getElementById('l')};\
             setTimeout(function(){l().href='/c.css'},1000);\
             setTimeout(function(){l().href='/a.css'},1600);\
             setTimeout(function(){l().href='/b.css'},2200);\
             setTimeout(function(){var c=getComputedStyle(document.getElementById('p')).color;\
               fetch(c==='rgb(255, 0, 0)'?'/style-red':'/style-wrong');fetch('/alive')},9000);</script>\
             <link id=l rel=stylesheet href=/a.css><p id=p>hello"
                .into(),
        ),
        "/c.css" => (
            "text/css",
            "",
            "@import url(/slow.css);@import url(/slow2.css);@import url(/missing.css);p{color:green}".into(),
        ),
        "/slow2.css" => {
            std::thread::sleep(Duration::from_secs(3));
            ("text/css", "", "p{color:blue}".into())
        }
        "/a.css" => ("text/css", "", "@import url(/slow.css);".into()),
        "/slow.css" => {
            std::thread::sleep(Duration::from_secs(4));
            ("text/css", "", "p{color:blue}".into())
        }
        "/b.css" => ("text/css", "", "p{color:red}".into()),
        _ => ("text/plain", "", String::new()),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

struct Browser {
    child: Child,
    data: PathBuf,
}

impl Browser {
    /// Запускает сам браузер, минуя наблюдателя журнала, чтобы убийство процесса было настоящей аварией.
    fn start(data: &Path, url: &str) -> Browser {
        let child = Command::new(env!("CARGO_BIN_EXE_wierbrowser"))
            .arg(url)
            .env("WIER_DATA_DIR", data)
            .env("WIER_CHILD", "1")
            .env("RUST_BACKTRACE", "1")
            .stdout(Stdio::from(
                std::fs::File::create(data.join("browser-stdout.txt")).unwrap(),
            ))
            .stderr(Stdio::from(
                std::fs::File::create(data.join("browser-stderr.txt")).unwrap(),
            ))
            .spawn()
            .expect("браузер не запустился");
        Browser {
            child,
            data: data.to_path_buf(),
        }
    }

    fn crash(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// stdout, stderr и журнал браузера для сообщения об ошибке теста.
    fn report(&mut self) -> String {
        let tail = |p: PathBuf| {
            let text = std::fs::read_to_string(&p).unwrap_or_else(|e| format!("(нет файла: {e})"));
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(60)..].join("\n")
        };
        format!(
            "---- stdout браузера:\n{}\n---- stderr браузера:\n{}\n---- Logs/wierbrowser.log:\n{}",
            tail(self.data.join("browser-stdout.txt")),
            tail(self.data.join("browser-stderr.txt")),
            tail(self.data.join("Logs").join("wierbrowser.log")),
        )
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wier-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Открывает `path`, ждёт, пока страница сообщит `/done` (значит, ответ сайта уже обработан),
/// и немедленно «роняет» браузер. Возвращает cookie, которые браузер отправил при запросе.
fn visit_and_crash(site: &Site, data: &Path, path: &str) -> String {
    let mark = site.mark();
    let mut browser = Browser::start(data, &site.url(path));
    let first = site.wait_for(&mut browser, mark, path, 90);
    site.wait_for(&mut browser, mark, "/done", 30);
    browser.crash();
    first.cookie
}

#[test]
#[ignore = "нужен графический сеанс"]
fn login_survives_crash() {
    let (site, data) = (Site::start(), data_dir("login"));
    visit_and_crash(&site, &data, "/login");
    let sent = visit_and_crash(&site, &data, "/echo");
    assert!(
        sent.contains("login=1"),
        "вход потерян после аварии, cookie: {sent:?}"
    );
}

#[test]
#[ignore = "нужен графический сеанс"]
fn logout_survives_crash() {
    let (site, data) = (Site::start(), data_dir("logout"));
    visit_and_crash(&site, &data, "/login");
    let before = visit_and_crash(&site, &data, "/echo");
    assert!(
        before.contains("login=1"),
        "перед выходом вход должен быть сохранён: {before:?}"
    );
    visit_and_crash(&site, &data, "/logout");
    let sent = visit_and_crash(&site, &data, "/echo");
    assert!(
        !sent.contains("login=1"),
        "выход отменился после аварии, cookie: {sent:?}"
    );
}

#[test]
#[ignore = "нужен графический сеанс"]
fn fresh_start_drops_session_cookies_only() {
    let (site, data) = (Site::start(), data_dir("session-cookies"));
    visit_and_crash(&site, &data, "/login");
    // Без файла сессии запуск считается «начать заново».
    let _ = std::fs::remove_dir_all(data.join("Session"));
    let sent = visit_and_crash(&site, &data, "/echo");
    assert!(
        sent.contains("login=1"),
        "постоянный cookie должен остаться: {sent:?}"
    );
    assert!(
        !sent.contains("temp=1"),
        "временный cookie должен быть удалён: {sent:?}"
    );
}

#[test]
#[ignore = "нужен графический сеанс"]
fn css_import_race_does_not_kill_the_page() {
    let (site, data) = (Site::start(), data_dir("css"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/swap"));
    // До исправления скрипт страницы умирал, и /alive не приходил никогда.
    site.wait_for(&mut browser, mark, "/alive", 90);
    assert!(browser.alive());
}

#[test]
#[ignore = "нужен графический сеанс"]
fn old_profile_is_migrated_without_plaintext_passwords() {
    let site = Site::start();
    let data = data_dir("migrate");
    let old = data.join("Profile");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(
        old.join("cookie_jar.json"),
        r#"{"version":1,"cookies_map":{},"max_per_host":150}"#,
    )
    .unwrap();
    std::fs::write(
        old.join("auth_cache.json"),
        r#"{"version":1,"entries":{"h":{"user_name":"u","password":"hunter2"}}}"#,
    )
    .unwrap();
    visit_and_crash(&site, &data, "/echo");
    assert!(data.join("Profile/ServoData/.wier-migrated").exists());
    assert!(
        !old.join("cookie_jar.json").exists(),
        "старый файл должен быть удалён после проверки"
    );
    assert_eq!(
        std::fs::read_dir(data.join("Backups")).unwrap().count(),
        1,
        "нет резервной копии"
    );
    assert!(
        !tree_contains(&data, b"hunter2"),
        "пароль остался на диске открытым текстом"
    );
}

#[test]
#[ignore = "нужен графический сеанс"]
fn session_file_is_protected() {
    let (site, data) = (Site::start(), data_dir("session"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/echo?token=SECRET123"));
    site.wait_for(&mut browser, mark, "/done", 90);
    let file = data.join("Session/session.json");
    let end = Instant::now() + Duration::from_secs(20);
    while !file.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    browser.crash();
    let bytes = std::fs::read(&file).expect("сессия не сохранилась");
    #[cfg(windows)]
    {
        assert!(bytes.starts_with(b"WIERENC1"));
        assert!(
            !bytes.windows(9).any(|w| w == b"SECRET123"),
            "токен лежит в сессии открытым текстом"
        );
    }
    #[cfg(not(windows))]
    {
        // На Linux защиты нет (платформа только для разработки): проверяем лишь формат файла.
        assert!(bytes.starts_with(b"WIERPLN1"));
    }
}

fn tree_contains(dir: &Path, needle: &[u8]) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            tree_contains(&p, needle)
        } else {
            std::fs::read(&p).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle))
        }
    })
}

#[test]
#[ignore = "нужен графический сеанс"]
fn css_several_href_changes_with_parallel_imports() {
    let (site, data) = (Site::start(), data_dir("css2"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/swap2"));
    site.wait_for(&mut browser, mark, "/alive", 90);
    assert!(browser.alive());
    // Страница не умерла, и применился именно последний href, а не запоздавший @import.
    assert!(
        site.hits_since(mark)
            .iter()
            .any(|path| path == "/style-red"),
        "после смен href должен действовать последний файл; обращения: {:?}",
        site.hits_since(mark)
    );
}
