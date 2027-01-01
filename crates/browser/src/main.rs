use std::fs;
use std::process::ExitCode;
use std::sync::Arc;

use rustium_base::command_line::CommandLine;
use rustium_base::logging::{log, Level};
use rustium_base::Id;
use rustium_blink::css::Color;
use rustium_blink::layout::{layout_tree, Dimensions, Rect};
use rustium_blink::painting::{build_display_list, Canvas, DisplayCommand};
use rustium_blink::{css, html, style};
use rustium_cc::{Compositor, Layer, LayerTree};
use rustium_content::browser::RenderProcessHost;
use rustium_content::common::RendererToBrowser;
use rustium_net::{fetch_http, fetch_https, HttpRequest};
use rustium_url::Gurl;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

fn main() -> ExitCode {
    let cli = CommandLine::from_env();
    if cli.switch_value("type") == Some("renderer") {
        rustium_content::renderer::run_renderer_stdio();
        return ExitCode::SUCCESS;
    }
    let Some(target) = cli.args().first() else {
        log(
            Level::Error,
            "browser",
            "usage: rustium-browser [--gui] [--css=<path>] [--out=<path.ppm>] [--width=<px>] [--height=<px>] <url|file>",
        );
        return ExitCode::FAILURE;
    };

    let html_source = match load_source(target) {
        Ok(src) => src,
        Err(err) => {
            log(Level::Error, "browser", &err);
            return ExitCode::FAILURE;
        }
    };

    let css_source = match cli.switch_value("css") {
        Some(path) => match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                log(Level::Error, "browser", &format!("failed to read css: {e}"));
                return ExitCode::FAILURE;
            }
        },
        None => "html, body, div, p, h1, h2, h3 { display: block; }".to_string(),
    };

    let width: f32 = cli
        .switch_value("width")
        .and_then(|s| s.parse().ok())
        .unwrap_or(800.0);
    let height: f32 = cli
        .switch_value("height")
        .and_then(|s| s.parse().ok())
        .unwrap_or(600.0);

    let host = RenderProcessHost::spawn();
    match host.load_html(&html_source, &css_source, width, height) {
        Ok(RendererToBrowser::FrameCommitted {
            root_width,
            root_height,
            script_results,
        }) => {
            log(
                Level::Info,
                "browser",
                &format!(
                    "frame committed: {root_width}x{root_height}, scripts={script_results:?}"
                ),
            );
        }
        Ok(RendererToBrowser::Error(err)) => {
            log(Level::Error, "browser", &format!("renderer error: {err}"));
            host.shutdown();
            return ExitCode::FAILURE;
        }
        Err(err) => {
            log(Level::Error, "browser", &format!("ipc error: {err}"));
            host.shutdown();
            return ExitCode::FAILURE;
        }
    }
    host.shutdown();

    let canvas = render_canvas(target, &html_source, &css_source, width, height);

    if let Some(out_path) = cli.switch_value("out") {
        if let Err(e) = write_ppm(out_path, &canvas) {
            log(Level::Error, "browser", &format!("failed to write ppm: {e}"));
            return ExitCode::FAILURE;
        }
        log(Level::Info, "browser", &format!("wrote {out_path}"));
    }

    if cli.has_switch("gui") {
        if let Err(e) = run_gui(target.clone(), canvas, css_source) {
            log(Level::Error, "browser", &format!("gui error: {e}"));
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}

fn load_source(target: &str) -> Result<String, String> {
    if target.starts_with("https://") {
        let res = fetch_https(target).map_err(|e| format!("https error: {e:?}"))?;
        Ok(res.body_text())
    } else if target.starts_with("http://") {
        let url = Gurl::parse(target);
        let req = HttpRequest::get(url);
        let res = fetch_http(&req).map_err(|e| format!("network error: {e:?}"))?;
        Ok(res.body_text())
    } else {
        fs::read_to_string(target).map_err(|e| format!("failed to read {target}: {e}"))
    }
}

fn render_canvas(title: &str, html_source: &str, css_source: &str, width: f32, height: f32) -> Canvas {
    let dom = html::parse(html_source);
    let stylesheet = css::parse(css_source);
    let styled = style::style_tree(&dom, &stylesheet);

    let mut page_display_list = Vec::new();
    if let Some(root_styled) = styled
        .children
        .iter()
        .find(|n| matches!(n.display(), style::Display::Block))
    {
        let mut viewport = Dimensions::default();
        viewport.content.width = width;
        viewport.content.height = (height - 28.0).max(0.0);
        let layout_root = layout_tree(root_styled, viewport);
        page_display_list = build_display_list(&layout_root);
    }

    let mut page_layer = Layer::new(Id(2), page_display_list);
    page_layer.offset_y = 28.0;

    let bar_bg = Color {
        r: 235,
        g: 235,
        b: 240,
        a: 255,
    };
    let bar_fg = Color {
        r: 30,
        g: 30,
        b: 35,
        a: 255,
    };
    let mut root = Layer::new(
        Id(1),
        vec![
            DisplayCommand::SolidColor(
                bar_bg,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height: 28.0,
                },
            ),
            DisplayCommand::DrawText(
                title.to_string(),
                bar_fg,
                Rect {
                    x: 10.0,
                    y: 10.0,
                    width: width - 20.0,
                    height: 14.0,
                },
            ),
        ],
    );
    root.children.push(page_layer);

    Compositor::composite(&LayerTree { root }, width as usize, height as usize)
}

