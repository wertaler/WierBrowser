//! Журнал ошибок: `<данные>/Logs/wierbrowser.log`
//! (в Windows это `%LOCALAPPDATA%\WierBrowser\Logs\wierbrowser.log`).
//!
//! Браузер запускается как дочерний процесс маленького наблюдателя. Наблюдатель направляет
//! stderr браузера в файл и записывает код завершения, поэтому в журнал попадают и паники
//! Rust, и падения, которые из самого процесса записать нельзя (access violation и т. п.).
//! Адреса посещённых страниц браузер сам в журнал не пишет. Журнал никуда не отправляется.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const CHILD_ENV: &str = "WIER_CHILD";
const MAX_SIZE: u64 = 2 * 1024 * 1024;

pub fn is_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

pub fn file() -> std::io::Result<PathBuf> {
    Ok(crate::paths::data_dir()?
        .join("Logs")
        .join("wierbrowser.log"))
}

fn open() -> std::io::Result<File> {
    let path = file()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_SIZE) {
        let _ = fs::rename(&path, path.with_extension("old.log"));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// UTC в виде `2026-12-17 15:31:00`, без сторонних библиотек.
fn timestamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let z = days as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Время для имён файлов: `2026-12-17_15-31-00`.
pub fn file_stamp() -> String {
    now().replace(' ', "_").replace(':', "-")
}

fn now() -> String {
    timestamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
}

/// Запускает браузер дочерним процессом и ждёт его.
pub fn supervise() -> std::io::Result<ExitCode> {
    let mut log = open()?;
    writeln!(
        log,
        "\n==== {} UTC  запуск WierBrowser {} (commit {}, built {}, {} {})",
        now(),
        env!("CARGO_PKG_VERSION"),
        env!("WIER_GIT_SHA"),
        env!("WIER_BUILD_DATE"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(CHILD_ENV, "1")
        .env("RUST_BACKTRACE", "1")
        // Предупреждения и ошибки Servo (сеть, скрипты, TLS) попадают в журнал; пользователь может
        // задать RUST_LOG сам, например `info`.
        .env(
            "RUST_LOG",
            std::env::var_os("RUST_LOG").unwrap_or_else(|| "warn".into()),
        )
        .stderr(Stdio::piped())
        .spawn()?;
    // Всё, что браузер пишет в stderr, проходит через редактор: в журнал не попадают
    // значения секретных параметров адресов и логины с паролями из адресов.
    if let Some(stderr) = child.stderr.take() {
        let mut reader = std::io::BufReader::new(stderr);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            let _ = log.write_all(redact(text.trim_end_matches(['\r', '\n'])).as_bytes());
            let _ = log.write_all(b"\n");
            line.clear();
        }
    }
    let status = child.wait()?;
    if status.success() {
        writeln!(log, "---- {} UTC  обычное завершение", now())?;
        return Ok(ExitCode::SUCCESS);
    }
    // На Windows код вида 0xc0000005 называет причину, на Unix здесь будет номер сигнала.
    match status.code() {
        Some(code) => writeln!(
            log,
            "!!!! {} UTC  АВАРИЙНОЕ ЗАВЕРШЕНИЕ, код {code} (0x{:08x})",
            now(),
            code as u32
        )?,
        None => writeln!(log, "!!!! {} UTC  АВАРИЙНОЕ ЗАВЕРШЕНИЕ, {status}", now())?,
    }
    Ok(ExitCode::FAILURE)
}

/// Убирает из строки журнала то, что нельзя хранить: пароль в адресе (`user:pass@host`), весь
/// фрагмент `#...` (в нём приходят токены OAuth) и значения параметров, похожих на секреты
/// (`token`, `key`, `password`, `code`, `session`, `sig` ...). Остальное содержимое адреса
/// остаётся, чтобы журнал можно было разбирать. Правило намеренно жадное: лучше скрыть лишнее.
pub fn redact(line: &str) -> String {
    const SECRET: [&str; 20] = [
        "token",
        "key",
        "secret",
        "pass",
        "pwd",
        "pw",
        "auth",
        "sig",
        "code",
        "session",
        "sid",
        "cookie",
        "credential",
        "bearer",
        "jwt",
        "csrf",
        "xsrf",
        "nonce",
        "otp",
        "ticket",
    ];
    const SECRET_MORE: [&str; 2] = ["assertion", "state"];
    let is_secret = |name: &str| {
        let name = name.to_ascii_lowercase();
        SECRET
            .iter()
            .chain(SECRET_MORE.iter())
            .any(|s| name.contains(s))
    };
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        // Адрес заканчивается пробелом или кавычкой. Скобка не считается концом: пароль может её содержать.
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(tail.len());
        let (url, after) = tail.split_at(end);
        let authority_end = url.find(['/', '?', '#']).unwrap_or(url.len());
        let authority = &url[..authority_end];
        out.push_str(
            authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host),
        );
        let remainder = &url[authority_end..];
        let (before_fragment, has_fragment) = match remainder.split_once('#') {
            Some((a, _)) => (a, true),
            None => (remainder, false),
        };
        match before_fragment.split_once('?') {
            Some((path, query)) => {
                out.push_str(path);
                out.push('?');
                let mut token = String::new();
                let flush = |token: &mut String, out: &mut String| {
                    match token.split_once('=') {
                        Some((name, _)) if is_secret(name) => {
                            out.push_str(name);
                            out.push_str("=<скрыто>");
                        }
                        _ => out.push_str(token),
                    }
                    token.clear();
                };
                for c in query.chars() {
                    if c == '&' || c == ';' {
                        flush(&mut token, &mut out);
                        out.push(c);
                    } else {
                        token.push(c);
                    }
                }
                flush(&mut token, &mut out);
            }
            None => out.push_str(before_fragment),
        }
        if has_fragment {
            out.push_str("#<скрыто>");
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Паники любого потока: сообщение и стек пишутся в stderr (то есть в журнал), после чего
/// паника передаётся в log — так Servo узнаёт, какая вкладка упала, и сообщает нам.
/// Вызывать после `Servo::setup_logging`.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("---- {} UTC  паника:", now());
        default(info);
        log::error!("{info}");
    }));
}

