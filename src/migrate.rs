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
        // Перенос уже проверен и помечен; прерванное удаление старых файлов доделываем.
        remove_old(&old_entries(profile)?);
        return Ok(new);
    }
    let old_entries = old_entries(profile)?;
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

fn old_entries(profile: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(profile)? {
        let path = entry?.path();
        if path.file_name().is_some_and(|n| n != "ServoData") {
            out.push(path);
        }
    }
    Ok(out)
}

fn migrate(
    profile: &Path,
    new: &Path,
    old_entries: &[PathBuf],
    backups: &Path,
    stamp: &str,
) -> io::Result<()> {
    // Отпечаток оригинала (размер + SHA-256 каждого файла). Любая ошибка чтения прерывает перенос.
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
    // Пока копировали, оригинал могли изменить: тогда удалять его нельзя.
    if listing(profile, &["ServoData"])? != before {
        return Err(io::Error::other("профиль изменился во время переноса"));
    }
    // Servo сам игнорирует нечитаемый JSON; испорченный файл не блокирует перенос,
    // потому что копия побайтно совпала с оригиналом.
    for name in ["cookie_jar.json", "hsts_list.json"] {
        let file = new.join(name);
        if file.exists() && serde_json::from_slice::<serde_json::Value>(&fs::read(&file)?).is_err()
        {
            eprintln!("{name} в старом профиле повреждён, переносится как есть");
        }
    }
    write_marker(new)?;

    // Новый профиль проверен и помечен: старые файлы больше не нужны (копия остаётся в Backups).
    // Ошибка удаления (файл занят антивирусом) ничего не портит: профиль уже перенесён,
    // а следующий запуск доделает удаление.
    remove_old(old_entries);
    Ok(())
}

fn write_marker(new: &Path) -> io::Result<()> {
    let marker = new.join(MARKER);
    let mut file = fs::File::create(&marker)?;
    io::Write::write_all(&mut file, b"ok")?;
    file.sync_all()
}

fn remove_old(entries: &[PathBuf]) {
    for entry in entries {
        let result = match fs::symlink_metadata(entry) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(entry),
            Ok(_) => fs::remove_file(entry),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            eprintln!(
                "старый файл профиля не удалён ({}): {error}",
                entry.display()
            );
        }
    }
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
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for child in fs::read_dir(from)? {
            let child = child?.path();
            copy_tree(&child, &to.join(child.file_name().unwrap_or_default()))?;
        }
    } else if meta.is_file() {
        fs::copy(from, to)?;
    } else {
        return Err(io::Error::other(format!(
            "не обычный файл (ссылка?): {}",
            from.display()
        )));
    }
    Ok(())
}

/// Относительный путь -> (размер, SHA-256). `auth_cache.json` и перечисленные имена верхнего
/// уровня пропускаются. Любая ошибка обхода или чтения возвращается наверх.
type Listing = BTreeMap<String, (u64, [u8; 32])>;

fn listing(root: &Path, skip: &[&str]) -> io::Result<Listing> {
    fn walk(dir: &Path, root: &Path, skip: &[&str], out: &mut Listing) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name == NEVER_COPY || (dir == root && skip.contains(&name)) {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                walk(&path, root, skip, out)?;
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, (meta.len(), hash_file(&path)?));
            } else {
                return Err(io::Error::other(format!(
                    "не обычный файл (ссылка?): {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }
    let mut out = Listing::new();
    walk(root, root, skip, &mut out)?;
    Ok(out)
}

fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = io::Read::read(&mut file, &mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().into())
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

    #[test]
    fn same_size_different_content_is_detected() {
        let root = temp("hash");
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f"), b"AAAA").unwrap();
        fs::write(b.join("f"), b"AAAB").unwrap();
        assert_ne!(listing(&a, &[]).unwrap(), listing(&b, &[]).unwrap());
        fs::write(b.join("f"), b"AAAA").unwrap();
        assert_eq!(listing(&a, &[]).unwrap(), listing(&b, &[]).unwrap());
    }

    #[test]
    fn listing_reports_missing_directory() {
        let root = temp("nodir");
        assert!(listing(&root.join("absent"), &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_entry_keeps_old_profile_untouched() {
        let root = temp("link");
        let p = old_profile(&root);
        // Битая ссылка: прочитать нельзя, значит копия не может быть проверена.
        std::os::unix::fs::symlink(root.join("nowhere"), p.join("broken")).unwrap();
        let dir = prepare(&p, &root.join("Backups"), "t1").unwrap();
        assert_eq!(dir, p, "при ошибке остаёмся на старом каталоге");
        assert!(p.join("cookie_jar.json").exists());
        assert!(p.join("local_storage/site/data").exists());
        assert!(!p.join("ServoData").exists());
    }

    #[test]
    fn leftover_old_files_are_removed_after_marked_migration() {
        let root = temp("leftover");
        let p = old_profile(&root);
        let dir = prepare(&p, &root.join("Backups"), "t1").unwrap();
        // Имитация прерванного удаления: метка есть, старый файл остался.
        fs::write(p.join("cookie_jar.json"), b"stale").unwrap();
        assert_eq!(prepare(&p, &root.join("Backups"), "t2").unwrap(), dir);
        assert!(!p.join("cookie_jar.json").exists());
        assert!(dir.join("cookie_jar.json").exists());
    }

    #[test]
    fn backup_restores_to_identical_tree() {
        let root = temp("restore");
        let p = old_profile(&root);
        let original = listing(&p, &["ServoData"]).unwrap();
        prepare(&p, &root.join("Backups"), "t1").unwrap();
        let backup = root.join("Backups/Profile-t1");
        let restored = root.join("Restored");
        fs::create_dir_all(&restored).unwrap();
        let entries: Vec<PathBuf> = fs::read_dir(&backup)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        copy_entries(&entries, &restored).unwrap();
        // auth_cache.json в резервную копию не попадает; остальное совпадает побайтно.
        let mut expected = original;
        expected.remove("auth_cache.json");
        assert_eq!(listing(&restored, &[]).unwrap(), expected);
    }
}