struct GpuState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
}

struct Tab {
    url: String,
    canvas: Canvas,
}

struct BrowserApp {
    tabs: Vec<Tab>,
    active_tab: usize,
    address_bar: String,
    modifiers: Modifiers,
    width: f32,
    height: f32,
    css_source: String,
    window: Option<Arc<Window>>,
    gpu: Option<GpuState>,
}

impl ApplicationHandler for BrowserApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let title = self.tabs[self.active_tab].url.clone();
            let attrs = Window::default_attributes()
                .with_title(format!("Rustium — {title}"))
                .with_inner_size(LogicalSize::new(self.width as f64, self.height as f64));
            let window = Arc::new(event_loop.create_window(attrs).unwrap());
            let size = window.inner_size();

            let instance = wgpu::Instance::default();
            let surface = instance.create_surface(window.clone()).unwrap();
            let adapter = pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            }))
            .expect("no compatible wgpu adapter");
            let (device, queue) = pollster_block(adapter.request_device(&Default::default()))
                .expect("failed to create wgpu device");

            let caps = surface.get_capabilities(&adapter);
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| {
                    *f == wgpu::TextureFormat::Rgba8UnormSrgb
                        || *f == wgpu::TextureFormat::Bgra8UnormSrgb
                })
                .unwrap_or(caps.formats[0]);

            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: caps.present_modes[0],
                alpha_mode: caps.alpha_modes[0],
                color_space: Default::default(),
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            };
            surface.configure(&device, &config);

            self.window = Some(window);
            self.gpu = Some(GpuState {
                surface,
                device,
                queue,
                config,
            });
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m,
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let ctrl_or_cmd =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();
                match event.logical_key {
                    Key::Named(NamedKey::Enter) => {
                        let url = self.address_bar.trim().to_string();
                        if let Ok(html_src) = load_source(&url) {
                            let canvas = render_canvas(
                                &url,
                                &html_src,
                                &self.css_source,
                                self.width,
                                self.height,
                            );
                            self.tabs[self.active_tab] = Tab {
                                url: url.clone(),
                                canvas,
                            };
                            if let Some(w) = &self.window {
                                w.set_title(&format!("Rustium — {url}"));
                                w.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::Backspace) => {
                        self.address_bar.pop();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Tab) if ctrl_or_cmd => {
                        self.active_tab = (self.active_tab + 1) % self.tabs.len();
                        self.address_bar = self.tabs[self.active_tab].url.clone();
                        if let Some(w) = &self.window {
                            w.set_title(&format!(
                                "Rustium — {}",
                                self.tabs[self.active_tab].url
                            ));
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ctrl_or_cmd && ch.eq_ignore_ascii_case("t") => {
                        let blank = render_canvas(
                            "about:blank",
                            "<div>New Tab</div>",
                            &self.css_source,
                            self.width,
                            self.height,
                        );
                        self.tabs.push(Tab {
                            url: "about:blank".to_string(),
                            canvas: blank,
                        });
                        self.active_tab = self.tabs.len() - 1;
                        self.address_bar.clear();
                        if let Some(w) = &self.window {
                            w.set_title("Rustium — about:blank");
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if !ctrl_or_cmd => {
                        self.address_bar.push_str(ch);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.config.width = new_size.width.max(1);
                    gpu.config.height = new_size.height.max(1);
                    gpu.surface.configure(&gpu.device, &gpu.config);
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(gpu) = &self.gpu {
                    if let wgpu::CurrentSurfaceTexture::Success(frame) =
                        gpu.surface.get_current_texture()
                    {
                        let canvas = &self.tabs[self.active_tab].canvas;
                        let w = gpu.config.width.min(canvas.width as u32);
                        let h = gpu.config.height.min(canvas.height as u32);
                        let bgra = gpu.config.format == wgpu::TextureFormat::Bgra8Unorm
                            || gpu.config.format == wgpu::TextureFormat::Bgra8UnormSrgb;
                        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
                        for y in 0..h as usize {
                            for x in 0..w as usize {
                                let px = canvas.pixels[y * canvas.width + x];
                                if bgra {
                                    bytes.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                } else {
                                    bytes.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                }
                            }
                        }
                        gpu.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &frame.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &bytes,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(4 * w),
                                rows_per_image: Some(h),
                            },
                            wgpu::Extent3d {
                                width: w,
                                height: h,
                                depth_or_array_layers: 1,
                            },
                        );
                        gpu.queue.present(frame);
                    }
                }
            }
            _ => {}
        }
    }
}

fn pollster_block<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
            return val;
        }
        std::thread::yield_now();
    }
}

fn run_gui(title: String, canvas: Canvas, css_source: String) -> Result<(), String> {
    let width = canvas.width as f32;
    let height = canvas.height as f32;
    let event_loop = EventLoop::new().map_err(|e| e.to_string())?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = BrowserApp {
        address_bar: title.clone(),
        tabs: vec![Tab { url: title, canvas }],
        active_tab: 0,
        modifiers: Modifiers::default(),
        width,
        height,
        css_source,
        window: None,
        gpu: None,
    };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())
}

fn write_ppm(path: &str, canvas: &Canvas) -> std::io::Result<()> {
    let mut data = format!("P6\n{} {}\n255\n", canvas.width, canvas.height).into_bytes();
    for px in &canvas.pixels {
        data.push(px.r);
        data.push(px.g);
        data.push(px.b);
    }
    fs::write(path, data)
}
