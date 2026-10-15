fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var("LGM_RENDERER_APPLIED").as_deref() != Ok("1") {
        use lgm_core::desktop_settings::{self, Renderer};
        use std::os::unix::process::CommandExt;
        let preferences = desktop_settings::settings_path()
            .and_then(|path| desktop_settings::load(&path))
            .unwrap_or_default();
        let backend = match preferences.renderer {
            Renderer::Xwayland if std::env::var_os("DISPLAY").is_some() => Some("x11"),
            Renderer::NativeWayland if std::env::var_os("WAYLAND_DISPLAY").is_some() => {
                Some("wayland")
            }
            _ => None,
        };
        if let Some(backend) = backend {
            let executable = std::env::current_exe().expect("resolve desktop executable");
            let mut command = std::process::Command::new(executable);
            command
                .args(std::env::args_os().skip(1))
                .env("GDK_BACKEND", backend)
                .env("LGM_RENDERER_APPLIED", "1");
            if backend == "wayland" {
                command.env("LGM_NATIVE_WAYLAND", "1");
            }
            if backend == "x11" && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
                command.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
            panic!("apply desktop renderer preference: {}", command.exec());
        }
    }
    // Match the development launcher's working Wayland fallback. Re-exec
    // before GTK/threads initialize; avoid unsafe global environment changes.
    // Global GDK_BACKEND=wayland is common on this desktop but cannot recover
    // from GTK protocol errors. Native Wayland remains an explicit opt-in.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var_os("DISPLAY").is_some()
        && matches!(
            std::env::var("GDK_BACKEND").as_deref(),
            Err(_) | Ok("wayland")
        )
        && std::env::var("LGM_NATIVE_WAYLAND").as_deref() != Ok("1")
    {
        use std::os::unix::process::CommandExt;
        let executable = std::env::current_exe().expect("resolve desktop executable");
        let mut command = std::process::Command::new(executable);
        command
            .args(std::env::args_os().skip(1))
            .env("GDK_BACKEND", "x11");
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            command.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        panic!("start XWayland desktop fallback: {}", command.exec());
    }
    lgmod_desktop_lib::run();
}
