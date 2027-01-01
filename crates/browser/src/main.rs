use std::fs;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustium_base::command_line::CommandLine;
use rustium_base::logging::{log, Level};
use rustium_base::Id;
use rustium_blink::css::Color;
use rustium_blink::image::{self, DecodedImage};
use rustium_blink::layout::{collect_links, layout_tree, Dimensions, Rect};
use rustium_blink::painting::{build_display_list_with_fetcher, Canvas, DisplayCommand};
use rustium_blink::{css, html, style};
use rustium_cc::{Compositor, Layer, LayerTree};
use rustium_content::browser::RenderProcessHost;
use rustium_content::common::RendererToBrowser;
use rustium_net::{fetch_http, fetch_https, HttpRequest};
use rustium_url::Gurl;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

fn main() -> ExitCode {
    let cli = CommandLine::from_env();
    if cli.switch_value("type") == Some("renderer") {
        rustium_content::renderer::run_renderer_stdio();
        return ExitCode::SUCCESS;
    }

    let width: f32 = cli
        .switch_value("width")
        .and_then(|s| s.parse().ok())
        .unwrap_or(800.0);
    let height: f32 = cli
        .switch_value("height")
        .and_then(|s| s.parse().ok())
        .unwrap_or(600.0);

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

    let Some(target) = cli.args().first() else {
        let canvas = render_new_tab(width, height);
        if let Some(out_path) = cli.switch_value("out") {
            let mut full = canvas;
            let bar = draw_chrome_for_snapshot("about:newtab", width, height, Theme::Dark);
            for y in 0..bar.height.min(full.height) {
                for x in 0..bar.width.min(full.width) {
                    full.pixels[y * full.width + x] = bar.pixels[y * bar.width + x];
                }
            }
            if let Err(e) = write_ppm(out_path, &full) {
                log(Level::Error, "browser", &format!("failed to write ppm: {e}"));
                return ExitCode::FAILURE;
            }
            log(Level::Info, "browser", &format!("wrote {out_path}"));
            return ExitCode::SUCCESS;
        }
        if let Err(e) = run_gui("about:newtab".to_string(), canvas, Vec::new(), css_source) {
            log(Level::Error, "browser", &format!("gui error: {e}"));
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    };

    let html_source = match load_source(target) {
        Ok(src) => src,
        Err(err) => {
            log(Level::Error, "browser", &err);
            return ExitCode::FAILURE;
        }
    };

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

    let (canvas, links) = render_page(target, &html_source, &css_source, width, height);

    if let Some(out_path) = cli.switch_value("out") {
        if let Err(e) = write_ppm(out_path, &canvas) {
            log(Level::Error, "browser", &format!("failed to write ppm: {e}"));
            return ExitCode::FAILURE;
        }
        log(Level::Info, "browser", &format!("wrote {out_path}"));
    }

    if cli.has_switch("gui") {
        if let Err(e) = run_gui(target.clone(), canvas, links, css_source) {
            log(Level::Error, "browser", &format!("gui error: {e}"));
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}

fn normalize_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("rustium://")
        || trimmed.starts_with("about:")
        || std::path::Path::new(trimmed).exists()
    {
        trimmed.to_string()
    } else if !trimmed.contains(' ') && trimmed.contains('.') {
        format!("https://{trimmed}")
    } else {
        format!("https://www.google.com/search?q={}", trimmed.replace(' ', "+"))
    }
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

const TAB_BAR_HEIGHT: f32 = 34.0;
const TOOLBAR_HEIGHT: f32 = 38.0;
const BOOKMARKS_HEIGHT: f32 = 28.0;
const CHROME_HEIGHT: f32 = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT + BOOKMARKS_HEIGHT;
const TAB_WIDTH: f32 = 176.0;
const TAB_START_X: f32 = 42.0;

const HISTORY_FILE: &str = ".rustium_history";

fn load_history() -> Vec<String> {
    fs::read_to_string(HISTORY_FILE)
        .ok()
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn record_history(url: &str) {
    if url.starts_with("about:") || url.starts_with("rustium://") {
        return;
    }
    let mut items = load_history();
    if items.last().map(String::as_str) == Some(url) {
        return;
    }
    items.push(url.to_string());
    if items.len() > 200 {
        items.drain(0..items.len() - 200);
    }
    let _ = fs::write(HISTORY_FILE, items.join("\n"));
}

const BOOKMARKS_FILE: &str = ".rustium_bookmarks";

fn load_bookmarks() -> Vec<(String, String)> {
    fs::read_to_string(BOOKMARKS_FILE)
        .ok()
        .map(|s| {
            s.lines()
                .filter_map(|line| {
                    let (label, url) = line.split_once('\t')?;
                    Some((label.to_string(), url.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save_bookmarks(bookmarks: &[(String, String)]) {
    let data: Vec<String> = bookmarks
        .iter()
        .map(|(label, url)| format!("{label}\t{url}"))
        .collect();
    if data.is_empty() {
        let _ = fs::remove_file(BOOKMARKS_FILE);
    } else {
        let _ = fs::write(BOOKMARKS_FILE, data.join("\n"));
    }
}

fn render_page(
    base_url: &str,
    html_source: &str,
    user_css: &str,
    width: f32,
    height: f32,
) -> (Canvas, Vec<(Rect, String)>) {
    let dom = html::parse(html_source);

    let mut combined_css = String::from(
        "html, body, div, p, h1, h2, h3, h4, ul, ol, li, form, header, footer, main, section, nav, article, table, tr, center { display: block; }\n",
    );
    combined_css.push_str(user_css);
    for style_node in dom.find_by_tag("style") {
        combined_css.push('\n');
        combined_css.push_str(&style_node.text_content());
    }

    let stylesheet = css::parse(&combined_css);
    let styled = style::style_tree(&dom, &stylesheet);

    let base_gurl = Gurl::parse(base_url);
    let mut page_display_list = Vec::new();
    let mut links = Vec::new();
    if let Some(root_styled) = styled
        .children
        .iter()
        .find(|n| matches!(n.display(), style::Display::Block))
    {
        let mut viewport = Dimensions::default();
        viewport.content.width = width;
        viewport.content.height = (height - CHROME_HEIGHT).max(0.0);
        let layout_root = layout_tree(root_styled, viewport);
        links = collect_links(&layout_root)
            .into_iter()
            .map(|(rect, href)| {
                let resolved = if href.starts_with("http://") || href.starts_with("https://") {
                    href
                } else if base_gurl.is_valid() {
                    base_gurl.resolve(&href).spec().to_string()
                } else {
                    href
                };
                (rect, resolved)
            })
            .collect();

        page_display_list = build_display_list_with_fetcher(&layout_root, |src| {
            let resolved = if src.starts_with("http://") || src.starts_with("https://") {
                src.to_string()
            } else if base_gurl.is_valid() {
                base_gurl.resolve(src).spec().to_string()
            } else {
                src.to_string()
            };
            if resolved.starts_with("https://") {
                fetch_https(&resolved).ok().map(|r| r.body)
            } else if resolved.starts_with("http://") {
                fetch_http(&HttpRequest::get(Gurl::parse(&resolved)))
                    .ok()
                    .map(|r| r.body)
            } else {
                fs::read(&resolved).ok()
            }
        });
    }

    let mut page_layer = Layer::new(Id(2), page_display_list);
    page_layer.offset_y = CHROME_HEIGHT;

    let mut root = Layer::new(Id(1), Vec::new());
    root.children.push(page_layer);

    (
        Compositor::composite(&LayerTree { root }, width as usize, height as usize),
        links,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Theme {
    Dark,
    MaterialTeal,
    MaterialBlue,
    Light,
}

impl Theme {
    const ALL: [Theme; 4] = [
        Theme::Dark,
        Theme::MaterialTeal,
        Theme::MaterialBlue,
        Theme::Light,
    ];

    fn label(self) -> &'static str {
        match self {
            Theme::Dark => "Dark (Default)",
            Theme::MaterialTeal => "Material Teal",
            Theme::MaterialBlue => "Material Blue",
            Theme::Light => "Light",
        }
    }

    fn tab_strip_bg(self) -> Color {
        match self {
            Theme::Dark => Color { r: 25, g: 26, b: 26, a: 255 },
            Theme::MaterialTeal => Color { r: 16, g: 31, b: 29, a: 255 },
            Theme::MaterialBlue => Color { r: 20, g: 27, b: 38, a: 255 },
            Theme::Light => Color { r: 222, g: 225, b: 230, a: 255 },
        }
    }

    fn toolbar_bg(self) -> Color {
        match self {
            Theme::Dark => Color { r: 33, g: 34, b: 35, a: 255 },
            Theme::MaterialTeal => Color { r: 25, g: 45, b: 41, a: 255 },
            Theme::MaterialBlue => Color { r: 30, g: 40, b: 56, a: 255 },
            Theme::Light => Color { r: 255, g: 255, b: 255, a: 255 },
        }
    }

    fn hover_bg(self) -> Color {
        match self {
            Theme::Dark => Color { r: 48, g: 49, b: 52, a: 255 },
            Theme::MaterialTeal => Color { r: 40, g: 68, b: 62, a: 255 },
            Theme::MaterialBlue => Color { r: 44, g: 58, b: 78, a: 255 },
            Theme::Light => Color { r: 232, g: 234, b: 237, a: 255 },
        }
    }

    fn text_primary(self) -> Color {
        match self {
            Theme::Light => Color { r: 32, g: 33, b: 36, a: 255 },
            _ => Color { r: 232, g: 234, b: 237, a: 255 },
        }
    }

    fn text_muted(self) -> Color {
        match self {
            Theme::Light => Color { r: 95, g: 99, b: 104, a: 255 },
            _ => Color { r: 154, g: 160, b: 166, a: 255 },
        }
    }

    fn accent(self) -> Color {
        match self {
            Theme::Dark => Color { r: 138, g: 180, b: 248, a: 255 },
            Theme::MaterialTeal => Color { r: 120, g: 213, b: 200, a: 255 },
            Theme::MaterialBlue => Color { r: 138, g: 180, b: 248, a: 255 },
            Theme::Light => Color { r: 26, g: 115, b: 232, a: 255 },
        }
    }

    fn icon_hex(self) -> &'static str {
        match self {
            Theme::Light => "#202124",
            _ => "#e8eaed",
        }
    }
}

fn render_internal_page(
    url: &str,
    width: f32,
    height: f32,
    theme: Theme,
    history: &[String],
) -> Canvas {
    let w = width as usize;
    let h = height as usize;
    let mut canvas = Canvas::new(w, h);
    let bg = theme.tab_strip_bg();
    let card_bg = theme.toolbar_bg();
    let border = theme.hover_bg();
    let fg = theme.text_primary();
    let muted = theme.text_muted();
    let accent = theme.accent();

    canvas.paint_item(&DisplayCommand::SolidColor(
        bg,
        Rect {
            x: 0.0,
            y: CHROME_HEIGHT,
            width,
            height: (height - CHROME_HEIGHT).max(0.0),
        },
    ));

    let sidebar_w = 190.0_f32;
    canvas.paint_item(&DisplayCommand::SolidColor(
        border,
        Rect {
            x: sidebar_w,
            y: CHROME_HEIGHT,
            width: 1.0,
            height: (height - CHROME_HEIGHT).max(0.0),
        },
    ));

    let title = match url {
        "rustium://history" => "History",
        "rustium://downloads" => "Downloads",
        "rustium://bookmarks" => "Bookmarks",
        "rustium://extensions" => "Extensions",
        "rustium://about" => "About Rustium",
        _ => "Settings",
    };
    canvas.paint_item(&DisplayCommand::DrawText(
        title.to_string(),
        fg,
        Rect { x: 24.0, y: CHROME_HEIGHT + 22.0, width: 150.0, height: 20.0 },
    ));

    let sidebar_items = [
        ("Appearance", url == "rustium://settings"),
        ("History", url == "rustium://history"),
        ("Downloads", url == "rustium://downloads"),
        ("Bookmarks", url == "rustium://bookmarks"),
        ("Extensions", url == "rustium://extensions"),
        ("About Rustium", url == "rustium://about"),
    ];
    for (i, (label, active)) in sidebar_items.iter().enumerate() {
        let sy = CHROME_HEIGHT + 58.0 + i as f32 * 34.0;
        if *active {
            fill_rounded_rect(
                &mut canvas,
                Rect { x: 12.0, y: sy, width: sidebar_w - 24.0, height: 28.0 },
                14.0,
                border,
            );
        }
        canvas.paint_item(&DisplayCommand::DrawText(
            (*label).to_string(),
            if *active { accent } else { fg },
            Rect { x: 26.0, y: sy + 7.0, width: 140.0, height: 16.0 },
        ));
        if *label == "Extensions" {
            let ext_hex = if *active { "#8ab4f8" } else { "#9aa0a6" };
            let ext_svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="{ext_hex}"><path d="M19 19H5V5h7V3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14c1.1 0 2-.9 2-2v-7h-2v7zM14 3v2h3.59l-9.83 9.83 1.41 1.41L19 6.41V10h2V3h-7z"/></svg>"##
            );
            blit_svg(&mut canvas, sidebar_w - 34.0, sy + 7.0, ext_svg.as_bytes());
        }
    }

    let card_x = sidebar_w + 36.0;
    let card_y = CHROME_HEIGHT + 56.0;
    let card_w = (width - card_x - 36.0).max(240.0);

    match url {
        "rustium://history" => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "Browsing history".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let global_hist = load_history();
            let list = if global_hist.is_empty() {
                history
            } else {
                global_hist.as_slice()
            };
            let rows = list.len().max(1).min(12);
            let card_h = rows as f32 * 36.0 + 16.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            if list.is_empty() {
                canvas.paint_item(&DisplayCommand::DrawText(
                    "No visited pages yet".to_string(),
                    muted,
                    Rect { x: card_x + 16.0, y: card_y + 16.0, width: card_w - 32.0, height: 16.0 },
                ));
            } else {
                for (i, item) in list.iter().rev().take(12).enumerate() {
                    let ry = card_y + 10.0 + i as f32 * 36.0;
                    canvas.paint_item(&DisplayCommand::DrawText(
                        item.clone(),
                        fg,
                        Rect { x: card_x + 16.0, y: ry + 8.0, width: card_w - 32.0, height: 16.0 },
                    ));
                    if i + 1 < rows {
                        canvas.paint_item(&DisplayCommand::SolidColor(
                            border,
                            Rect { x: card_x + 16.0, y: ry + 34.0, width: card_w - 32.0, height: 1.0 },
                        ));
                    }
                }
            }
        }
        "rustium://downloads" => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "Downloads".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let card_h = 64.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            canvas.paint_item(&DisplayCommand::DrawText(
                "No downloads yet".to_string(),
                muted,
                Rect { x: card_x + 16.0, y: card_y + 22.0, width: card_w - 32.0, height: 16.0 },
            ));
        }
        "rustium://bookmarks" => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "Bookmarks".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let bookmarks = load_bookmarks();
            let rows = bookmarks.len().max(1).min(12);
            let card_h = rows as f32 * 36.0 + 16.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            if bookmarks.is_empty() {
                canvas.paint_item(&DisplayCommand::DrawText(
                    "No bookmarks yet — click the star icon in the address bar".to_string(),
                    muted,
                    Rect { x: card_x + 16.0, y: card_y + 16.0, width: card_w - 32.0, height: 16.0 },
                ));
            } else {
                for (i, (label, bm_url)) in bookmarks.iter().take(12).enumerate() {
                    let ry = card_y + 10.0 + i as f32 * 36.0;
                    canvas.paint_item(&DisplayCommand::DrawText(
                        format!("{label}  —  {bm_url}"),
                        fg,
                        Rect { x: card_x + 16.0, y: ry + 8.0, width: card_w - 32.0, height: 16.0 },
                    ));
                    if i + 1 < rows {
                        canvas.paint_item(&DisplayCommand::SolidColor(
                            border,
                            Rect { x: card_x + 16.0, y: ry + 34.0, width: card_w - 32.0, height: 1.0 },
                        ));
                    }
                }
            }
        }
        "rustium://extensions" => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "Extensions".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let card_h = 64.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            canvas.paint_item(&DisplayCommand::DrawText(
                "No extensions installed".to_string(),
                muted,
                Rect { x: card_x + 16.0, y: card_y + 22.0, width: card_w - 32.0, height: 16.0 },
            ));
        }
        "rustium://about" => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "About Rustium".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let card_h = 124.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            for (i, line) in [
                "Rustium 0.1.0 (Rust browser engine)",
                "Renderer: blink + v8 + cc (sandboxed child mode)",
                "Graphics: winit + wgpu + fontdue + image + resvg",
                "Network: HTTP/1.1 + reqwest/rustls HTTPS & HTTP/2",
            ]
            .iter()
            .enumerate()
            {
                canvas.paint_item(&DisplayCommand::DrawText(
                    (*line).to_string(),
                    if i == 0 { fg } else { muted },
                    Rect { x: card_x + 16.0, y: card_y + 18.0 + i as f32 * 26.0, width: card_w - 32.0, height: 16.0 },
                ));
            }
        }
        _ => {
            canvas.paint_item(&DisplayCommand::DrawText(
                "Appearance".to_string(),
                fg,
                Rect { x: card_x, y: CHROME_HEIGHT + 24.0, width: card_w, height: 20.0 },
            ));
            let card_h = Theme::ALL.len() as f32 * 40.0 + 8.0;
            fill_rounded_rect(&mut canvas, Rect { x: card_x, y: card_y, width: card_w, height: card_h }, 10.0, border);
            fill_rounded_rect(&mut canvas, Rect { x: card_x + 1.0, y: card_y + 1.0, width: card_w - 2.0, height: card_h - 2.0 }, 9.0, card_bg);
            for (i, t) in Theme::ALL.iter().enumerate() {
                let ry = card_y + 4.0 + i as f32 * 40.0;
                if *t == theme {
                    fill_rounded_rect(
                        &mut canvas,
                        Rect { x: card_x + 16.0, y: ry + 15.0, width: 10.0, height: 10.0 },
                        5.0,
                        accent,
                    );
                } else {
                    fill_rounded_rect(
                        &mut canvas,
                        Rect { x: card_x + 16.0, y: ry + 15.0, width: 10.0, height: 10.0 },
                        5.0,
                        border,
                    );
                }
                canvas.paint_item(&DisplayCommand::DrawText(
                    t.label().to_string(),
                    fg,
                    Rect { x: card_x + 36.0, y: ry + 12.0, width: card_w - 52.0, height: 16.0 },
                ));
                if i + 1 < Theme::ALL.len() {
                    canvas.paint_item(&DisplayCommand::SolidColor(
                        border,
                        Rect { x: card_x + 16.0, y: ry + 39.0, width: card_w - 32.0, height: 1.0 },
                    ));
                }
            }
        }
    }

    canvas
}

fn rustium_logo() -> Option<&'static DecodedImage> {
    static LOGO: std::sync::OnceLock<Option<DecodedImage>> = std::sync::OnceLock::new();
    LOGO.get_or_init(|| image::decode(include_bytes!("../../../docs/logo.png")).ok())
        .as_ref()
}

fn render_new_tab(width: f32, height: f32) -> Canvas {
    render_new_tab_themed(width, height, Theme::Dark)
}

fn render_new_tab_themed(width: f32, height: f32, theme: Theme) -> Canvas {
    let w = width as usize;
    let h = height as usize;
    let mut canvas = Canvas::new(w, h);
    let bg = theme.tab_strip_bg();
    let fg = match theme {
        Theme::Dark => Color { r: 95, g: 99, b: 104, a: 255 },
        Theme::MaterialTeal => Color { r: 120, g: 213, b: 200, a: 255 },
        Theme::MaterialBlue => Color { r: 138, g: 180, b: 248, a: 255 },
        Theme::Light => Color { r: 189, g: 193, b: 198, a: 255 },
    };
    canvas.paint_item(&DisplayCommand::SolidColor(
        bg,
        Rect {
            x: 0.0,
            y: CHROME_HEIGHT,
            width,
            height: (height - CHROME_HEIGHT).max(0.0),
        },
    ));

    let label = "Rustium";
    let page_h = (height - CHROME_HEIGHT).max(0.0);
    let logo_size = 56usize;
    let logo_x = (width - logo_size as f32) * 0.5;
    let logo_y = CHROME_HEIGHT + page_h * 0.5 - 78.0;
    if let Some(logo) = rustium_logo() {
        blit_image_scaled(&mut canvas, logo, logo_x, logo_y, logo_size);
    }

    if let Some(font) = rustium_blink::font::system_font() {
        let px_size = 64.0_f32;
        let text_w: f32 = label
            .chars()
            .map(|ch| font.metrics(ch, px_size).advance_width)
            .sum();
        let mut cursor_x = (width - text_w) * 0.5;
        let baseline_y = CHROME_HEIGHT + page_h * 0.5 + 36.0;
        for ch in label.chars() {
            let (metrics, bitmap) = font.rasterize(ch, px_size);
            let gx = (cursor_x + metrics.xmin as f32) as isize;
            let gy = (baseline_y - metrics.height as f32 - metrics.ymin as f32) as isize;
            for row in 0..metrics.height {
                let y = gy + row as isize;
                if y < CHROME_HEIGHT as isize || y as usize >= h {
                    continue;
                }
                for col in 0..metrics.width {
                    let x = gx + col as isize;
                    if x < 0 || x as usize >= w {
                        continue;
                    }
                    let alpha = bitmap[row * metrics.width + col] as f32 / 255.0;
                    if alpha > 0.0 {
                        let idx = y as usize * w + x as usize;
                        let dst = canvas.pixels[idx];
                        let blend = |f: u8, b: u8| -> u8 {
                            ((f as f32 * alpha) + (b as f32 * (1.0 - alpha)))
                                .round()
                                .clamp(0.0, 255.0) as u8
                        };
                        canvas.pixels[idx] = Color {
                            r: blend(fg.r, dst.r),
                            g: blend(fg.g, dst.g),
                            b: blend(fg.b, dst.b),
                            a: 255,
                        };
                    }
                }
            }
            cursor_x += metrics.advance_width;
        }
    } else {
        canvas.paint_item(&DisplayCommand::DrawText(
            label.to_string(),
            fg,
            Rect {
                x: (width - 42.0) * 0.5,
                y: CHROME_HEIGHT + page_h * 0.5,
                width: 80.0,
                height: 20.0,
            },
        ));
    }

    canvas
}

fn render_canvas(title: &str, html_source: &str, css_source: &str, width: f32, height: f32) -> Canvas {
    render_page(title, html_source, css_source, width, height).0
}

fn fill_rounded_rect_alpha(canvas: &mut Canvas, rect: Rect, radius: f32, color: Color) {
    let x0 = (rect.x.floor().max(0.0) as usize).min(canvas.width);
    let y0 = (rect.y.floor().max(0.0) as usize).min(canvas.height);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as usize).min(canvas.width);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as usize).min(canvas.height);
    let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let cx = (rect.x + r).max(px.min(rect.x + rect.width - r));
            let cy = (rect.y + r).max(py.min(rect.y + rect.height - r));
            let dx = px - cx;
            let dy = py - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = y * canvas.width + x;
                let dst = canvas.pixels[idx];
                if dst.a == 0 {
                    canvas.pixels[idx] = Color {
                        r: color.r,
                        g: color.g,
                        b: color.b,
                        a: (cov * 255.0).round().clamp(0.0, 255.0) as u8,
                    };
                } else {
                    let blend = |fg: u8, bg: u8| -> u8 {
                        (fg as f32 * cov + bg as f32 * (1.0 - cov))
                            .round()
                            .clamp(0.0, 255.0) as u8
                    };
                    canvas.pixels[idx] = Color {
                        r: blend(color.r, dst.r),
                        g: blend(color.g, dst.g),
                        b: blend(color.b, dst.b),
                        a: 255,
                    };
                }
            }
        }
    }
}

