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
    let fixture: Option<&[u8]> = match route {
        "/aac.mp4" => Some(include_bytes!("../vendor/wier-mse/fixtures/aac.mp4")),
        "/opus.webm" => Some(include_bytes!("../vendor/wier-mse/fixtures/opus.webm")),
        "/avc.mp4" => Some(include_bytes!("../vendor/wier-mse/fixtures/avc.mp4")),
        "/vp9.webm" => Some(include_bytes!("../vendor/wier-mse/fixtures/vp9.webm")),
        _ => None,
    };
    if let Some(bytes) = fixture {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(bytes);
        return;
    }
    let done = "<!DOCTYPE html><title>t</title><script>fetch('/done')</script>ok";
    let (kind, extra, body): (&str, &str, String) = match route {
        "/mse" => ("text/html", "", include_str!("mse.html").into()),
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
        // IndexedDB: сайты (lichess, YouTube) проверяют `indexedDB`; без него пишут «no indexedDB».
        "/idb" => (
            "text/html",
            "",
            r##"<!DOCTYPE html><title>idb</title><script>
function hit(p){fetch(p)}
if(!window.indexedDB){hit("/idb-fail-missing")}else{
  try{
    var rq=indexedDB.open("wier-test",1);
    rq.onupgradeneeded=function(){rq.result.createObjectStore("s")};
    rq.onerror=function(){hit("/idb-fail-open-error")};
    rq.onsuccess=function(){
      var db=rq.result,tx=db.transaction("s","readwrite");
      tx.objectStore("s").put("значение","k");
      tx.oncomplete=function(){
        var g=db.transaction("s").objectStore("s").get("k");
        g.onsuccess=function(){hit(g.result==="значение"?"/idb-ok":"/idb-fail-value")};
        g.onerror=function(){hit("/idb-fail-get")};
      };
      tx.onerror=function(){hit("/idb-fail-tx")};
    };
    setTimeout(function(){hit("/idb-fail-timeout")},8000);
  }catch(e){hit("/idb-fail-exception-"+encodeURIComponent(String(e.message||e)))}
}
</script>"##
                .into(),
        ),

        // IntersectionObserver: без него скрипты YouTube бросают исключение и список результатов
        // поиска не рисуется (см. STATUS.md). Страница сообщает, есть ли API и приходят ли записи.
        "/io" => (
            "text/html",
            "",
            r#"<!DOCTYPE html><title>io</title><body style="margin:0"><div id=t style="width:100px;height:100px;background:#c00"></div><script>
function hit(p){fetch(p)}
if(typeof window.IntersectionObserver!=="function"){hit("/io-fail-missing")}else{
  try{
    var o=new IntersectionObserver(function(es){hit(es.some(function(e){return e.isIntersecting})?"/io-ok":"/io-fail-not-intersecting");o.disconnect()});
    o.observe(document.getElementById("t"));
    setTimeout(function(){hit("/io-fail-timeout")},8000);
  }catch(e){hit("/io-fail-exception-"+encodeURIComponent(String(e.message||e)))}
}
</script>"#
                .into(),
        ),

        // Inline-SVG с явным xmlns (так пишут YouTube и Google): Servo сериализует его в XML и
        // рисует как картинку; раньше `xmlns` дублировался и разбор падал.
        "/svg" => (
            "text/html",
            "",
            r##"<!DOCTYPE html><title>svg</title><body style="margin:0"><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="64" height="64" viewBox="0 0 64 64"><defs><rect id="r" width="64" height="64" fill="#c00"/></defs><use xlink:href="#r"/></svg><script>setTimeout(function(){fetch("/svg-done")},5000)</script>"##
                .into(),
        ),

        // Настоящий WebGL: контексты 1 и 2, шейдеры, текстуры, resize, пересоздание и кадры
        // для WebRender. Каждый шаг сообщает о результате отдельным обращением /gl-ok-* или /gl-fail-*.
        "/webgl" => (
            "text/html",
            "",
            r#"<!DOCTYPE html><title>webgl</title><body style="margin:0"><canvas id=c width=64 height=64 style="width:300px;height:300px"></canvas><script>
function hit(p){fetch(p)}
function step(name,f){try{hit(f()?'/gl-ok-'+name:'/gl-fail-'+name)}catch(e){hit('/gl-fail-'+name+'-exception-'+encodeURIComponent(String(e.message||e)))}}
function prog(gl,vs,fs,v2){
  var p=gl.createProgram();
  [[gl.VERTEX_SHADER,vs],[gl.FRAGMENT_SHADER,fs]].forEach(function(s){var h=gl.createShader(s[0]);gl.shaderSource(h,s[1]);gl.compileShader(h);if(!gl.getShaderParameter(h,gl.COMPILE_STATUS))throw new Error(gl.getShaderInfoLog(h));gl.attachShader(p,h)});
  gl.linkProgram(p);if(!gl.getProgramParameter(p,gl.LINK_STATUS))throw new Error('link');return p}
function quad(gl,p){var b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,1,1]),gl.STATIC_DRAW);var l=gl.getAttribLocation(p,'a');gl.enableVertexAttribArray(l);gl.vertexAttribPointer(l,2,gl.FLOAT,false,0,0)}
function px(gl,x,y){var o=new Uint8Array(4);gl.readPixels(x,y,1,1,gl.RGBA,gl.UNSIGNED_BYTE,o);return o}
var VS='attribute vec2 a;varying vec2 t;void main(){t=a*0.5+0.5;gl_Position=vec4(a,0.,1.);}';
var c=document.getElementById('c'),gl=c.getContext('webgl');
step('context1',function(){return !!gl});
step('clear',function(){gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);var o=px(gl,1,1);return o[0]==255&&o[1]==0&&o[2]==0});
step('draw',function(){var p=prog(gl,VS,'precision mediump float;varying vec2 t;void main(){gl_FragColor=vec4(0.,1.,0.,1.);}');gl.useProgram(p);quad(gl,p);gl.drawArrays(gl.TRIANGLE_STRIP,0,4);var o=px(gl,32,32);return o[1]==255&&o[0]==0});
step('texture',function(){var p=prog(gl,VS,'precision mediump float;varying vec2 t;uniform sampler2D s;void main(){gl_FragColor=texture2D(s,t);}');gl.useProgram(p);quad(gl,p);
  var tex=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,tex);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
  gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array([0,0,255,255]));gl.drawArrays(gl.TRIANGLE_STRIP,0,4);var a=px(gl,10,10);
  gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array([255,255,0,255]));gl.drawArrays(gl.TRIANGLE_STRIP,0,4);var b=px(gl,10,10);
  return a[2]==255&&a[0]==0&&b[0]==255&&b[1]==255});
