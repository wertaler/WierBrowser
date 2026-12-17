//! Тема Glass: системное размытие окна.
//!
//! На Windows применяется Acrylic-размытие через недокументированный, но
//! широко используемый API `SetWindowCompositionAttribute` (user32). Прямые
//! объявления типов вместо крейта `windows-sys`: зависимость не нужна вовсе.
//!
//! Ограничения (честно, см. MASTER_SPEC.md):
//! - Acrylic поддержан только на Windows 10 1803+ / Windows 11;
//!   при неудаче остаётся полупрозрачный слой без размытия;
//! - во время перетаскивания окна Windows автоматически отключает Acrylic —
//!   это поведение системы, а не баг браузера;
//! - прозрачность работает, только если окно создано с `with_transparent(true)`
//!   и GL-контекст имеет альфа-канал; поддержка проверяется при первом запуске.

#[cfg(windows)]
pub mod imp {
    use std::ffi::c_void;

    // Undocumented ACCENT_POLICY; см. реализацию системной темы Windows.
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_GRADIENT: u32 = 1;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    // Флаг «рисовать цветовой слой поверх размытия».
    const ACCENT_FLAG_BLEND_COLOR: u32 = 0x2;

    const WCA_ACCENT_POLICY: u32 = 19;

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        /// ABGR: альфа в старшем байте.
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        data: *mut c_void,
        size_of_data: usize,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowCompositionAttribute(
            hwnd: isize,
            data: *mut WindowCompositionAttribData,
        ) -> i32;
    }

    /// Применяет Acrylic-размытие с заданным цветом и прозрачностью (0..=100 %).
    /// `hwnd` — дескриптор окна (winit отдаёт его как `NonZeroIsize`).
    /// Возвращает `true`, если система приняла вызов.
    pub fn apply_blur(
        hwnd: isize,
        color_rgb: [u8; 3],
        opacity_percent: u8,
        blur_level: u8,
    ) -> bool {
        let alpha = ((opacity_percent.min(100) as f32 / 100.0) * 255.0) as u32;
        let [r, g, b] = color_rgb;
        // Цвет в формате ABGR: 0xAABBGGRR.
        let gradient = (alpha << 24) | (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
        let state = match blur_level {
            0 => ACCENT_ENABLE_GRADIENT,
            _ => ACCENT_ENABLE_ACRYLICBLURBEHIND,
        };
        let policy = AccentPolicy {
            accent_state: if opacity_percent >= 100 {
                ACCENT_DISABLED
            } else {
                state
            },
            accent_flags: ACCENT_FLAG_BLEND_COLOR,
            gradient_color: gradient,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: WCA_ACCENT_POLICY,
            data: &policy as *const AccentPolicy as *mut c_void,
            size_of_data: std::mem::size_of::<AccentPolicy>(),
        };
        unsafe { SetWindowCompositionAttribute(hwnd, &mut data) == 1 }
    }
}

#[cfg(windows)]
pub use imp::apply_blur;

/// Не-Windows: системного размытия окна нет, Glass работает как полупрозрачный
/// слой интерфейса. Функция-замена честно документирует это ограничение.
#[cfg(not(windows))]
pub fn apply_blur(
    _hwnd: isize,
    _color_rgb: [u8; 3],
    _opacity_percent: u8,
    _blur_level: u8,
) -> bool {
    false
}
