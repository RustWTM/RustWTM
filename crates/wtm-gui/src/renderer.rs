//! What draws the window: OpenGL, or on request Windows' own software
//! Direct3D (WARP), for a PC whose graphics driver draws it wrongly. Such a
//! driver reports no error, so RustWTM cannot tell by itself.

use std::ffi::OsStr;
use std::sync::Arc;

use eframe::egui_wgpu;

/// Draws this one start in software.
pub const SOFTWARE_ARG: &str = "--software-rendering";
/// `1` draws every start in software, also those Windows makes itself (at
/// sign-in, as administrator), which carry no arguments of the user's.
pub const SOFTWARE_VAR: &str = "RUSTWTM_SOFTWARE_RENDERING";

/// Whether the user asked for software rendering.
pub fn software(args: &[String], var: Option<&OsStr>) -> bool {
    args.iter().any(|a| a == SOFTWARE_ARG) || var.is_some_and(|v| v == "1")
}

/// Has `options` draw with WARP. It is part of Windows 10 and later and
/// loads nothing from the graphics driver to draw.
pub fn use_software(options: &mut eframe::NativeOptions) {
    let mut instance = wgpu::InstanceDescriptor::new_without_display_handle();
    instance.backends = wgpu::Backends::DX12;
    // The compiler that comes with Windows. The default first looks for
    // `dxcompiler.dll`, which Windows does not have, in every PATH folder:
    // whoever can write to one could run code in an elevated RustWTM.
    instance.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    options.renderer = eframe::Renderer::Wgpu;
    options.wgpu_options.wgpu_setup =
        egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew {
            instance_descriptor: instance,
            native_adapter_selector: Some(Arc::new(|adapters, _surface| {
                adapters
                    .iter()
                    .find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu)
                    .cloned()
                    .ok_or_else(|| "Windows offers no software renderer".to_owned())
            })),
            ..egui_wgpu::WgpuSetupCreateNew::without_display_handle()
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn software_rendering_only_on_request() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let on = Some(OsStr::new("1"));
        assert!(!software(&[], None));
        assert!(!software(&args(&["--background"]), Some(OsStr::new("0"))));
        assert!(!software(&[], Some(OsStr::new(""))));
        assert!(software(&args(&["--background", SOFTWARE_ARG]), None));
        assert!(software(&[], on));
    }

    #[test]
    fn software_rendering_uses_only_what_windows_ships() {
        let mut options = eframe::NativeOptions::default();
        use_software(&mut options);
        let egui_wgpu::WgpuSetup::CreateNew(setup) = &options.wgpu_options.wgpu_setup else {
            panic!("no new setup");
        };
        let instance = &setup.instance_descriptor;
        assert_eq!(instance.backends, wgpu::Backends::DX12);
        assert!(matches!(
            instance.backend_options.dx12.shader_compiler,
            wgpu::Dx12Compiler::Fxc
        ));
    }

    /// Opens a real window for a moment and reads back what was drawn.
    #[test]
    #[ignore = "opens a window; run by CI on a machine without OpenGL"]
    fn software_rendering_draws_a_real_window() {
        const COLOR: egui::Color32 = egui::Color32::from_rgb(200, 40, 90);
        struct Probe {
            seen: Arc<std::sync::Mutex<Option<egui::Color32>>>,
            adapter: Option<wgpu::DeviceType>,
            asked: bool,
        }
        impl eframe::App for Probe {
            fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
                assert_eq!(self.adapter, Some(wgpu::DeviceType::Cpu));
                let ctx = ui.ctx().clone();
                ui.painter().rect_filled(ctx.viewport_rect(), 0.0, COLOR);
                if !std::mem::replace(&mut self.asked, true) {
                    let (seen, close) = (self.seen.clone(), ctx.clone());
                    ctx.request_screenshot(move |image| {
                        let [w, h] = image.size;
                        *seen.lock().unwrap() = Some(image[(w / 2, h / 2)]);
                        close.send_viewport_cmd(egui::ViewportCommand::Close);
                        close.request_repaint();
                    });
                    ctx.request_repaint();
                }
            }
        }
        let seen = Arc::new(std::sync::Mutex::new(None));
        let mut options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([320.0, 200.0])
                .with_active(false),
            event_loop_builder: Some(Box::new(|builder| {
                use egui_winit::winit::platform::windows::EventLoopBuilderExtWindows as _;
                builder.with_any_thread(true);
            })),
            ..Default::default()
        };
        wtm_sys::modules::load_only_from_system32().unwrap();
        use_software(&mut options);
        let result = seen.clone();
        eframe::run_native(
            "RustWTM software rendering test",
            options,
            Box::new(move |cc| {
                let adapter = cc
                    .wgpu_render_state
                    .as_ref()
                    .map(|s| s.adapter.get_info().device_type);
                Ok(Box::new(Probe {
                    seen: result,
                    adapter,
                    asked: false,
                }))
            }),
        )
        .unwrap();
        assert_eq!(*seen.lock().unwrap(), Some(COLOR));
    }
}