step('resize',function(){c.width=128;c.height=96;gl.viewport(0,0,128,96);gl.clearColor(0,0,1,1);gl.clear(gl.COLOR_BUFFER_BIT);var o=px(gl,100,90);return o[2]==255&&gl.drawingBufferWidth==128});
step('webgl2',function(){var c2=document.createElement('canvas');c2.width=c2.height=16;var g=c2.getContext('webgl2');if(!g){hit('/gl-skip-webgl2');return true}
  g.clearColor(0,1,1,1);g.clear(g.COLOR_BUFFER_BIT);var o=px(g,1,1);return o[1]==255&&o[2]==255});
step('recreate',function(){for(var i=0;i<6;i++){var d=document.createElement('canvas');d.width=d.height=32;var g=d.getContext('webgl');g.clearColor(1,1,1,1);g.clear(g.COLOR_BUFFER_BIT);var x=g.getExtension('WEBGL_lose_context');if(x)x.loseContext()}return true});
var n=0;(function frame(){gl.clearColor((n%10)/10,0.2,0.4,1);gl.clear(gl.COLOR_BUFFER_BIT);if(++n<40)requestAnimationFrame(frame);else{hit('/gl-frames');setTimeout(function(){hit('/gl-done');hit('/alive')},500)}})();
</script>"#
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_wierbrowser"));
        if let Some(exe) = std::env::var_os("WIER_TEST_PACKAGED_EXE") {
            command = Command::new(exe);
            // The portable bundle must load its own copies of GStreamer and ANGLE.
            if let Ok(root) = std::env::var("SystemRoot") {
                command.env("PATH", format!(r"{root}\System32;{root}"));
            }
            command.env_remove("GST_PLUGIN_SYSTEM_PATH_1_0");
            command.env("GST_REGISTRY", data.join("gst-registry.bin"));
        }
        let child = command
            .arg(url)
            .env("WIER_DATA_DIR", data)
            .env("WIER_CHILD", "1")
            .env("RUST_LOG", "warn")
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

