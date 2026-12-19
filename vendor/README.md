# Изменения Servo 0.9.0

Здесь лежат две библиотеки Servo 0.9.0 с crates.io. Они подключены через `[patch.crates-io]` в
`Cargo.toml`. Исходный (неизменённый) код есть в git: коммит `55417a6`; всё, что изменено, видно
командой `git diff 55417a6 -- vendor`.

## servo-script
`css/stylesheet_loader.rs`: запоздавший `@import` от старого CSS больше не сообщает о завершении
загрузки элементу `<link>`, у которого уже сменился `href`. Раньше срабатывал
`assert!(pending_loads > 0, "What finished?")`, и поток страницы умирал.
Проверка: `cargo test --test browser -- --ignored css_import_race`.

## servo-net
- `cookie_storage.rs`, `http_loader.rs`, `resource_thread.rs`: jar cookie записывается на диск
  при каждом изменении (добавление, удаление, истечение): временный файл, fsync, атомарная
  замена, fsync каталога. Для ответов сайта запись выполняется до передачи ответа странице.
  Upstream записывает cookie только при штатном закрытии.
- `resource_thread.rs`: пароли HTTP-авторизации (`auth_cache.json`) больше не читаются с диска
  и не пишутся на диск.
- `Cargo.toml`: добавлена зависимость `serde_json`.

Предложить эти изменения в upstream Servo имеет смысл после стабилизации.

## Cookie persistence (servo-net, stage 2 of the audit)
- `CookieStorage` keeps `generation`/`saved_generation`; a fingerprint of persisted fields before/after each mutator decides whether data really changed (no write otherwise).
- `flush_jar` snapshots under a read lock, writes outside it under a separate writer mutex, skips stale snapshots, and marks saved only on success (failed writes stay dirty and are retried).
- `write_file_atomically`: tmp file, full write, `sync_all`, rename (+ directory fsync on Unix). `recover_pending` adopts a complete leftover `.tmp` or removes a partial one at startup.
- Flush sites: `http_loader::set_cookies_from_headers`, `websocket_loader` handshake Set-Cookie, every resource-thread message, and Exit.
- Not covered by a test: an end-to-end WebSocket handshake Set-Cookie (code path is wired; verified only by reading).
- `lib` test target is enabled (`test = true`) so the 11 servo-net unit tests run; CI uses `cargo test --workspace` and `cargo fmt --check -p wierbrowser`.

## surfman 0.14.0 (WGL backend) — WebGL crash on NVIDIA (audit of 2026-12-20)
Файл: `vendor/surfman/src/wgl/device.rs` (чистая копия: crates.io `surfman-0.14.0`).
- `bind_surface_to_context` и `unbind_surface_from_context` вызывали `wglDXLockObjectsNV` / `wglDXUnlockObjectsNV`
  без текущего GL-контекста, если контекст перед этим не был текущим. По WGL_NV_DX_interop блокировку держит
  GL-контекст, текущий в вызывающем потоке; у свежего WebGL-потока Servo текущего контекста нет (`create_context`
  и `create_surface` возвращают потоку «нет контекста»), и NVIDIA ICD разыменовывает нулевой указатель.
  Патч делает владеющий контекст текущим на время вызова и затем восстанавливает прежний.
- Статус: найдено чтением исходников и спецификации; **на NVIDIA/WGL не проверено** (нет Windows-машины с WGL).
  Backend ANGLE этим кодом не затрагивается.