fn new_transparent_canvas(width: usize, height: usize) -> Canvas {
    Canvas {
        pixels: vec![Color { r: 0, g: 0, b: 0, a: 0 }; width * height],
        width,
        height,
    }
}

fn fill_rounded_rect(canvas: &mut Canvas, rect: Rect, radius: f32, color: Color) {
    let x0 = (rect.x.floor().max(0.0) as usize).min(canvas.width);
    let y0 = (rect.y.floor().max(0.0) as usize).min(canvas.height);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as usize).min(canvas.width);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as usize).min(canvas.height);
    let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let cx = (rect.x + r).max(px.min(rect.x + rect.width - r));
            let cy = (rect.y + r).max(py.min(rect.y + rect.height - r));
            let dx = px - cx;
            let dy = py - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = y * canvas.width + x;
                let dst = canvas.pixels[idx];
                let blend = |fg: u8, bg: u8| -> u8 {
                    (fg as f32 * cov + bg as f32 * (1.0 - cov))
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                canvas.pixels[idx] = Color {
                    r: blend(color.r, dst.r),
                    g: blend(color.g, dst.g),
                    b: blend(color.b, dst.b),
                    a: 255,
                };
            }
        }
    }
}

fn fill_top_rounded_rect(canvas: &mut Canvas, rect: Rect, radius: f32, color: Color) {
    let x0 = (rect.x.floor().max(0.0) as usize).min(canvas.width);
    let y0 = (rect.y.floor().max(0.0) as usize).min(canvas.height);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as usize).min(canvas.width);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as usize).min(canvas.height);
    let r = radius.min(rect.width * 0.5).min(rect.height).max(0.0);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let cov = if py < rect.y + r && (px < rect.x + r || px > rect.x + rect.width - r) {
                let cx = if px < rect.x + r {
                    rect.x + r
                } else {
                    rect.x + rect.width - r
                };
                let cy = rect.y + r;
                let dx = px - cx;
                let dy = py - cy;
                (r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if cov > 0.0 {
                let idx = y * canvas.width + x;
                let dst = canvas.pixels[idx];
                let blend = |fg: u8, bg: u8| -> u8 {
                    (fg as f32 * cov + bg as f32 * (1.0 - cov))
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                canvas.pixels[idx] = Color {
                    r: blend(color.r, dst.r),
                    g: blend(color.g, dst.g),
                    b: blend(color.b, dst.b),
                    a: 255,
                };
            }
        }
    }
}

