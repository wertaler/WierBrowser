# Архитектура (фактическая)

Один процесс браузера плюс маленький процесс-наблюдатель (тот же exe), который пишет журнал и
код завершения.

- `main.rs`: окно (winit), события, вкладки, сочетания клавиш, отрисовка (Servo + egui поверх).
- `ui.rs`, `dock.rs`: панель инструментов, WierDock.
- `address.rs`, `history.rs`: разбор адреса; история вкладки (история Servo нельзя импортировать).
- `storage.rs`, `secret.rs`: сессия и настройки; защита файла сессии.
- `migrate.rs`: перенос профиля. `paths.rs`: каталоги. `logs.rs`: журнал и наблюдатель.
- `vendor/`: Servo 0.9.0 с исправлениями (см. `vendor/README.md`).

Данные: `%LOCALAPPDATA%\WierBrowser\{Profile\ServoData, Session, Logs, Backups, settings.json}`.
Тесты: `cargo test` (модульные), `cargo test --test browser -- --ignored` (на настоящем браузере).
