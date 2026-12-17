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