fn fetch_favicon(base_url: &str, html_source: &str) -> Option<DecodedImage> {
    let base = Gurl::parse(base_url);
    if !base.is_valid() || !(base.scheme() == "http" || base.scheme() == "https") {
        return None;
    }
    let dom = html::parse(html_source);
    let mut candidate = None;
    for link in dom.find_by_tag("link") {
        if let Some(el) = link.as_element() {
            let rel = el.attr("rel").unwrap_or("").to_ascii_lowercase();
            if rel.contains("icon") {
                if let Some(href) = el.attr("href") {
                    candidate = Some(if href.starts_with("http://") || href.starts_with("https://") {
                        href.to_string()
                    } else {
                        base.resolve(href).spec().to_string()
                    });
                    break;
                }
            }
        }
    }
    let url = candidate.unwrap_or_else(|| base.resolve("/favicon.ico").spec().to_string());
    let bytes = if url.starts_with("https://") {
        fetch_https(&url).ok().map(|r| r.body)?
    } else {
        fetch_http(&HttpRequest::get(Gurl::parse(&url))).ok().map(|r| r.body)?
    };
    image::decode(&bytes).ok()
}

fn blit_image_scaled(canvas: &mut Canvas, img: &DecodedImage, x: f32, y: f32, target: usize) {
    if img.width == 0 || img.height == 0 || target == 0 {
        return;
    }
    let bx = x as usize;
    let by = y as usize;
    let sx_scale = (img.width as f32 - 1.0).max(0.0) / (target as f32 - 1.0).max(1.0);
    let sy_scale = (img.height as f32 - 1.0).max(0.0) / (target as f32 - 1.0).max(1.0);
    let sample = |ix: usize, iy: usize| -> Color {
        img.pixels[iy.min(img.height - 1) * img.width + ix.min(img.width - 1)]
    };

    for dy in 0..target {
        let py = by + dy;
        if py >= canvas.height {
            break;
        }
        let fy = dy as f32 * sy_scale;
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(img.height - 1);
        let wy = fy - y0 as f32;
        for dx in 0..target {
            let px = bx + dx;
            if px >= canvas.width {
                break;
            }
            let fx = dx as f32 * sx_scale;
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(img.width - 1);
            let wx = fx - x0 as f32;

            let p00 = sample(x0, y0);
            let p10 = sample(x1, y0);
            let p01 = sample(x0, y1);
            let p11 = sample(x1, y1);

            let bilerp = |a: u8, b: u8, c: u8, d: u8| -> f32 {
                let top = a as f32 * (1.0 - wx) + b as f32 * wx;
                let bot = c as f32 * (1.0 - wx) + d as f32 * wx;
                top * (1.0 - wy) + bot * wy
            };

            let src_a = bilerp(p00.a, p10.a, p01.a, p11.a) / 255.0;
            if src_a > 0.001 {
                let src_r = bilerp(p00.r, p10.r, p01.r, p11.r);
                let src_g = bilerp(p00.g, p10.g, p01.g, p11.g);
                let src_b = bilerp(p00.b, p10.b, p01.b, p11.b);
                let idx = py * canvas.width + px;
                let dst = canvas.pixels[idx];
                let blend = |fg: f32, bg: u8| -> u8 {
                    (fg * src_a + bg as f32 * (1.0 - src_a))
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                canvas.pixels[idx] = Color {
                    r: blend(src_r, dst.r),
                    g: blend(src_g, dst.g),
                    b: blend(src_b, dst.b),
                    a: 255,
                };
            }
        }
    }
}

fn blit_svg(canvas: &mut Canvas, x: f32, y: f32, svg: &[u8]) {
    if let Ok(img) = rustium_blink::image::decode_svg(svg) {
        canvas.paint_item(&DisplayCommand::DrawImage(
            img,
            Rect {
                x,
                y,
                width: 16.0,
                height: 16.0,
            },
        ));
    }
}

fn draw_chrome_for_snapshot(url: &str, width: f32, height: f32, theme: Theme) -> Canvas {
    let tab = Tab::new(url.to_string(), Canvas::new(1, 1), Vec::new());
    let app = BrowserApp {
        tabs: vec![tab],
        active_tab: 0,
        theme,
        settings_open: false,
        site_info_open: false,
        restore_urls: Vec::new(),
        address_bar: if url == "about:newtab" {
            String::new()
        } else {
            url.to_string()
        },
        address_focused: false,
        cursor_idx: 0,
        sel_anchor: None,
        dragging_omnibox: false,
        cursor_visible: false,
        last_blink: Instant::now(),
        cursor_pos: (0.0, 0.0),
        in_chrome_hover: false,
        chrome_dirty: false,
        chrome_cache: None,
        upload_buf: Vec::new(),
        scroll_y: 0.0,
        modifiers: Modifiers::default(),
        bookmarks: Vec::new(),
        width,
        height,
        css_source: String::new(),
        window: None,
        gpu: None,
    };
    draw_chrome(&app)
}

fn draw_chrome(app: &BrowserApp) -> Canvas {
    let w = app.width as usize;
    let h = CHROME_HEIGHT as usize;
    let mut bar = Canvas::new(w, h);

    let scale = app
        .window
        .as_ref()
        .map(|win| win.scale_factor())
        .unwrap_or(1.0);
    let hover_x = (app.cursor_pos.0 / scale) as f32;
    let hover_y = (app.cursor_pos.1 / scale) as f32;

    let theme = app.theme;
    let tab_strip_bg = theme.tab_strip_bg();
    let active_tab_bg = theme.toolbar_bg();
    let inactive_tab_bg = theme.tab_strip_bg();
    let hover_bg = theme.hover_bg();
    let tab_hover_bg = theme.hover_bg();
    let toolbar_bg = theme.toolbar_bg();
    let omnibox_bg = theme.tab_strip_bg();
    let omnibox_border = if app.address_focused {
        theme.accent()
    } else {
        theme.hover_bg()
    };
    let divider = theme.hover_bg();
    let text_dark = theme.text_primary();
    let text_muted = theme.text_muted();
    let https_green = Color { r: 129, g: 201, b: 149, a: 255 };
    let accent_blue = theme.accent();

    bar.paint_item(&DisplayCommand::SolidColor(
        tab_strip_bg,
        Rect { x: 0.0, y: 0.0, width: app.width, height: TAB_BAR_HEIGHT },
    ));

    let tab_search_x = 10.0;
    let tab_search_hovered =
        hover_y < TAB_BAR_HEIGHT && (tab_search_x..=tab_search_x + 24.0).contains(&hover_x);
    fill_rounded_rect(
        &mut bar,
        Rect { x: tab_search_x, y: 6.0, width: 24.0, height: 22.0 },
        11.0,
        if tab_search_hovered { hover_bg } else { active_tab_bg },
    );
    let chevron_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z"/></svg>"##;
    blit_svg(&mut bar, tab_search_x + 4.0, 9.0, chevron_svg);

    for (i, tab) in app.tabs.iter().enumerate() {
        let tx = TAB_START_X + i as f32 * (TAB_WIDTH + 4.0);
        let is_hovered = hover_y < TAB_BAR_HEIGHT && hover_x >= tx && hover_x <= tx + TAB_WIDTH;
        let bg = if i == app.active_tab {
            active_tab_bg
        } else if is_hovered {
            tab_hover_bg
        } else {
            inactive_tab_bg
        };
        let fg = if i == app.active_tab { text_dark } else { text_muted };
        fill_top_rounded_rect(
            &mut bar,
            Rect { x: tx, y: 6.0, width: TAB_WIDTH, height: TAB_BAR_HEIGHT - 6.0 },
            8.0,
            bg,
        );

        if let Some(ref fav) = tab.favicon {
            blit_image_scaled(&mut bar, fav, tx + 10.0, 13.0, 14);
        } else if (tab.url == "about:newtab"
            || tab.url == "about:blank"
            || tab.url.starts_with("rustium://"))
            && rustium_logo().is_some()
        {
            if let Some(logo) = rustium_logo() {
                blit_image_scaled(&mut bar, logo, tx + 10.0, 13.0, 14);
            }
        } else {
            let dot_color = if tab.url.starts_with("https://") {
                accent_blue
            } else {
                text_muted
            };
            fill_rounded_rect(
                &mut bar,
                Rect { x: tx + 11.0, y: 16.0, width: 8.0, height: 8.0 },
                4.0,
                dot_color,
            );
        }

        let label: String = match tab.url.as_str() {
            "about:newtab" | "about:blank" => "New Tab".to_string(),
            "rustium://settings" => "Settings".to_string(),
            "rustium://history" => "History".to_string(),
            "rustium://downloads" => "Downloads".to_string(),
            "rustium://bookmarks" => "Bookmarks".to_string(),
            "rustium://extensions" => "Extensions".to_string(),
            "rustium://about" => "About Rustium".to_string(),
            u => u
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .chars()
                .take(15)
                .collect(),
        };
        bar.paint_item(&DisplayCommand::DrawText(
            label,
            fg,
            Rect { x: tx + 28.0, y: 12.0, width: TAB_WIDTH - 52.0, height: 16.0 },
        ));

        let cx = tx + TAB_WIDTH - 22.0;
        if is_hovered && hover_x >= cx - 2.0 && hover_x <= cx + 16.0 {
            fill_rounded_rect(
                &mut bar,
                Rect { x: cx - 3.0, y: 11.0, width: 18.0, height: 18.0 },
                9.0,
                hover_bg,
            );
        }
        let close_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>"##;
        blit_svg(&mut bar, cx - 2.0, 12.0, close_svg);
    }

    let plus_x = TAB_START_X + app.tabs.len() as f32 * (TAB_WIDTH + 4.0) + 4.0;
    let plus_hovered = hover_y < TAB_BAR_HEIGHT && hover_x >= plus_x && hover_x <= plus_x + 24.0;
    if plus_hovered {
        fill_rounded_rect(
            &mut bar,
            Rect { x: plus_x, y: 8.0, width: 22.0, height: 22.0 },
            11.0,
            hover_bg,
        );
    }
    let plus_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#e8eaed"><path d="M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z"/></svg>"##;
    blit_svg(&mut bar, plus_x + 3.0, 11.0, plus_svg);

    bar.paint_item(&DisplayCommand::SolidColor(
        toolbar_bg,
        Rect { x: 0.0, y: TAB_BAR_HEIGHT, width: app.width, height: TOOLBAR_HEIGHT + BOOKMARKS_HEIGHT },
    ));

    let active = &app.tabs[app.active_tab];
    let enabled_hex = theme.icon_hex();
    let back_hex = if active.can_go_back() { enabled_hex } else { "#5f6368" };
    let fwd_hex = if active.can_go_forward() { enabled_hex } else { "#5f6368" };

    let back_svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="{back_hex}"><path d="M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z"/></svg>"##
    );
    let fwd_svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="{fwd_hex}"><path d="M12 4l-1.41 1.41L16.17 11H4v2h12.17l-5.58 5.59L12 20l8-8z"/></svg>"##
    );
    let reload_svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="{enabled_hex}"><path d="M17.65 6.35A7.958 7.958 0 0 0 12 4c-4.42 0-7.99 3.58-7.99 8s3.57 8 7.99 8c3.73 0 6.84-2.55 7.73-6h-2.08A5.99 5.99 0 0 1 12 18c-3.31 0-6-2.69-6-6s2.69-6 6-6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z"/></svg>"##
    );

    for (bx, svg, enabled) in [
        (10.0, back_svg.as_bytes(), active.can_go_back()),
        (36.0, fwd_svg.as_bytes(), active.can_go_forward()),
        (62.0, reload_svg.as_bytes(), true),
    ] {
        if enabled
            && (TAB_BAR_HEIGHT..TAB_BAR_HEIGHT + TOOLBAR_HEIGHT).contains(&hover_y)
            && hover_x >= bx
            && hover_x <= bx + 24.0
        {
            fill_rounded_rect(
                &mut bar,
                Rect { x: bx, y: TAB_BAR_HEIGHT + 7.0, width: 24.0, height: 24.0 },
                12.0,
                hover_bg,
            );
        }
        blit_svg(&mut bar, bx + 4.0, TAB_BAR_HEIGHT + 11.0, svg);
    }

    let ox = 96.0;
    let oy = TAB_BAR_HEIGHT + 5.0;
    let ow = (app.width - ox - 74.0).max(80.0);
    let oh = TOOLBAR_HEIGHT - 10.0;

    fill_rounded_rect(
        &mut bar,
        Rect { x: ox, y: oy, width: ow, height: oh },
        oh * 0.5,
        omnibox_border,
    );
    fill_rounded_rect(
        &mut bar,
        Rect { x: ox + 1.5, y: oy + 1.5, width: ow - 3.0, height: oh - 3.0 },
        (oh - 3.0) * 0.5,
        omnibox_bg,
    );

    let active_tab = &app.tabs[app.active_tab];
    let is_empty = app.address_bar.is_empty();
    let is_secure = !is_empty && active_tab.is_secure && app.address_bar == active_tab.url;
    let lock_hex = if is_secure { "#81c995" } else { "#9aa0a6" };
    let lock_svg = if is_empty {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M15.5 14h-.79l-.28-.27A6.471 6.471 0 0 0 16 9.5 6.5 6.5 0 1 0 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z"/></svg>"##.to_string()
    } else if is_secure {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="{lock_hex}"><path d="M18 8h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm-6 9c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2zm3.1-9H8.9V6c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2z"/></svg>"##
        )
    } else {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="{lock_hex}"><path d="M12 17c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm6-9h-1V6c0-2.76-2.24-5-5-5-2.28 0-4.27 1.54-4.84 3.75-.14.54.18 1.08.72 1.22.53.14 1.08-.18 1.22-.72C9.44 3.93 10.63 3 12 3c1.65 0 3 1.35 3 3v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm0 12H6V10h12v10z"/></svg>"##
        )
    };
    blit_svg(&mut bar, ox + 10.0, oy + 7.0, lock_svg.as_bytes());
    let _ = https_green;

    let star_x = ox + ow - 26.0;
    let is_bookmarked = !active_tab.url.starts_with("about:")
        && app.bookmarks.iter().any(|(_, u)| u == &active_tab.url);
    let star_svg = if is_bookmarked {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#fdd663"><path d="M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z"/></svg>"##
    } else {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="#9aa0a6" stroke-width="2" stroke-linejoin="round"><path d="M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z"/></svg>"##
    };
    if !is_empty {
        blit_svg(&mut bar, star_x, oy + 7.0, star_svg.as_bytes());
    }

    let avatar_x = app.width - 62.0;
    fill_rounded_rect(
        &mut bar,
        Rect { x: avatar_x, y: TAB_BAR_HEIGHT + 9.0, width: 20.0, height: 20.0 },
        10.0,
        Color { r: 60, g: 64, b: 67, a: 255 },
    );
    bar.paint_item(&DisplayCommand::DrawText(
        "R".to_string(),
        text_dark,
        Rect { x: avatar_x + 5.5, y: TAB_BAR_HEIGHT + 12.0, width: 12.0, height: 14.0 },
    ));

    let menu_x = app.width - 34.0;
    if (TAB_BAR_HEIGHT..TAB_BAR_HEIGHT + TOOLBAR_HEIGHT).contains(&hover_y)
        && hover_x >= menu_x
        && hover_x <= menu_x + 24.0
    {
        fill_rounded_rect(
            &mut bar,
            Rect { x: menu_x, y: TAB_BAR_HEIGHT + 7.0, width: 24.0, height: 24.0 },
            12.0,
            hover_bg,
        );
    }
    let dots_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="#e8eaed"><circle cx="12" cy="5" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="12" cy="19" r="2"/></svg>"##;
    blit_svg(&mut bar, menu_x + 4.0, TAB_BAR_HEIGHT + 11.0, dots_svg);

    let text_x = ox + 30.0;

    if let Some((sel_start, sel_end)) = app.selection_range() {
        let sx0 = text_x + measure_prefix(&app.address_bar, sel_start);
        let sx1 = text_x + measure_prefix(&app.address_bar, sel_end);
        let sel_bg = Color { r: 58, g: 82, b: 122, a: 255 };
        fill_rounded_rect(
            &mut bar,
            Rect {
                x: sx0,
                y: oy + 4.0,
                width: (sx1 - sx0).max(1.0),
                height: oh - 8.0,
            },
            3.0,
            sel_bg,
        );
    }

    if is_empty {
        bar.paint_item(&DisplayCommand::DrawText(
            "Search or type a URL".to_string(),
            text_muted,
            Rect { x: text_x, y: oy + 6.0, width: ow - 36.0, height: 16.0 },
        ));
    } else {
        bar.paint_item(&DisplayCommand::DrawText(
            app.address_bar.clone(),
            text_dark,
            Rect { x: text_x, y: oy + 6.0, width: ow - 36.0, height: 16.0 },
        ));
    }

    if app.address_focused && app.cursor_visible {
        let cx = (text_x + measure_prefix(&app.address_bar, app.cursor_idx))
            .min(ox + ow - 8.0);
        bar.paint_item(&DisplayCommand::SolidColor(
            text_dark,
            Rect { x: cx, y: oy + 6.0, width: 1.5, height: oh - 12.0 },
        ));
    }

    let bm_y = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT;
    let apps_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M4 8h4V4H4v4zm6 12h4v-4h-4v4zm-6 0h4v-4H4v4zm0-6h4v-4H4v4zm6 0h4v-4h-4v4zm6-10v4h4V4h-4zm-6 4h4V4h-4v4zm6 6h4v-4h-4v4zm0 6h4v-4h-4v4z"/></svg>"##;
    blit_svg(&mut bar, 12.0, bm_y + 6.0, apps_svg);
    bar.paint_item(&DisplayCommand::SolidColor(
        divider,
        Rect { x: 34.0, y: bm_y + 6.0, width: 1.0, height: 14.0 },
    ));
    for (i, (label, _)) in app.bookmarks.iter().enumerate() {
        let bx = 46.0 + i as f32 * 82.0;
        let hovered = (bm_y..CHROME_HEIGHT).contains(&hover_y) && hover_x >= bx && hover_x <= bx + 74.0;
        if hovered {
            fill_rounded_rect(
                &mut bar,
                Rect { x: bx - 4.0, y: bm_y + 2.0, width: 76.0, height: 22.0 },
                11.0,
                hover_bg,
            );
        }
        bar.paint_item(&DisplayCommand::DrawText(
            label.clone(),
            text_dark,
            Rect { x: bx + 6.0, y: bm_y + 6.0, width: 64.0, height: 14.0 },
        ));
    }

    bar.paint_item(&DisplayCommand::SolidColor(
        divider,
        Rect { x: 0.0, y: CHROME_HEIGHT - 1.0, width: app.width, height: 1.0 },
    ));

    bar
}

