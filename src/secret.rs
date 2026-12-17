//! Защита файлов с адресами (сессия): в адресах бывают токены и секретные параметры.
//!
//! Windows: Windows DPAPI (`CryptProtectData`), ключ привязан к учётной записи Windows
//! текущего пользователя. Другой пользователь или другой компьютер файл не прочитает.
//! Файл начинается с заголовка `WIERENC1`, затем идёт зашифрованный блок.
//!
//! Не Windows (только для разработки, в продукте не используется): шифрования нет, файл
//! начинается с `WIERPLN1`. Это сделано явно, чтобы тесты на Linux проверяли тот же формат.
//!
//! Старые файлы без заголовка (открытый JSON версии 0.1.0) читаются и при следующем сохранении
//! записываются уже защищёнными.

use std::io;

#[cfg(windows)]
const HEADER: &[u8; 8] = b"WIERENC1";
#[cfg(not(windows))]
const HEADER: &[u8; 8] = b"WIERPLN1";
const OTHER_HEADER: &[u8; 8] = if cfg!(windows) {
    b"WIERPLN1"
} else {
    b"WIERENC1"
};

pub fn seal(plain: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = HEADER.to_vec();
    out.extend(platform::protect(plain)?);
    Ok(out)
}

/// Возвращает расшифрованное содержимое. Файл без заголовка считается старым открытым JSON.
pub fn open(data: &[u8]) -> io::Result<Vec<u8>> {
    if let Some(body) = data.strip_prefix(HEADER) {
        return platform::unprotect(body);
    }
    if data.starts_with(OTHER_HEADER) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "файл защищён на другой платформе",
        ));
    }
    Ok(data.to_vec())
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::io;

    #[repr(C)]
    struct DataBlob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;

    /// `call` получает входной блок и выходной блок и возвращает ненулевое значение при успехе.
    fn run(
        input: &[u8],
        call: impl FnOnce(*const DataBlob, *mut DataBlob) -> i32,
    ) -> io::Result<Vec<u8>> {
        let len = u32::try_from(input.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "слишком большой файл"))?;
        let blob = DataBlob {
            len,
            data: input.as_ptr().cast_mut(),
        };
        let mut out = DataBlob {
            len: 0,
            data: std::ptr::null_mut(),
        };
        if call(&blob, &mut out) == 0 {
            return Err(io::Error::last_os_error());
        }
        if out.data.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: при успехе система вернула буфер длиной `out.len`; он освобождается LocalFree.
        let bytes = unsafe { std::slice::from_raw_parts(out.data, out.len as usize).to_vec() };
        unsafe { LocalFree(out.data.cast()) };
        Ok(bytes)
    }

    pub fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
        // SAFETY: указатели действительны на время вызова; UI запрещён флагом.
        run(plain, |input, output| unsafe {
            CryptProtectData(
                input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        })
    }

    pub fn unprotect(sealed: &[u8]) -> io::Result<Vec<u8>> {
        // SAFETY: как выше; описание не запрашиваем.
        run(sealed, |input, output| unsafe {
            CryptUnprotectData(
                input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io;

    pub fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
        Ok(plain.to_vec())
    }

    pub fn unprotect(sealed: &[u8]) -> io::Result<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let sealed = seal(b"https://x.test/?token=SECRET").unwrap();
        assert!(sealed.starts_with(HEADER));
        assert_eq!(open(&sealed).unwrap(), b"https://x.test/?token=SECRET");
    }

    #[test]
    fn legacy_plain_json_is_readable() {
        assert_eq!(open(br#"{"tabs":[]}"#).unwrap(), br#"{"tabs":[]}"#);
    }

    #[test]
    fn foreign_platform_file_is_rejected() {
        let mut data = OTHER_HEADER.to_vec();
        data.extend(b"xx");
        assert!(open(&data).is_err());
    }
}
