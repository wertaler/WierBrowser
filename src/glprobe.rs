//! `WierBrowser.exe --gl-probe`: отдельная диагностика графического окружения.
//!
//! Делает ровно то, что делает браузер при старте (окно winit + `WindowRenderingContext` Servo),
//! но больше ничего не запускает. Печатает в stdout, какой графический бэкенд собран, какие
//! библиотеки OpenGL/EGL реально загружены процессом и характеристики созданного контекста.
//! Код выхода 0 — контекст создан и активирован, 1 — нет (причина в выводе).
//! Установка драйвера или Mesa сама по себе ничего не доказывает: считается только этот результат.

use std::rc::Rc;

use egui_glow::glow::{self, HasContext};
use servo::{RenderingContext, WindowRenderingContext};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

#[cfg(windows)]
fn module_path(name: &str) -> String {
    use std::ffi::{CString, c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetModuleFileNameA(module: *mut c_void, buffer: *mut c_char, size: u32) -> u32;
    }

    let Ok(name) = CString::new(name) else {
        return "?".into();
    };
    // SAFETY: имя — корректная C-строка, буфер достаточного размера, длина проверяется.
    unsafe {
        let module = GetModuleHandleA(name.as_ptr());
        if module.is_null() {
            return "не загружена".into();
        }
        let mut buffer = [0 as c_char; 1024];
        let len = GetModuleFileNameA(module, buffer.as_mut_ptr(), buffer.len() as u32);
        if len == 0 {
            return "загружена, путь неизвестен".into();
        }
        let bytes: Vec<u8> = buffer[..len as usize].iter().map(|&c| c as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(not(windows))]
fn module_path(_: &str) -> String {
    "(только Windows)".into()
}

struct Probe {
    window: Option<Window>,
    ok: bool,
}

fn describe(context: &WindowRenderingContext) -> String {
    let gl = context.glow_gl_api();
    // SAFETY: контекст сделан текущим в этом потоке перед вызовом.
    unsafe {
        let version = gl.get_parameter_string(glow::VERSION);
        let vendor = gl.get_parameter_string(glow::VENDOR);
        let renderer = gl.get_parameter_string(glow::RENDERER);
        let glsl = gl.get_parameter_string(glow::SHADING_LANGUAGE_VERSION);
        format!(
            "GL_VERSION:  {version}\nGL_VENDOR:   {vendor}\nGL_RENDERER: {renderer}\nGLSL:        {glsl}"
        )
    }
}

impl ApplicationHandler for Probe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        println!(
            "backend: {}",
            if cfg!(feature = "angle") {
                "ANGLE (EGL поверх Direct3D 11)"
            } else {
                "WGL (системный OpenGL)"
            }
        );
        let window =
            match event_loop.create_window(Window::default_attributes().with_title("gl-probe")) {
                Ok(window) => window,
                Err(error) => {
                    println!("окно winit: ОШИБКА {error}");
                    event_loop.exit();
                    return;
                }
            };
        println!("окно winit: создано, {:?}", window.inner_size());
        let handles = event_loop
            .display_handle()
            .and_then(|d| window.window_handle().map(|w| (d, w)));
        let Ok((display, handle)) = handles else {
            println!("дескрипторы окна: ОШИБКА");
            event_loop.exit();
            return;
        };
        match WindowRenderingContext::new(display, handle, window.inner_size()) {
            Ok(context) => {
                let context = Rc::new(context);
                match context.make_current() {
                    Ok(()) => {
                        println!("контекст: СОЗДАН и активирован\n{}", describe(&context));
                        self.ok = true;
                    }
                    Err(error) => println!("контекст создан, но не активирован: {error:?}"),
                }
            }
            Err(error) => println!("контекст: ОШИБКА {error:?}"),
        }
        for dll in ["opengl32.dll", "libEGL.dll", "libGLESv2.dll", "d3d11.dll"] {
            println!("модуль {dll}: {}", module_path(dll));
        }
        self.window = Some(window);
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

pub fn run() -> std::process::ExitCode {
    println!("{}", crate::version_line());
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            println!("цикл событий winit: ОШИБКА {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let mut probe = Probe {
        window: None,
        ok: false,
    };
    if let Err(error) = event_loop.run_app(&mut probe) {
        println!("цикл событий: ОШИБКА {error}");
        return std::process::ExitCode::FAILURE;
    }
    if probe.ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