fn measure_prefix(text: &str, char_count: usize) -> f32 {
    if let Some(font) = rustium_blink::font::system_font() {
        text.chars()
            .take(char_count)
            .map(|ch| font.metrics(ch, 14.0).advance_width)
            .sum()
    } else {
        char_count as f32 * 6.0
    }
}

fn hit_test_omnibox(text: &str, rel_x: f32) -> usize {
    if rel_x <= 0.0 {
        return 0;
    }
    let mut acc = 0.0_f32;
    let mut idx = 0usize;
    for ch in text.chars() {
        let adv = if let Some(font) = rustium_blink::font::system_font() {
            font.metrics(ch, 14.0).advance_width
        } else {
            6.0
        };
        if rel_x < acc + adv * 0.5 {
            return idx;
        }
        acc += adv;
        idx += 1;
    }
    idx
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
    links: Vec<(Rect, String)>,
    favicon: Option<DecodedImage>,
    is_secure: bool,
    cert_info: String,
    history: Vec<String>,
    history_idx: usize,
}

impl Tab {
    fn new(url: String, canvas: Canvas, links: Vec<(Rect, String)>) -> Self {
        let is_secure = url.starts_with("https://");
        let cert_info = if is_secure {
            "Certificate verified via rustls TLS".to_string()
        } else {
            "Not using TLS encryption".to_string()
        };
        Self {
            history: vec![url.clone()],
            history_idx: 0,
            url,
            canvas,
            links,
            favicon: None,
            is_secure,
            cert_info,
        }
    }