/// Настоящий WebGL в настоящем WierBrowser: контексты, шейдеры, текстуры, resize, пересоздание,
/// кадры. Браузер не должен упасть, и каждый шаг страницы должен сообщить об успехе.
#[test]
#[ignore = "нужен графический сеанс"]
fn webgl_pipeline_works_and_does_not_crash() {
    let (site, data) = (Site::start(), data_dir("webgl"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/webgl"));
    site.wait_for(&mut browser, mark, "/gl-done", 120);
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        browser.alive(),
        "браузер упал во время WebGL\n{}",
        browser.report()
    );
    let hits = site.hits_since(mark);
    let failed: Vec<_> = hits.iter().filter(|p| p.starts_with("/gl-fail-")).collect();
    assert!(
        failed.is_empty(),
        "шаги WebGL не прошли: {failed:?}; все обращения: {hits:?}"
    );
    for step in [
        "context1", "clear", "draw", "texture", "resize", "webgl2", "recreate",
    ] {
        assert!(
            hits.iter().any(|p| *p == format!("/gl-ok-{step}")),
            "нет успешного шага {step}; обращения: {hits:?}"
        );
    }
    assert!(
        hits.iter().any(|p| p == "/gl-frames"),
        "кадры не дошли до конца: {hits:?}"
    );
}

/// Скрипты YouTube проверяют `window.IntersectionObserver` и без него бросают исключение
/// (`throw new TypeError("ki")`), после чего результаты поиска не отображаются.
#[test]
#[ignore = "нужен графический сеанс"]
fn intersection_observer_is_available_and_reports_visible_element() {
    let (site, data) = (Site::start(), data_dir("io"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/io"));
    std::thread::sleep(Duration::from_secs(12));
    let hits = site.hits_since(mark);
    assert!(
        hits.iter().any(|p| p == "/io-ok"),
        "IntersectionObserver не сработал: {hits:?}\n{}",
        browser.report()
    );
}

/// Inline-SVG с явными `xmlns`/`xmlns:xlink` должен разбираться как картинка без ошибок
/// (раньше: «the default namespace ... is already defined», значки и логотипы не рисовались).
#[test]
#[ignore = "нужен графический сеанс"]
fn inline_svg_with_explicit_xmlns_parses() {
    let (site, data) = (Site::start(), data_dir("svg"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/svg"));
    site.wait_for(&mut browser, mark, "/svg-done", 60);
    std::thread::sleep(Duration::from_secs(1));
    // Читаем журналы целиком: `report()` показывает только хвост, а ошибка разбора пишется один раз.
    let all: String = [
        "browser-stderr.txt",
        "browser-stdout.txt",
        "Logs/wierbrowser.log",
    ]
    .iter()
    .map(|f| std::fs::read_to_string(data.join(f)).unwrap_or_default())
    .collect::<Vec<_>>()
    .join("\n");
    assert!(
        !all.contains("Error when parsing SVG"),
        "ошибка разбора SVG:\n{}",
        browser.report()
    );
}

#[test]
#[ignore]
fn mse_decodes_and_removes_real_fragments() {
    let site = Site::start();
    let mut browser = Browser::start(&data_dir("mse"), &site.url("/mse"));
    site.wait_for(&mut browser, 0, "/mse-ok", 90);
}

/// IndexedDB должен быть доступен и сохранять данные (сайты пишут «no indexedDB» без него).
#[test]
#[ignore = "нужен графический сеанс"]
fn indexeddb_stores_and_reads_a_value() {
    let (site, data) = (Site::start(), data_dir("idb"));
    let mark = site.mark();
    let mut browser = Browser::start(&data, &site.url("/idb"));
    std::thread::sleep(Duration::from_secs(12));
    let hits = site.hits_since(mark);
    assert!(
        hits.iter().any(|p| p == "/idb-ok"),
        "IndexedDB не работает: {hits:?}\n{}",
        browser.report()
    );
    drop(browser);
}