#[cfg(test)]
mod tests {
    #[test]
    fn redaction_gaps_found_in_review() {
        let r = super::redact;
        assert_eq!(
            r("https://app.test/cb#access_token=SECRET1&state=x"),
            "https://app.test/cb#<скрыто>"
        );
        assert!(!r("https://u:pa)ss@h.test/").contains("pa)ss"));
        assert_eq!(
            r("https://a.test/?a=1;token=SECRET3"),
            "https://a.test/?a=1;token=<скрыто>"
        );
        assert!(!r("https://a.test/?csrf=SECRET4").contains("SECRET4"));
        assert_eq!(r("https://ü.test/ä?q=é"), "https://ü.test/ä?q=é");
    }

    #[test]
    fn redaction() {
        assert_eq!(
            super::redact("GET https://ivan:pw@x.test/a?token=SECRET123&q=cats#frag done"),
            "GET https://x.test/a?token=<скрыто>&q=cats#<скрыто> done"
        );
        assert_eq!(super::redact("no url here"), "no url here");
        assert_eq!(
            super::redact("two http://a.test/?api_key=1 and http://b.test/?x=2"),
            "two http://a.test/?api_key=<скрыто> and http://b.test/?x=2"
        );
        assert!(!super::redact("https://h.test/?password=hunter2").contains("hunter2"));
    }

    #[test]
    fn timestamps() {
        assert_eq!(super::timestamp(0), "1970-01-01 00:00:00");
        assert_eq!(super::timestamp(1_709_210_096), "2024-02-29 12:34:56");
    }
}