    fn can_go_back(&self) -> bool {
        self.history_idx > 0
    }

    fn can_go_forward(&self) -> bool {
        self.history_idx + 1 < self.history.len()
    }

    fn push_navigation(
        &mut self,
        url: String,
        canvas: Canvas,
        links: Vec<(Rect, String)>,
        favicon: Option<DecodedImage>,
    ) {
        if self.url == url {
            self.canvas = canvas;
            self.links = links;
            self.favicon = favicon;
            return;
        }
        record_history(&url);
        self.history.truncate(self.history_idx + 1);
        self.history.push(url.clone());
        self.history_idx = self.history.len() - 1;
        self.is_secure = url.starts_with("https://");
        self.cert_info = if self.is_secure {
            "Certificate verified via rustls TLS".to_string()
        } else {
            "Not using TLS encryption".to_string()
        };
        self.url = url;
        self.canvas = canvas;
        self.links = links;
        self.favicon = favicon;
    }
}

const SESSION_FILE: &str = ".rustium_session";

fn save_session(tabs: &[Tab]) {
    let urls: Vec<&str> = tabs
        .iter()
        .map(|t| t.url.as_str())
        .filter(|u| *u != "about:newtab" && *u != "about:blank")
        .collect();
    if urls.is_empty() {
        let _ = fs::remove_file(SESSION_FILE);
    } else {
        let _ = fs::write(SESSION_FILE, urls.join("\n"));
    }
}

fn load_session() -> Vec<String> {
    fs::read_to_string(SESSION_FILE)
        .ok()
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct BrowserApp {
    tabs: Vec<Tab>,
    active_tab: usize,
    theme: Theme,
    settings_open: bool,
    site_info_open: bool,
    restore_urls: Vec<String>,
    address_bar: String,
    address_focused: bool,
    cursor_idx: usize,
    sel_anchor: Option<usize>,
    dragging_omnibox: bool,
    cursor_visible: bool,
    last_blink: Instant,
    cursor_pos: (f64, f64),
    in_chrome_hover: bool,
    chrome_dirty: bool,
    chrome_cache: Option<Canvas>,
    upload_buf: Vec<u8>,
    scroll_y: f32,
    modifiers: Modifiers,
    bookmarks: Vec<(String, String)>,
    width: f32,
    height: f32,
    css_source: String,
    window: Option<Arc<Window>>,
    gpu: Option<GpuState>,
}

enum MenuEntry {
    Item {
        label: &'static str,
        shortcut: &'static str,
        dest: &'static str,
    },
    Separator,
}

const MENU_WIDTH: f32 = 256.0;
const MENU_ROW_H: f32 = 30.0;
const MENU_SEP_H: f32 = 9.0;

const MENU_ENTRIES: &[MenuEntry] = &[
    MenuEntry::Item { label: "New Tab", shortcut: "Cmd+T", dest: "about:newtab" },
    MenuEntry::Item { label: "New Window", shortcut: "Cmd+N", dest: "about:newtab" },
    MenuEntry::Separator,
    MenuEntry::Item { label: "History", shortcut: ">", dest: "rustium://history" },
    MenuEntry::Item { label: "Downloads", shortcut: ">", dest: "rustium://downloads" },
    MenuEntry::Item { label: "Bookmarks", shortcut: ">", dest: "rustium://bookmarks" },
    MenuEntry::Item { label: "Extensions", shortcut: ">", dest: "https://chromewebstore.google.com" },
    MenuEntry::Separator,
    MenuEntry::Item { label: "Settings", shortcut: "Cmd+,", dest: "rustium://settings" },
    MenuEntry::Item { label: "About Rustium", shortcut: ">", dest: "rustium://about" },
];

fn menu_total_height() -> f32 {
    MENU_ENTRIES
        .iter()
        .map(|e| match e {
            MenuEntry::Item { .. } => MENU_ROW_H,
            MenuEntry::Separator => MENU_SEP_H,
        })
        .sum::<f32>()
        + 12.0
}

fn menu_hit_test(rel_y: f32) -> Option<&'static str> {
    let mut y = 6.0_f32;
    for entry in MENU_ENTRIES {
        match entry {
            MenuEntry::Item { dest, .. } => {
                if rel_y >= y && rel_y < y + MENU_ROW_H {
                    return Some(dest);
                }
                y += MENU_ROW_H;
            }
            MenuEntry::Separator => y += MENU_SEP_H,
        }
    }
    None
}

fn menu_icon_svg(label: &str, hex: &str) -> String {
    let path = match label {
        "New Tab" => r#"M19 3H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 16H5V8h14v11z"#,
        "New Window" => r#"M19 4H5c-1.11 0-2 .9-2 2v12c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2V6c0-1.1-.89-2-2-2zm0 14H5V8h14v10z"#,
        "History" => r#"M13 3a9 9 0 0 0-9 9H1l3.89 3.89.07.14L9 12H6c0-3.87 3.13-7 7-7s7 3.13 7 7-3.13 7-7 7c-1.93 0-3.68-.79-4.94-2.06l-1.42 1.42A8.954 8.954 0 0 0 13 21a9 9 0 0 0 0-18zm-1 5v5l4.28 2.54.72-1.21-3.5-2.08V8H12z"#,
        "Downloads" => r#"M5 20h14v-2H5v2zm7-18v10.17l3.59-3.58L17 10l-5 5-5-5 1.41-1.41L11 12.17V2h1z"#,
        "Bookmarks" => r#"M17 3H7c-1.1 0-2 .9-2 2v16l7-3 7 3V5c0-1.1-.9-2-2-2z"#,
        "Extensions" => r#"M20.5 11H19V7c0-1.1-.9-2-2-2h-4V3.5a2.5 2.5 0 0 0-5 0V5H4c-1.1 0-2 .9-2 2v3.8h1.5a2.5 2.5 0 0 1 0 5H2V20c0 1.1.9 2 2 2h3.8v-1.5a2.5 2.5 0 0 1 5 0V22H17c1.1 0 2-.9 2-2v-4h1.5a2.5 2.5 0 0 0 0-5z"#,
        "Settings" => r#"M19.14 12.94c.04-.31.06-.63.06-.94s-.02-.63-.06-.94l2.03-1.58a.5.5 0 0 0 .12-.61l-1.92-3.32a.5.5 0 0 0-.59-.22l-2.39.96a7.03 7.03 0 0 0-1.62-.94l-.36-2.54a.484.484 0 0 0-.48-.41h-3.84a.484.484 0 0 0-.48.41l-.36 2.54c-.59.24-1.13.57-1.62.94l-2.39-.96a.5.5 0 0 0-.59.22L2.74 8.87a.5.5 0 0 0 .12.61l2.03 1.58c-.04.31-.06.63-.06.94s.02.63.06.94l-2.03 1.58a.5.5 0 0 0-.12.61l1.92 3.32c.12.22.37.3.59.22l2.39-.96c.5.38 1.03.7 1.62.94l.36 2.54c.05.24.24.41.48.41h3.84c.24 0 .44-.17.48-.41l.36-2.54c.59-.24 1.13-.56 1.62-.94l2.39.96c.22.08.47 0 .59-.22l1.92-3.32c.12-.22.07-.47-.12-.61l-2.01-1.58zM12 15.6A3.6 3.6 0 1 1 12 8.4a3.6 3.6 0 0 1 0 7.2z"#,
        _ => r#"M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm1 15h-2v-6h2v6zm0-8h-2V7h2v2z"#,
    };
    format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="{hex}"><path d="{path}"/></svg>"##)
}

impl BrowserApp {
    fn open_internal_tab(&mut self, url: &str) {
        if url.starts_with("http://") || url.starts_with("https://") {
            let owned = url.to_string();
            if let Ok(html_src) = load_source(&owned) {
                let (canvas, links) = render_page(&owned, &html_src, &self.css_source, self.width, self.height);
                let fav = fetch_favicon(&owned, &html_src);
                let mut tab = Tab::new(owned.clone(), canvas, links);
                tab.favicon = fav;
                self.tabs.push(tab);
                self.active_tab = self.tabs.len() - 1;
                self.address_bar = owned.clone();
                self.cursor_idx = self.address_bar.chars().count();
                self.sel_anchor = None;
                self.scroll_y = 0.0;
                self.chrome_dirty = true;
                if let Some(w) = &self.window {
                    w.set_title(&format!("Rustium — {owned}"));
                }
            } else {
                log(Level::Error, "browser", &format!("failed to load {owned}"));
            }
            return;
        }
        let canvas = if url == "about:newtab" {
            render_new_tab_themed(self.width, self.height, self.theme)
        } else {
            let hist = self.tabs[self.active_tab].history.clone();
            render_internal_page(url, self.width, self.height, self.theme, &hist)
        };
        self.tabs.push(Tab::new(url.to_string(), canvas, Vec::new()));
        self.active_tab = self.tabs.len() - 1;
        self.address_bar = if url == "about:newtab" {
            String::new()
        } else {
            url.to_string()
        };
        self.cursor_idx = self.address_bar.chars().count();
        self.sel_anchor = None;
        self.scroll_y = 0.0;
        self.chrome_dirty = true;
        if let Some(w) = &self.window {
            let title = match url {
                "about:newtab" => "New Tab",
                "rustium://settings" => "Settings",
                "rustium://history" => "History",
                "rustium://downloads" => "Downloads",
                "rustium://bookmarks" => "Bookmarks",
                "rustium://extensions" => "Extensions",
                "rustium://about" => "About Rustium",
                _ => url,
            };
            w.set_title(&format!("Rustium — {title}"));
        }
    }

    fn refresh_internal_tabs(&mut self) {
        let hist = self.tabs[self.active_tab].history.clone();
        for tab in &mut self.tabs {
            if tab.url == "about:newtab" {
                tab.canvas = render_new_tab_themed(self.width, self.height, self.theme);
            } else if tab.url.starts_with("rustium://") {
                tab.canvas = render_internal_page(&tab.url, self.width, self.height, self.theme, &hist);
            }
        }
    }

    fn selection_range(&self) -> Option<(usize, usize)> {
        let len = self.address_bar.chars().count();
        let anchor = self.sel_anchor?.min(len);
        let cursor = self.cursor_idx.min(len);
        if anchor == cursor {
            None
        } else {
            Some((anchor.min(cursor), anchor.max(cursor)))
        }
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            return false;
        };
        let mut chars: Vec<char> = self.address_bar.chars().collect();
        let end = end.min(chars.len());
        let start = start.min(end);
        chars.drain(start..end);
        self.address_bar = chars.into_iter().collect();
        self.cursor_idx = start;
        self.sel_anchor = None;
        true
    }

    fn reset_blink(&mut self) {
        self.cursor_visible = true;
        self.last_blink = Instant::now();
    }
}

