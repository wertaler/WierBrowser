//! Каталоги пользовательских данных. Программа и данные лежат раздельно.

use std::path::PathBuf;

pub fn data_dir() -> std::io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("WIER_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.map(|b| b.join("WierBrowser")).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "не найден каталог пользователя",
        )
    })
}

/// Каталог данных Servo (`Profile\ServoData`). Старый профиль 0.1.0 переносится при первом запуске.
pub fn profile_dir() -> std::io::Result<PathBuf> {
    let data = data_dir()?;
    let stamp = crate::logs::file_stamp();
    crate::migrate::prepare(&data.join("Profile"), &data.join("Backups"), &stamp)
}
