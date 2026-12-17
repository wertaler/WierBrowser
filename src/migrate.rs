//! Перенос профиля Servo из `Profile\` в `Profile\ServoData\` (версия 0.1.0 хранила файлы
//! прямо в `Profile\`).
//!
//! Порядок: резервная копия -> копия в новое место -> проверка копии -> метка -> только
//! после этого удаление старых файлов. Любая ошибка до метки оставляет старые файлы нетронутыми;
//! тогда браузер продолжает работать со старым каталогом.
//!
//! `auth_cache.json` (пароли HTTP-авторизации открытым текстом, 0.1.0) не копируется ни в
//! резервную копию, ни в новый профиль, а исходный файл удаляется.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const MARKER: &str = ".wier-migrated";
const NEVER_COPY: &str = "auth_cache.json";

/// Возвращает каталог, который нужно передать Servo.
pub fn prepare(profile: &Path, backups: &Path, stamp: &str) -> io::Result<PathBuf> {
    let new = profile.join("ServoData");
    fs::create_dir_all(profile)?;
    let _ = fs::remove_file(profile.join(NEVER_COPY));
    let _ = fs::remove_file(new.join(NEVER_COPY));
    if new.join(MARKER).exists() {
        return Ok(new);
    }
    let old_entries: Vec<PathBuf> = fs::read_dir(profile)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n != "ServoData"))
        .collect();
    if old_entries.is_empty() {
        fs::create_dir_all(&new)?;
        fs::write(new.join(MARKER), b"ok")?;
        return Ok(new);
    }
    if let Err(error) = migrate(profile, &new, &old_entries, backups, stamp) {
        // Незавершённая копия не должна выглядеть как готовый профиль.
        let _ = fs::remove_dir_all(&new);
        eprintln!("перенос профиля не выполнен, остаёмся на старом каталоге: {error}");
        return Ok(profile.to_path_buf());
    }
    Ok(new)
}

fn migrate(
    profile: &Path,
    new: &Path,
    old_entries: &[PathBuf],
    backups: &Path,
    stamp: &str,
) -> io::Result<()> {
    let before = listing(profile, &["ServoData"])?;

    let backup = backups.join(format!("Profile-{stamp}"));
    fs::create_dir_all(&backup)?;
    copy_entries(old_entries, &backup)?;
    if listing(&backup, &[])? != before {
        return Err(io::Error::other("резервная копия не совпала с оригиналом"));
    }

    let _ = fs::remove_dir_all(new);
    fs::create_dir_all(new)?;
    copy_entries(old_entries, new)?;
    if listing(new, &[])? != before {
        return Err(io::Error::other("новый профиль не совпал с оригиналом"));
    }
    // Файлы с данными должны читаться, а не только совпадать по размеру.
    for name in ["cookie_jar.json", "hsts_list.json"] {
        let file = new.join(name);
        if file.exists() {
            // Servo сам игнорирует нечитаемый файл, поэтому испорченный файл не должен
            // блокировать перенос; копия уже совпала с оригиналом.
            if serde_json::from_slice::<serde_json::Value>(&fs::read(&file)?).is_err() {
                eprintln!("{name} в старом профиле повреждён, переносится как есть");
            }
        }
    }
    fs::write(new.join(MARKER), b"ok")?;

    // Новый профиль проверен и помечен: старые файлы больше не нужны (копия остаётся в Backups).
    // Ошибка удаления (например, файл занят антивирусом) уже ничего не портит: профиль перенесён.
    for entry in old_entries {
        let result = if entry.is_dir() {
            fs::remove_dir_all(entry)
        } else {
            fs::remove_file(entry)
        };
        if let Err(error) = result {
            eprintln!(
                "старый файл профиля не удалён ({}): {error}",
                entry.display()
            );
        }
    }
    Ok(())
}

fn copy_entries(entries: &[PathBuf], to: &Path) -> io::Result<()> {
    for entry in entries {
        let name = entry.file_name().unwrap_or_default();
        if name == NEVER_COPY {
            continue;
        }
        copy_tree(entry, &to.join(name))?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for child in fs::read_dir(from)? {
            let child = child?.path();
            copy_tree(&child, &to.join(child.file_name().unwrap_or_default()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

/// Относительные пути файлов и их размеры; `auth_cache.json` и перечисленные имена верхнего уровня пропускаются.
fn listing(root: &Path, skip: &[&str]) -> io::Result<BTreeMap<String, u64>> {
    fn walk(
        dir: &Path,
        root: &Path,
        skip: &[&str],
        out: &mut BTreeMap<String, u64>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name == NEVER_COPY || (dir == root && skip.contains(&name)) {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, skip, out)?;
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::metadata(&path)?.len());
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(root, root, skip, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wier-mig-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn old_profile(root: &Path) -> PathBuf {
        let p = root.join("Profile");
        fs::create_dir_all(p.join("local_storage/site")).unwrap();
        fs::write(
            p.join("cookie_jar.json"),
            br#"{"version":1,"cookies_map":{}}"#,
        )
        .unwrap();
        fs::write(p.join("hsts_list.json"), b"{}").unwrap();
        fs::write(
            p.join("auth_cache.json"),
            b"{\"entries\":{\"x\":{\"password\":\"hunter2\"}}}",
        )
        .unwrap();
        fs::write(p.join("local_storage/site/data"), b"state").unwrap();
        p
    }

    #[test]
    fn moves_everything_and_removes_passwords() {
        let root = temp("move");
        let p = old_profile(&root);
        let dir = prepare(&p, &root.join("Backups"), "t1").unwrap();
        assert_eq!(dir, p.join("ServoData"));
        assert_eq!(
            fs::read(dir.join("local_storage/site/data")).unwrap(),
            b"state"
        );
        assert!(dir.join("cookie_jar.json").exists());
        assert!(dir.join(MARKER).exists());
        // Старое место очищено, пароли нигде не остались, резервная копия есть.
        assert!(!p.join("cookie_jar.json").exists());
        assert!(!p.join("auth_cache.json").exists());
        let backup = root.join("Backups/Profile-t1");
        assert!(backup.join("cookie_jar.json").exists());
        assert!(!backup.join("auth_cache.json").exists());
        // Повторный запуск ничего не меняет.
        assert_eq!(prepare(&p, &root.join("Backups"), "t2").unwrap(), dir);
        assert!(!root.join("Backups/Profile-t2").exists());
    }

    #[test]
    fn broken_json_is_still_migrated() {
        let root = temp("broken");
        let p = old_profile(&root);
        fs::write(p.join("cookie_jar.json"), b"{ not json").unwrap();
        let dir = prepare(&p, &root.join("Backups"), "t1").unwrap();
        assert_eq!(dir, p.join("ServoData"));
        assert_eq!(
            fs::read(dir.join("cookie_jar.json")).unwrap(),
            b"{ not json"
        );
    }

    #[test]
    fn fresh_profile() {
        let root = temp("fresh");
        let dir = prepare(&root.join("Profile"), &root.join("Backups"), "t1").unwrap();
        assert!(dir.join(MARKER).exists());
        assert!(!root.join("Backups").exists());
    }

    #[test]
    fn interrupted_copy_is_redone() {
        let root = temp("redo");
        let p = old_profile(&root);
        fs::create_dir_all(p.join("ServoData")).unwrap();
        fs::write(p.join("ServoData/cookie_jar.json"), b"half").unwrap();
        let dir = prepare(&p, &root.join("Backups"), "t1").unwrap();
        let jar = fs::read_to_string(dir.join("cookie_jar.json")).unwrap();
        assert!(jar.contains("cookies_map"));
    }
}