impl ApplicationHandler for BrowserApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let title = self.tabs[self.active_tab].url.clone();
            let mut attrs = Window::default_attributes()
                .with_title(format!("Rustium — {title}"))
                .with_inner_size(LogicalSize::new(self.width as f64, self.height as f64));
            if let Some(logo) = rustium_logo() {
                let mut rgba = Vec::with_capacity(logo.pixels.len() * 4);
                for px in &logo.pixels {
                    rgba.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                }
                if let Ok(icon) = winit::window::Icon::from_rgba(rgba, logo.width as u32, logo.height as u32) {
                    attrs = attrs.with_window_icon(Some(icon));
                }
            }
            let window = Arc::new(event_loop.create_window(attrs).unwrap());
            window.focus_window();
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

            let alpha_mode = caps
                .alpha_modes
                .iter()
                .copied()
                .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
                .unwrap_or(caps.alpha_modes[0]);
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: caps.present_modes[0],
                alpha_mode,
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
            WindowEvent::CloseRequested => {
                save_session(&self.tabs);
                event_loop.exit();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m,
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos = (position.x, position.y);
                let scale = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor())
                    .unwrap_or(1.0);
                let logical_x = (position.x / scale) as f32;
                let logical_y = (position.y / scale) as f32;
                if self.dragging_omnibox {
                    self.cursor_idx = hit_test_omnibox(&self.address_bar, logical_x - 126.0);
                    self.reset_blink();
                    self.chrome_dirty = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                let now_in_chrome = logical_y < CHROME_HEIGHT;
                if now_in_chrome || self.in_chrome_hover {
                    self.in_chrome_hover = now_in_chrome;
                    self.chrome_dirty = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.dragging_omnibox = false;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let scale = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor())
                    .unwrap_or(1.0);
                let logical_x = (self.cursor_pos.0 / scale) as f32;
                let logical_y = (self.cursor_pos.1 / scale) as f32;
                if !self.restore_urls.is_empty() {
                    let mw = 260.0_f32;
                    let mh = 88.0_f32;
                    let mx = self.width - mw - 12.0;
                    let my = CHROME_HEIGHT + 8.0;
                    if logical_x >= mx && logical_x <= mx + mw && logical_y >= my && logical_y <= my + mh {
                        let btn_y = my + 48.0;
                        if logical_y >= btn_y && logical_y <= btn_y + 28.0 {
                            if logical_x >= mx + 12.0 && logical_x <= mx + 116.0 {
                                let urls = std::mem::take(&mut self.restore_urls);
                                let _ = fs::remove_file(SESSION_FILE);
                                self.tabs.clear();
                                for url in urls {
                                    if url.starts_with("rustium://") {
                                        let canvas = render_internal_page(&url, self.width, self.height, self.theme, &[]);
                                        self.tabs.push(Tab::new(url, canvas, Vec::new()));
                                    } else if let Ok(html_src) = load_source(&url) {
                                        let (canvas, links) = render_page(&url, &html_src, &self.css_source, self.width, self.height);
                                        let fav = fetch_favicon(&url, &html_src);
                                        let mut tab = Tab::new(url, canvas, links);
                                        tab.favicon = fav;
                                        self.tabs.push(tab);
                                    }
                                }
                                if self.tabs.is_empty() {
                                    self.tabs.push(Tab::new("about:newtab".to_string(), render_new_tab_themed(self.width, self.height, self.theme), Vec::new()));
                                }
                                self.active_tab = 0;
                                let u = self.tabs[0].url.clone();
                                self.address_bar = if u == "about:newtab" { String::new() } else { u.clone() };
                                self.cursor_idx = self.address_bar.chars().count();
                                self.chrome_dirty = true;
                            } else if logical_x >= mx + 128.0 && logical_x <= mx + 244.0 {
                                self.restore_urls.clear();
                                let _ = fs::remove_file(SESSION_FILE);
                            }
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                            return;
                        }
                    }
                }
                if self.settings_open {
                    let menu_left = self.width - MENU_WIDTH - 10.0;
                    let menu_top = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT;
                    let menu_h = menu_total_height();
                    if logical_x >= menu_left
                        && logical_x <= menu_left + MENU_WIDTH
                        && logical_y >= menu_top
                        && logical_y <= menu_top + menu_h
                    {
                        if let Some(dest) = menu_hit_test(logical_y - menu_top) {
                            self.open_internal_tab(dest);
                        }
                        self.settings_open = false;
                        self.chrome_dirty = true;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                    self.settings_open = false;
                    self.chrome_dirty = true;
                }
                if logical_y < TAB_BAR_HEIGHT {
                    let plus_x = TAB_START_X + self.tabs.len() as f32 * (TAB_WIDTH + 4.0) + 4.0;
                    if logical_x >= plus_x && logical_x <= plus_x + 24.0 {
                        let blank = render_new_tab(self.width, self.height);
                        self.tabs.push(Tab::new(
                            "about:newtab".to_string(),
                            blank,
                            Vec::new(),
                        ));
                        self.active_tab = self.tabs.len() - 1;
                        self.address_bar.clear();
                        self.cursor_idx = 0;
                        self.sel_anchor = None;
                        self.scroll_y = 0.0;
                    } else if logical_x >= TAB_START_X {
                        let idx = ((logical_x - TAB_START_X) / (TAB_WIDTH + 4.0)) as usize;
                        if idx < self.tabs.len() {
                            let tx = TAB_START_X + idx as f32 * (TAB_WIDTH + 4.0);
                            let close_x = tx + TAB_WIDTH - 22.0;
                            if logical_x >= close_x && logical_x <= tx + TAB_WIDTH - 4.0 {
                                if self.tabs.len() == 1 {
                                    let _ = fs::remove_file(SESSION_FILE);
                                    event_loop.exit();
                                    return;
                                }
                                self.tabs.remove(idx);
                                if self.active_tab >= self.tabs.len() {
                                    self.active_tab = self.tabs.len() - 1;
                                }
                                self.address_bar = if self.tabs[self.active_tab].url == "about:newtab" {
                                    String::new()
                                } else {
                                    self.tabs[self.active_tab].url.clone()
                                };
                                self.cursor_idx = self.address_bar.chars().count();
                                self.sel_anchor = None;
                                self.scroll_y = 0.0;
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {}", self.tabs[self.active_tab].url));
                                }
                            } else {
                                self.active_tab = idx;
                                self.address_bar = if self.tabs[idx].url == "about:newtab" {
                                    String::new()
                                } else {
                                    self.tabs[idx].url.clone()
                                };
                                self.cursor_idx = self.address_bar.chars().count();
                                self.sel_anchor = None;
                                self.scroll_y = 0.0;
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {}", self.tabs[idx].url));
                                }
                            }
                        }
                    }
                    self.address_focused = false;
                } else if logical_y < TAB_BAR_HEIGHT + TOOLBAR_HEIGHT {
                    if (10.0..=34.0).contains(&logical_x) && self.tabs[self.active_tab].can_go_back() {
                        let next_idx = self.tabs[self.active_tab].history_idx - 1;
                        let url = self.tabs[self.active_tab].history[next_idx].clone();
                        if let Ok(html_src) = load_source(&url) {
                            let (canvas, links) = render_page(&url, &html_src, &self.css_source, self.width, self.height);
                            let tab = &mut self.tabs[self.active_tab];
                            tab.history_idx = next_idx;
                            tab.url = url.clone();
                            tab.canvas = canvas;
                            tab.links = links;
                            self.address_bar = if url == "about:newtab" {
                                String::new()
                            } else {
                                url.clone()
                            };
                            self.cursor_idx = self.address_bar.chars().count();
                            self.scroll_y = 0.0;
                            if let Some(w) = &self.window {
                                w.set_title(&format!("Rustium — {url}"));
                            }
                        }
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if (36.0..=60.0).contains(&logical_x) && self.tabs[self.active_tab].can_go_forward() {
                        let next_idx = self.tabs[self.active_tab].history_idx + 1;
                        let url = self.tabs[self.active_tab].history[next_idx].clone();
                        if let Ok(html_src) = load_source(&url) {
                            let (canvas, links) = render_page(&url, &html_src, &self.css_source, self.width, self.height);
                            let tab = &mut self.tabs[self.active_tab];
                            tab.history_idx = next_idx;
                            tab.url = url.clone();
                            tab.canvas = canvas;
                            tab.links = links;
                            self.address_bar = if url == "about:newtab" {
                                String::new()
                            } else {
                                url.clone()
                            };
                            self.cursor_idx = self.address_bar.chars().count();
                            self.scroll_y = 0.0;
                            if let Some(w) = &self.window {
                                w.set_title(&format!("Rustium — {url}"));
                            }
                        }
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if (62.0..=86.0).contains(&logical_x) {
                        let url = self.tabs[self.active_tab].url.clone();
                        if let Ok(html_src) = load_source(&url) {
                            let canvas = render_canvas(
                                &url,
                                &html_src,
                                &self.css_source,
                                self.width,
                                self.height,
                            );
                            self.tabs[self.active_tab].canvas = canvas;
                            self.scroll_y = 0.0;
                        }
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if logical_x >= self.width - 36.0 {
                        self.settings_open = !self.settings_open;
                        self.address_focused = false;
                    } else if (96.0..=126.0).contains(&logical_x) && !self.address_bar.is_empty() {
                        self.site_info_open = !self.site_info_open;
                        self.settings_open = false;
                        self.address_focused = false;
                    } else if logical_x >= self.width - 104.0 && logical_x <= self.width - 74.0 && !self.address_bar.is_empty() {
                        let url = self.tabs[self.active_tab].url.clone();
                        if !url.starts_with("about:") {
                            if let Some(pos) = self.bookmarks.iter().position(|(_, u)| u == &url) {
                                self.bookmarks.remove(pos);
                            } else {
                                let label: String = url
                                    .trim_start_matches("https://")
                                    .trim_start_matches("http://")
                                    .split('/')
                                    .next()
                                    .unwrap_or(&url)
                                    .chars()
                                    .take(12)
                                    .collect();
                                self.bookmarks.push((label, url));
                            }
                            save_bookmarks(&self.bookmarks);
                            self.chrome_dirty = true;
                        }
                    } else if logical_x >= 96.0 && logical_x <= self.width - 74.0 {
                        self.site_info_open = false;
                        self.address_focused = true;
                        let idx = hit_test_omnibox(&self.address_bar, logical_x - 126.0);
                        self.cursor_idx = idx;
                        self.sel_anchor = Some(idx);
                        self.dragging_omnibox = true;
                        self.reset_blink();
                    } else {
                        self.address_focused = false;
                        self.sel_anchor = None;
                    }
                } else if logical_y < CHROME_HEIGHT {
                    self.address_focused = false;
                    self.sel_anchor = None;
                    for (i, (_, bm_url)) in self.bookmarks.iter().enumerate() {
                        let bx = 46.0 + i as f32 * 82.0;
                        if logical_x >= bx - 4.0 && logical_x <= bx + 72.0 {
                            let url = (*bm_url).to_string();
                            self.address_bar = if url == "about:newtab" {
                                String::new()
                            } else {
                                url.clone()
                            };
                            self.cursor_idx = self.address_bar.chars().count();
                            self.scroll_y = 0.0;
                            if let Ok(html_src) = load_source(&url) {
                                let (canvas, links) = render_page(
                                    &url,
                                    &html_src,
                                    &self.css_source,
                                    self.width,
                                    self.height,
                                );
                                let fav = fetch_favicon(&url, &html_src);
                                self.tabs[self.active_tab].push_navigation(
                                    url.clone(),
                                    canvas,
                                    links,
                                    fav,
                                );
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {url}"));
                                }
                            }
                            break;
                        }
                    }
                } else {
                    self.address_focused = false;
                    self.sel_anchor = None;
                    let cur_url = self.tabs[self.active_tab].url.clone();
                    if cur_url.starts_with("rustium://") {
                        let page_y = logical_y - CHROME_HEIGHT + self.scroll_y;
                        if logical_x < 190.0 {
                            let idx = ((page_y - 58.0) / 34.0) as isize;
                            let dest = match idx {
                                0 => Some("rustium://settings"),
                                1 => Some("rustium://history"),
                                2 => Some("rustium://downloads"),
                                3 => Some("rustium://bookmarks"),
                                4 => Some("https://chromewebstore.google.com"),
                                5 => Some("rustium://about"),
                                _ => None,
                            };
                            if let Some(url) = dest {
                                if url.starts_with("https://") || url.starts_with("http://") {
                                    self.open_internal_tab(url);
                                } else {
                                    let hist = self.tabs[self.active_tab].history.clone();
                                    let canvas = render_internal_page(url, self.width, self.height, self.theme, &hist);
                                    self.tabs[self.active_tab].push_navigation(url.to_string(), canvas, Vec::new(), None);
                                    self.address_bar = url.to_string();
                                    self.cursor_idx = self.address_bar.chars().count();
                                    self.chrome_dirty = true;
                                }
                            }
                        } else if cur_url == "rustium://settings" && logical_x >= 226.0 && page_y >= 60.0 {
                            let row = ((page_y - 60.0) / 40.0) as usize;
                            if let Some(&picked) = Theme::ALL.get(row) {
                                self.theme = picked;
                                self.refresh_internal_tabs();
                                self.chrome_dirty = true;
                            }
                        }
                        self.chrome_dirty = true;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                    let page_x = logical_x;
                    let page_y = logical_y - CHROME_HEIGHT + self.scroll_y;
                    let hit = self.tabs[self.active_tab]
                        .links
                        .iter()
                        .find(|(r, _)| {
                            page_x >= r.x
                                && page_x <= r.x + r.width
                                && page_y >= r.y
                                && page_y <= r.y + r.height
                        })
                        .map(|(_, url)| url.clone());
                    if let Some(href) = hit {
                        let url = normalize_url(&href);
                        self.address_bar = url.clone();
                        self.cursor_idx = self.address_bar.chars().count();
                        self.scroll_y = 0.0;
                        match load_source(&url) {
                            Ok(html_src) => {
                                let (canvas, links) = render_page(
                                    &url,
                                    &html_src,
                                    &self.css_source,
                                    self.width,
                                    self.height,
                                );
                                let fav = fetch_favicon(&url, &html_src);
                                self.tabs[self.active_tab].push_navigation(
                                    url.clone(),
                                    canvas,
                                    links,
                                    fav,
                                );
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {url}"));
                                }
                            }
                            Err(err) => {
                                log(Level::Error, "browser", &format!("failed to load {url}: {err}"));
                            }
                        }
                    }
                }
                self.chrome_dirty = true;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 24.0,
                    MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
                };
                self.scroll_y = (self.scroll_y - dy).max(0.0);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let ctrl_or_cmd =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();
                match event.logical_key {
                    Key::Named(NamedKey::Enter) if self.address_focused => {
                        self.chrome_dirty = true;
                        let url = normalize_url(&self.address_bar);
                        self.address_bar = if url == "about:newtab" {
                            String::new()
                        } else {
                            url.clone()
                        };
                        self.cursor_idx = self.address_bar.chars().count();
                        self.sel_anchor = None;
                        self.scroll_y = 0.0;
                        if url == "about:newtab" || url == "about:blank" {
                            let canvas = render_new_tab_themed(self.width, self.height, self.theme);
                            self.tabs[self.active_tab].push_navigation(url, canvas, Vec::new(), None);
                            if let Some(w) = &self.window {
                                w.set_title("Rustium — New Tab");
                                w.request_redraw();
                            }
                            return;
                        }
                        if url.starts_with("rustium://") {
                            let hist = self.tabs[self.active_tab].history.clone();
                            let canvas = render_internal_page(&url, self.width, self.height, self.theme, &hist);
                            self.tabs[self.active_tab].push_navigation(url.clone(), canvas, Vec::new(), None);
                            if let Some(w) = &self.window {
                                w.set_title(&format!("Rustium — {url}"));
                                w.request_redraw();
                            }
                            return;
                        }
                        match load_source(&url) {
                            Ok(html_src) => {
                                let (canvas, links) = render_page(
                                    &url,
                                    &html_src,
                                    &self.css_source,
                                    self.width,
                                    self.height,
                                );
                                let fav = fetch_favicon(&url, &html_src);
                                self.tabs[self.active_tab].push_navigation(
                                    url.clone(),
                                    canvas,
                                    links,
                                    fav,
                                );
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {url}"));
                                    w.request_redraw();
                                }
                            }
                            Err(err) => {
                                log(Level::Error, "browser", &format!("failed to load {url}: {err}"));
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowLeft) if self.address_focused => {
                        self.chrome_dirty = true;
                        let shift = self.modifiers.state().shift_key();
                        if shift {
                            if self.sel_anchor.is_none() {
                                self.sel_anchor = Some(self.cursor_idx);
                            }
                            self.cursor_idx = self.cursor_idx.saturating_sub(1);
                        } else if let Some((start, _)) = self.selection_range() {
                            self.cursor_idx = start;
                            self.sel_anchor = None;
                        } else {
                            self.cursor_idx = self.cursor_idx.saturating_sub(1);
                            self.sel_anchor = None;
                        }
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowRight) if self.address_focused => {
                        self.chrome_dirty = true;
                        let len = self.address_bar.chars().count();
                        let shift = self.modifiers.state().shift_key();
                        if shift {
                            if self.sel_anchor.is_none() {
                                self.sel_anchor = Some(self.cursor_idx);
                            }
                            self.cursor_idx = (self.cursor_idx + 1).min(len);
                        } else if let Some((_, end)) = self.selection_range() {
                            self.cursor_idx = end;
                            self.sel_anchor = None;
                        } else {
                            self.cursor_idx = (self.cursor_idx + 1).min(len);
                            self.sel_anchor = None;
                        }
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Home) if self.address_focused => {
                        self.chrome_dirty = true;
                        if self.modifiers.state().shift_key() && self.sel_anchor.is_none() {
                            self.sel_anchor = Some(self.cursor_idx);
                        } else if !self.modifiers.state().shift_key() {
                            self.sel_anchor = None;
                        }
                        self.cursor_idx = 0;
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::End) if self.address_focused => {
                        self.chrome_dirty = true;
                        if self.modifiers.state().shift_key() && self.sel_anchor.is_none() {
                            self.sel_anchor = Some(self.cursor_idx);
                        } else if !self.modifiers.state().shift_key() {
                            self.sel_anchor = None;
                        }
                        self.cursor_idx = self.address_bar.chars().count();
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Backspace) if self.address_focused => {
                        self.chrome_dirty = true;
                        if !self.delete_selection() && self.cursor_idx > 0 {
                            let mut chars: Vec<char> = self.address_bar.chars().collect();
                            let remove_at = (self.cursor_idx - 1).min(chars.len().saturating_sub(1));
                            if !chars.is_empty() {
                                chars.remove(remove_at);
                                self.address_bar = chars.into_iter().collect();
                                self.cursor_idx = remove_at;
                            }
                        }
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ctrl_or_cmd && ch.eq_ignore_ascii_case("a") && self.address_focused => {
                        self.chrome_dirty = true;
                        self.sel_anchor = Some(0);
                        self.cursor_idx = self.address_bar.chars().count();
                        self.reset_blink();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Tab) if ctrl_or_cmd => {
                        self.chrome_dirty = true;
                        self.active_tab = (self.active_tab + 1) % self.tabs.len();
                        self.address_bar = if self.tabs[self.active_tab].url == "about:newtab" {
                            String::new()
                        } else {
                            self.tabs[self.active_tab].url.clone()
                        };
                        self.cursor_idx = self.address_bar.chars().count();
                        self.sel_anchor = None;
                        if let Some(w) = &self.window {
                            w.set_title(&format!(
                                "Rustium — {}",
                                self.tabs[self.active_tab].url
                            ));
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ctrl_or_cmd && ch.eq_ignore_ascii_case("w") => {
                        if self.tabs.len() == 1 {
                            let _ = fs::remove_file(SESSION_FILE);
                            event_loop.exit();
                            return;
                        }
                        self.tabs.remove(self.active_tab);
                        if self.active_tab >= self.tabs.len() {
                            self.active_tab = self.tabs.len() - 1;
                        }
                        let u = self.tabs[self.active_tab].url.clone();
                        self.address_bar = if u == "about:newtab" {
                            String::new()
                        } else {
                            u.clone()
                        };
                        self.cursor_idx = self.address_bar.chars().count();
                        self.sel_anchor = None;
                        self.scroll_y = 0.0;
                        self.chrome_dirty = true;
                        if let Some(w) = &self.window {
                            w.set_title(&format!("Rustium — {u}"));
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ctrl_or_cmd && ch.eq_ignore_ascii_case("t") => {
                        self.chrome_dirty = true;
                        let blank = render_new_tab(self.width, self.height);
                        self.tabs.push(Tab::new(
                            "about:newtab".to_string(),
                            blank,
                            Vec::new(),
                        ));
                        self.active_tab = self.tabs.len() - 1;
                        self.address_bar.clear();
                        self.cursor_idx = 0;
                        self.sel_anchor = None;
                        if let Some(w) = &self.window {
                            w.set_title("Rustium — New Tab");
                            w.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if !ctrl_or_cmd && self.address_focused => {
                        self.chrome_dirty = true;
                        self.delete_selection();
                        let mut chars: Vec<char> = self.address_bar.chars().collect();
                        let insert_at = self.cursor_idx.min(chars.len());
                        let inserted: Vec<char> = ch.chars().collect();
                        let count = inserted.len();
                        for (i, c) in inserted.into_iter().enumerate() {
                            chars.insert(insert_at + i, c);
                        }
                        self.address_bar = chars.into_iter().collect();
                        self.cursor_idx = insert_at + count;
                        self.reset_blink();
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
                let scale = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor())
                    .unwrap_or(1.0);
                let new_w = (new_size.width as f64 / scale).max(200.0) as f32;
                let new_h = (new_size.height as f64 / scale).max(160.0) as f32;
                if (new_w - self.width).abs() > 1.0 || (new_h - self.height).abs() > 1.0 {
                    self.width = new_w;
                    self.height = new_h;
                    self.chrome_dirty = true;
                    self.refresh_internal_tabs();
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if self.chrome_dirty || self.chrome_cache.is_none() {
                    self.chrome_cache = Some(draw_chrome(self));
                    self.chrome_dirty = false;
                }
                if let (Some(gpu), Some(bar_canvas)) = (&self.gpu, &self.chrome_cache) {
                    if let wgpu::CurrentSurfaceTexture::Success(frame) =
                        gpu.surface.get_current_texture()
                    {
                        let canvas = &self.tabs[self.active_tab].canvas;

                        let dst_w = gpu.config.width.max(1) as usize;
                        let dst_h = gpu.config.height.max(1) as usize;
                        let bgra = gpu.config.format == wgpu::TextureFormat::Bgra8Unorm
                            || gpu.config.format == wgpu::TextureFormat::Bgra8UnormSrgb;
                        let needed = dst_w * dst_h * 4;
                        self.upload_buf.clear();
                        if self.upload_buf.capacity() < needed {
                            self.upload_buf.reserve(needed - self.upload_buf.capacity());
                        }
                        let is_dark_page = self.tabs[self.active_tab].url == "about:newtab"
                            || self.tabs[self.active_tab].url.starts_with("rustium://");
                        let pad_color = if is_dark_page {
                            let bg = self.theme.tab_strip_bg();
                            [bg.r, bg.g, bg.b, 255]
                        } else {
                            [255u8, 255, 255, 255]
                        };
                        let pad_px = if bgra {
                            [pad_color[2], pad_color[1], pad_color[0], 255]
                        } else {
                            pad_color
                        };
                        let scroll = self.scroll_y as usize;
                        let chrome_h = CHROME_HEIGHT as usize;
                        let cw = canvas.width;
                        let ch = canvas.height;
                        let bw = bar_canvas.width;
                        let log_w = self.width.max(1.0) as usize;
                        let log_h = self.height.max(1.0) as usize;
                        let sx_lut: Vec<usize> = (0..dst_w).map(|x| (x * log_w) / dst_w).collect();

                        let mut menu_overlay: Option<(f32, f32, Canvas)> = None;
                        if !self.restore_urls.is_empty() && !self.settings_open && !self.site_info_open {
                            let mw = 260usize;
                            let mh = 88usize;
                            let mut mc = new_transparent_canvas(mw, mh);
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 0.0, y: 0.0, width: mw as f32, height: mh as f32 }, 12.0, self.theme.hover_bg());
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 1.0, y: 1.0, width: (mw - 2) as f32, height: (mh - 2) as f32 }, 11.0, self.theme.toolbar_bg());
                            mc.paint_item(&DisplayCommand::DrawText("Restore pages?".to_string(), self.theme.text_primary(), Rect { x: 16.0, y: 14.0, width: 228.0, height: 18.0 }));
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 12.0, y: 48.0, width: 104.0, height: 28.0 }, 14.0, self.theme.accent());
                            mc.paint_item(&DisplayCommand::DrawText("Restore".to_string(), Color { r: 20, g: 24, b: 30, a: 255 }, Rect { x: 38.0, y: 54.0, width: 70.0, height: 16.0 }));
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 128.0, y: 48.0, width: 116.0, height: 28.0 }, 14.0, self.theme.hover_bg());
                            mc.paint_item(&DisplayCommand::DrawText("Dismiss".to_string(), self.theme.text_primary(), Rect { x: 160.0, y: 54.0, width: 70.0, height: 16.0 }));
                            menu_overlay = Some((self.width - mw as f32 - 12.0, CHROME_HEIGHT + 8.0, mc));
                        } else if self.site_info_open {
                            let active = &self.tabs[self.active_tab];
                            let mw = 280usize;
                            let mh = 92usize;
                            let mut mc = new_transparent_canvas(mw, mh);
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 0.0, y: 0.0, width: mw as f32, height: mh as f32 }, 12.0, self.theme.hover_bg());
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 1.0, y: 1.0, width: (mw - 2) as f32, height: (mh - 2) as f32 }, 11.0, self.theme.toolbar_bg());
                            let status = if active.is_secure {
                                "Connection is secure"
                            } else {
                                "Connection is not secure"
                            };
                            let status_color = if active.is_secure {
                                Color { r: 129, g: 201, b: 149, a: 255 }
                            } else {
                                self.theme.text_muted()
                            };
                            mc.paint_item(&DisplayCommand::DrawText(status.to_string(), status_color, Rect { x: 16.0, y: 16.0, width: 248.0, height: 18.0 }));
                            mc.paint_item(&DisplayCommand::DrawText(active.cert_info.clone(), self.theme.text_muted(), Rect { x: 16.0, y: 42.0, width: 248.0, height: 16.0 }));
                            mc.paint_item(&DisplayCommand::DrawText(active.url.clone(), self.theme.text_primary(), Rect { x: 16.0, y: 64.0, width: 248.0, height: 16.0 }));
                            menu_overlay = Some((96.0, TAB_BAR_HEIGHT + TOOLBAR_HEIGHT, mc));
                        } else if self.settings_open {
                            let mw = MENU_WIDTH as usize;
                            let mh = menu_total_height() as usize;
                            let mut mc = new_transparent_canvas(mw, mh);
                            fill_rounded_rect_alpha(
                                &mut mc,
                                Rect { x: 0.0, y: 0.0, width: mw as f32, height: mh as f32 },
                                12.0,
                                self.theme.hover_bg(),
                            );
                            fill_rounded_rect_alpha(
                                &mut mc,
                                Rect { x: 1.0, y: 1.0, width: (mw - 2) as f32, height: (mh - 2) as f32 },
                                11.0,
                                self.theme.toolbar_bg(),
                            );
                            let mut ry = 6.0_f32;
                            let icon_hex = self.theme.icon_hex();
                            for entry in MENU_ENTRIES {
                                match entry {
                                    MenuEntry::Item { label, shortcut, .. } => {
                                        let icon = menu_icon_svg(label, icon_hex);
                                        blit_svg(&mut mc, 14.0, ry + 7.0, icon.as_bytes());
                                        mc.paint_item(&DisplayCommand::DrawText(
                                            (*label).to_string(),
                                            self.theme.text_primary(),
                                            Rect { x: 40.0, y: ry + 7.0, width: 150.0, height: 16.0 },
                                        ));
                                        let sc_w = measure_prefix(shortcut, shortcut.chars().count());
                                        mc.paint_item(&DisplayCommand::DrawText(
                                            (*shortcut).to_string(),
                                            self.theme.text_muted(),
                                            Rect {
                                                x: mw as f32 - sc_w - 14.0,
                                                y: ry + 7.0,
                                                width: sc_w + 4.0,
                                                height: 16.0,
                                            },
                                        ));
                                        ry += MENU_ROW_H;
                                    }
                                    MenuEntry::Separator => {
                                        mc.paint_item(&DisplayCommand::SolidColor(
                                            self.theme.hover_bg(),
                                            Rect {
                                                x: 10.0,
                                                y: ry + 4.0,
                                                width: (mw - 20) as f32,
                                                height: 1.0,
                                            },
                                        ));
                                        ry += MENU_SEP_H;
                                    }
                                }
                            }
                            menu_overlay = Some((
                                self.width - MENU_WIDTH - 10.0,
                                TAB_BAR_HEIGHT + TOOLBAR_HEIGHT,
                                mc,
                            ));
                        }

                        let blend_overlay = |fg: Color, bg: Color| -> Color {
                            if fg.a == 255 {
                                fg
                            } else if fg.a == 0 {
                                bg
                            } else {
                                let a = fg.a as f32 / 255.0;
                                Color {
                                    r: (fg.r as f32 * a + bg.r as f32 * (1.0 - a)).round() as u8,
                                    g: (fg.g as f32 * a + bg.g as f32 * (1.0 - a)).round() as u8,
                                    b: (fg.b as f32 * a + bg.b as f32 * (1.0 - a)).round() as u8,
                                    a: 255,
                                }
                            }
                        };

                        for y in 0..dst_h {
                            let sy = (y * log_h) / dst_h;
                            if sy < chrome_h {
                                let row_off = sy * bw;
                                for &sx in &sx_lut {
                                    let bg_px = bar_canvas.pixels[row_off + sx.min(bw - 1)];
                                    let px = if let Some((mx, my, ref mc)) = menu_overlay {
                                        let mx = mx as usize;
                                        let my = my as usize;
                                        if sy >= my && sy < my + mc.height && sx >= mx && sx < mx + mc.width {
                                            blend_overlay(mc.pixels[(sy - my) * mc.width + (sx - mx)], bg_px)
                                        } else {
                                            bg_px
                                        }
                                    } else {
                                        bg_px
                                    };
                                    if bgra {
                                        self.upload_buf.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                    } else {
                                        self.upload_buf.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                    }
                                }
                            } else if sy + scroll < ch {
                                let row_off = (sy + scroll) * cw;
                                for &sx in &sx_lut {
                                    if sx >= cw {
                                        let bg_px = Color { r: pad_color[0], g: pad_color[1], b: pad_color[2], a: 255 };
                                        let px = if let Some((mx, my, ref mc)) = menu_overlay {
                                            let mx = mx as usize;
                                            let my = my as usize;
                                            if sy >= my && sy < my + mc.height && sx >= mx && sx < mx + mc.width {
                                                blend_overlay(mc.pixels[(sy - my) * mc.width + (sx - mx)], bg_px)
                                            } else {
                                                bg_px
                                            }
                                        } else {
                                            bg_px
                                        };
                                        if bgra {
                                            self.upload_buf.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                        } else {
                                            self.upload_buf.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                        }
                                        continue;
                                    }
                                    let bg_px = canvas.pixels[row_off + sx];
                                    let px = if let Some((mx, my, ref mc)) = menu_overlay {
                                        let mx = mx as usize;
                                        let my = my as usize;
                                        if sy >= my && sy < my + mc.height && sx >= mx && sx < mx + mc.width {
                                            blend_overlay(mc.pixels[(sy - my) * mc.width + (sx - mx)], bg_px)
                                        } else {
                                            bg_px
                                        }
                                    } else {
                                        bg_px
                                    };
                                    if bgra {
                                        self.upload_buf.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                    } else {
                                        self.upload_buf.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                    }
                                }
                            } else {
                                for _ in 0..dst_w {
                                    self.upload_buf.extend_from_slice(&pad_px);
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
                            &self.upload_buf,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(4 * dst_w as u32),
                                rows_per_image: Some(dst_h as u32),
                            },
                            wgpu::Extent3d {
                                width: dst_w as u32,
                                height: dst_h as u32,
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

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.address_focused {
            let now = Instant::now();
            if now.duration_since(self.last_blink) >= Duration::from_millis(500) {
                self.cursor_visible = !self.cursor_visible;
                self.last_blink = now;
                self.chrome_dirty = true;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                self.last_blink + Duration::from_millis(500),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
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

fn run_gui(
    title: String,
    canvas: Canvas,
    links: Vec<(Rect, String)>,
    css_source: String,
) -> Result<(), String> {
    let width = canvas.width as f32;
    let height = canvas.height as f32;
    let event_loop = EventLoop::new().map_err(|e| e.to_string())?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let initial_bar = if title == "about:newtab" {
        String::new()
    } else {
        title.clone()
    };
    let initial_len = initial_bar.chars().count();
    let restore_urls = if title == "about:newtab" {
        load_session()
    } else {
        Vec::new()
    };
    let mut app = BrowserApp {
        address_bar: initial_bar,
        theme: Theme::Dark,
        settings_open: false,
        site_info_open: false,
        restore_urls,
        address_focused: true,
        cursor_idx: initial_len,
        sel_anchor: None,
        dragging_omnibox: false,
        cursor_visible: true,
        last_blink: Instant::now(),
        cursor_pos: (0.0, 0.0),
        in_chrome_hover: false,
        chrome_dirty: true,
        chrome_cache: None,
        upload_buf: Vec::new(),
        scroll_y: 0.0,
        tabs: vec![Tab::new(title, canvas, links)],
        active_tab: 0,
        modifiers: Modifiers::default(),
        bookmarks: load_bookmarks(),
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
