//! WierWallpaper: локальные обои домашней страницы.
//!
//! Поддержка JPG, PNG и WebP (крейт image только для декодирования).
//! Обои никогда не загружаются из интернета: только локальный файл.
//! «Размытие» реализовано честным уменьшением разрешения текстуры
//! (без шейдеров и постоянной нагрузки GPU).

use std::path::{Path, PathBuf};

use egui::{Color32, Context, Rect, TextureHandle, TextureOptions, pos2};

use crate::storage::WallpaperFit;

pub struct Wallpaper {
    texture: Option<TextureHandle>,
    /// Путь, по которому загружена текстура.
    loaded_from: PathBuf,
    /// Уровень размытия, применённый к текстуре.
    loaded_blur: u8,
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            texture: None,
            loaded_from: PathBuf::new(),
            loaded_blur: 0,
        }
    }
}

impl Wallpaper {
    /// Возвращает текстуру обоев, перезагружая её при смене файла или размытия.
    /// `None`, если обои выключены или файл не удалось прочитать.
    pub fn get(&mut self, ctx: &Context, path: &str, blur: u8) -> Option<&TextureHandle> {
        let path = path.trim();
        if path.is_empty() {
            self.texture = None;
            self.loaded_from.clear();
            return None;
        }
        let file = PathBuf::from(path);
        if self.texture.is_some() && self.loaded_from == file && self.loaded_blur == blur {
            return self.texture.as_ref();
        }
        self.texture = load(ctx, &file, blur);
        self.loaded_from = file;
        self.loaded_blur = blur;
        self.texture.as_ref()
    }

    pub fn clear(&mut self) {
        self.texture = None;
        self.loaded_from.clear();
    }
}

fn load(ctx: &Context, file: &Path, blur: u8) -> Option<TextureHandle> {
    let bytes = std::fs::read(file).ok()?;
    let img = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    // Размытие: чем выше уровень, тем меньше разрешение исходного изображения.
    let blur = blur.min(5);
    let downscale = 1.0 + 2.0 * blur as f32;
    let img = if blur > 0 {
        let (w, h) = (img.width(), img.height());
        let tw = ((w as f32 / downscale) as u32).max(1);
        let th = ((h as f32 / downscale) as u32).max(1);
        img.resize_exact(tw, th, image::imageops::FilterType::Triangle)
            .resize_exact(w, h, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let name = format!("wier-wallpaper-{}", blur);
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

/// Рисует обои в области `rect` согласно способу вписывания, затем затемнение.
pub fn paint(
    painter: &egui::Painter,
    texture: &TextureHandle,
    rect: Rect,
    fit: WallpaperFit,
    dim: u8,
) {
    let tex_size = texture.resolution_vec2();
    let target = match fit {
        WallpaperFit::Stretch => rect,
        WallpaperFit::Contain => {
            let scale = (rect.width() / tex_size.x).min(rect.height() / tex_size.y);
            let size = tex_size * scale;
            Rect::from_center_size(rect.center(), size)
        }
        WallpaperFit::Cover => {
            let scale = (rect.width() / tex_size.x).max(rect.height() / tex_size.y);
            let size = tex_size * scale;
            let mut r = Rect::from_center_size(rect.center(), size);
            // Обрезка до границ области: uv-координаты смещаются соответственно.
            r = align_cover(rect, r);
            painter.image(
                texture.id(),
                r,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            paint_dim(painter, rect, dim);
            return;
        }
    };
    painter.image(
        texture.id(),
        target,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    paint_dim(painter, rect, dim);
}

fn paint_dim(painter: &egui::Painter, rect: Rect, dim: u8) {
    if dim > 0 {
        let alpha = (dim.min(100) as f32 / 100.0 * 255.0) as u8;
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, alpha));
    }
}

/// Для Cover смещает картинку так, чтобы обрезка была симметричной:
/// рисуем увеличенный прямоугольник, egui сам обрежет по клипу области.
fn align_cover(rect: Rect, scaled: Rect) -> Rect {
    if scaled.width() >= rect.width() && scaled.height() >= rect.height() {
        Rect::from_center_size(rect.center(), scaled.size())
    } else {
        scaled
    }
}

/// Проверка пути обоев: файл существует и читается. Используется в настройках.
pub fn is_readable(path: &str) -> bool {
    let p = Path::new(path.trim());
    p.is_file() && std::fs::read(p).is_ok()
}

pub fn supported_extensions() -> &'static [&'static str] {
    &["png", "jpg", "jpeg", "webp"]
}

pub fn has_supported_extension(path: &str) -> bool {
    Path::new(path.trim())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            supported_extensions()
                .iter()
                .any(|s| e.eq_ignore_ascii_case(s))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Vec2;

    #[test]
    fn extension_check() {
        assert!(has_supported_extension("C:\\Users\\me\\bg.PNG"));
        assert!(has_supported_extension("wall.jpeg"));
        assert!(!has_supported_extension("wall.gif"));
        assert!(!has_supported_extension(""));
    }

    #[test]
    fn fit_keeps_center() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(100.0, 100.0));
        let scaled = Rect::from_min_size(pos2(-50.0, -25.0), Vec2::new(200.0, 150.0));
        let aligned = align_cover(rect, scaled);
        assert_eq!(aligned.center(), rect.center());
    }
}
