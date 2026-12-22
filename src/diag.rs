//! Диагностика страницы по Ctrl+Shift+F12.
//!
//! Нужна, чтобы по реальному поведению сайта (например, окно «Отписаться» на YouTube не
//! показывается, а экран затемняется) понять, чего не хватает движку, не гадая вслепую.
//! В файл попадают только структура и размеры: теги, id, классы, прямоугольники, вычисленные
//! стили и наличие API. Текст страницы, значения полей и адрес целиком (только хост) не
//! сохраняются. Скрипт выполняется внутри страницы как отладочная проба, интерфейс браузера
//! он не затрагивает.

use std::fs;
use std::path::PathBuf;

use servo::{JSValue, JavaScriptEvaluationError};

/// Скрипт возвращает строку JSON.
pub const PAGE_DUMP_SCRIPT: &str = r##"
(function () {
  var out = { host: location.host, viewport: [innerWidth, innerHeight], dpr: devicePixelRatio };
  function safe(f, d) { try { return f(); } catch (e) { return d === undefined ? 'ERR:' + e.name : d; } }
  function r(e) {
    var b = e.getBoundingClientRect();
    return [Math.round(b.left), Math.round(b.top), Math.round(b.width), Math.round(b.height)];
  }
  function desc(e) {
    var cs = getComputedStyle(e);
    return {
      tag: e.localName,
      id: (e.id || '').slice(0, 60),
      cls: String(e.getAttribute('class') || '').slice(0, 120),
      rect: r(e),
      pos: cs.position, disp: cs.display, vis: cs.visibility, op: cs.opacity,
      z: cs.zIndex, tr: cs.transform === 'none' ? '' : cs.transform.slice(0, 60),
      ov: cs.overflowX + '/' + cs.overflowY,
      open: e.hasAttribute('open'), hidden: e.hasAttribute('hidden'),
      ariaHidden: e.getAttribute('aria-hidden'), role: e.getAttribute('role'),
      parent: e.parentElement ? e.parentElement.localName : ''
    };
  }
  var all = document.querySelectorAll('*');
  out.elements = all.length;

  // Всплывающие слои: фиксированное позиционирование, диалоги, оверлеи.
  var layers = [], re = /dialog|popup|overlay|backdrop|toast|modal|menu|dropdown|snackbar/i;
  for (var i = 0; i < all.length && layers.length < 80; i++) {
    var e = all[i], cs = getComputedStyle(e), b = e.getBoundingClientRect();
    var named = re.test(e.localName) || re.test(String(e.getAttribute('class') || '')) ||
                e.localName === 'dialog' || e.hasAttribute('popover');
    var fixedBig = cs.position === 'fixed' && b.width > 0 && b.height > 0;
    if (named && (b.width > 0 || b.height > 0 || e.hasAttribute('open')) || fixedBig) {
      layers.push(desc(e));
    }
  }
  out.layers = layers;

  // Контейнеры прокрутки.
  var scrollers = [];
  for (var j = 0; j < all.length && scrollers.length < 40; j++) {
    var s = all[j], c = getComputedStyle(s);
    if ((c.overflowY === 'auto' || c.overflowY === 'scroll') && s.scrollHeight > s.clientHeight + 1) {
      var d = desc(s);
      d.scrollTop = s.scrollTop; d.scrollHeight = s.scrollHeight; d.clientHeight = s.clientHeight;
      d.snap = c.getPropertyValue('scroll-snap-type') || '';
      scrollers.push(d);
    }
  }
  out.scrollers = scrollers;

  // Использует ли страница scroll-snap в инлайн-стилях.
  var styles = document.querySelectorAll('style'), snapStyles = 0, n = 0;
  for (var k = 0; k < styles.length; k++) {
    n++;
    if ((styles[k].textContent || '').indexOf('scroll-snap') >= 0) snapStyles++;
  }
  out.styleElements = n; out.styleElementsWithScrollSnap = snapStyles;
  out.inlineScrollSnap = document.querySelectorAll('[style*="scroll-snap"]').length;

  // Shorts.
  var sh = {};
  ['ytd-shorts', '#shorts-container', '#shorts-inner-container', 'ytd-reel-video-renderer',
   '#navigation-button-up', '#navigation-button-down', 'ytd-popup-container',
   'tp-yt-paper-dialog', 'yt-confirm-dialog-renderer', 'tp-yt-iron-overlay-backdrop',
   'ytd-unsubscribe-confirmation-dialog-renderer'].forEach(function (q) {
    var list = document.querySelectorAll(q);
    sh[q] = { count: list.length, first: list.length ? desc(list[0]) : null };
  });
  out.youtube = sh;

  // Наличие API.
  var api = {};
  function has(name, f) { api[name] = safe(f, false); }
  has('IntersectionObserver', function () { return typeof IntersectionObserver === 'function'; });
  has('ResizeObserver', function () { return typeof ResizeObserver === 'function'; });
  has('PerformanceObserver', function () { return typeof PerformanceObserver === 'function'; });
  has('requestIdleCallback', function () { return typeof requestIdleCallback === 'function'; });
  has('dialog.showModal', function () { return typeof HTMLDialogElement === 'function' && typeof HTMLDialogElement.prototype.showModal === 'function'; });
  has('popover', function () { return typeof HTMLElement.prototype.showPopover === 'function'; });
  has('scrollTo smooth', function () { return CSS.supports('scroll-behavior', 'smooth'); });
  has('css scroll-snap-type', function () { return CSS.supports('scroll-snap-type', 'y mandatory'); });
  has('css overscroll-behavior', function () { return CSS.supports('overscroll-behavior', 'contain'); });
  has('css :has', function () { return CSS.supports('selector(:has(a))'); });
  has('css dvh', function () { return CSS.supports('height', '100dvh'); });
  has('css aspect-ratio', function () { return CSS.supports('aspect-ratio', '1/1'); });
  has('css backdrop-filter', function () { return CSS.supports('backdrop-filter', 'blur(2px)'); });
  has('css contain', function () { return CSS.supports('contain', 'content'); });
  has('css content-visibility', function () { return CSS.supports('content-visibility', 'auto'); });
  has('css container-type', function () { return CSS.supports('container-type', 'inline-size'); });
  has('Element.animate', function () { return typeof Element.prototype.animate === 'function'; });
  has('ScrollTimeline', function () { return typeof ScrollTimeline === 'function'; });
  has('visualViewport', function () { return !!window.visualViewport; });
  has('Worker', function () { return typeof Worker === 'function'; });
  has('SharedWorker', function () { return typeof SharedWorker === 'function'; });
  has('serviceWorker', function () { return !!navigator.serviceWorker; });
  has('mediaSession', function () { return !!navigator.mediaSession; });
  has('MediaSource', function () { return typeof MediaSource === 'function'; });
  has('ManagedMediaSource', function () { return typeof ManagedMediaSource === 'function'; });
  has('trustedTypes', function () { return !!window.trustedTypes; });
  has('customElements', function () { return !!window.customElements; });
  has('attachShadow', function () { return typeof Element.prototype.attachShadow === 'function'; });
  has('adoptedStyleSheets', function () { return Array.isArray(document.adoptedStyleSheets) || !!document.adoptedStyleSheets; });
  has('structuredClone', function () { return typeof structuredClone === 'function'; });
  has('navigation', function () { return !!window.navigation; });
  has('localStorage', function () { return typeof localStorage.getItem === 'function'; });
  has('indexedDB', function () { return !!window.indexedDB; });
  has('cookieStore', function () { return !!window.cookieStore; });
  has('matchMedia', function () { return typeof matchMedia === 'function'; });
  has('Intl.Segmenter', function () { return typeof Intl.Segmenter === 'function'; });
  has('top-layer :modal', function () { return document.querySelector(':modal') === null; });
  out.api = api;
  out.cookieLength = safe(function () { return document.cookie.length; });
  return JSON.stringify(out);
})()
"##;

/// Папка, куда пишутся дампы (рядом с основным журналом).
fn dump_path() -> std::io::Result<PathBuf> {
    let dir = crate::logs::file()?
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("page-dump-{}.json", crate::logs::file_stamp())))
}

/// Сохраняет результат скрипта в файл и пишет в журнал, куда.
pub fn save(result: Result<JSValue, JavaScriptEvaluationError>) {
    match result {
        Ok(JSValue::String(json)) => {
            match dump_path().and_then(|p| fs::write(&p, &json).map(|_| p)) {
                Ok(path) => eprintln!("[диагностика] дамп страницы сохранён: {}", path.display()),
                Err(e) => eprintln!("[диагностика] не удалось сохранить дамп страницы: {e}"),
            }
        }
        Ok(other) => eprintln!("[диагностика] скрипт вернул не строку: {other:?}"),
        Err(e) => eprintln!("[диагностика] ошибка скрипта дампа: {e:?}"),
    }
}
