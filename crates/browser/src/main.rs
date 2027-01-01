use std::fs;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustium_base::command_line::CommandLine;
use rustium_base::logging::{log, Level};
use rustium_base::Id;
use rustium_blink::css::Color;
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
            if let Err(e) = write_ppm(out_path, &canvas) {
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
const CHROME_HEIGHT: f32 = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT;
const TAB_WIDTH: f32 = 160.0;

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

fn render_new_tab(width: f32, height: f32) -> Canvas {
    let w = width as usize;
    let h = height as usize;
    let mut canvas = Canvas::new(w, h);
    let bg = Color {
        r: 34,
        g: 60,
        b: 55,
        a: 255,
    };
    let fg = Color {
        r: 120,
        g: 213,
        b: 200,
        a: 255,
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
    if let Some(font) = rustium_blink::font::system_font() {
        let px_size = 64.0_f32;
        let text_w: f32 = label
            .chars()
            .map(|ch| font.metrics(ch, px_size).advance_width)
            .sum();
        let mut cursor_x = (width - text_w) * 0.5;
        let baseline_y = CHROME_HEIGHT + page_h * 0.5 + px_size * 0.32;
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

    let tab_strip_bg = Color { r: 222, g: 225, b: 230, a: 255 };
    let active_tab_bg = Color { r: 255, g: 255, b: 255, a: 255 };
    let inactive_tab_bg = Color { r: 211, g: 214, b: 220, a: 255 };
    let hover_bg = Color { r: 232, g: 234, b: 237, a: 255 };
    let tab_hover_bg = Color { r: 238, g: 240, b: 243, a: 255 };
    let toolbar_bg = Color { r: 255, g: 255, b: 255, a: 255 };
    let omnibox_bg = if app.address_focused {
        Color { r: 255, g: 255, b: 255, a: 255 }
    } else {
        Color { r: 241, g: 243, b: 244, a: 255 }
    };
    let omnibox_border = if app.address_focused {
        Color { r: 66, g: 133, b: 244, a: 255 }
    } else {
        Color { r: 218, g: 220, b: 224, a: 255 }
    };
    let divider = Color { r: 218, g: 220, b: 224, a: 255 };
    let text_dark = Color { r: 32, g: 33, b: 36, a: 255 };
    let text_muted = Color { r: 95, g: 99, b: 104, a: 255 };
    let https_green = Color { r: 24, g: 128, b: 56, a: 255 };
    let accent_blue = Color { r: 66, g: 133, b: 244, a: 255 };

    bar.paint_item(&DisplayCommand::SolidColor(
        tab_strip_bg,
        Rect { x: 0.0, y: 0.0, width: app.width, height: TAB_BAR_HEIGHT },
    ));

    for (i, tab) in app.tabs.iter().enumerate() {
        let tx = 8.0 + i as f32 * (TAB_WIDTH + 4.0);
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

        let dot_color = if tab.url.starts_with("https://") {
            accent_blue
        } else {
            text_muted
        };
        fill_rounded_rect(
            &mut bar,
            Rect { x: tx + 10.0, y: 16.0, width: 8.0, height: 8.0 },
            4.0,
            dot_color,
        );

        let label: String = if tab.url == "about:newtab" || tab.url == "about:blank" {
            "New Tab".to_string()
        } else {
            tab.url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .chars()
                .take(15)
                .collect()
        };
        bar.paint_item(&DisplayCommand::DrawText(
            label,
            fg,
            Rect { x: tx + 24.0, y: 12.0, width: TAB_WIDTH - 46.0, height: 16.0 },
        ));

        if app.tabs.len() > 1 {
            let cx = tx + TAB_WIDTH - 20.0;
            if is_hovered && hover_x >= cx - 2.0 && hover_x <= cx + 14.0 {
                fill_rounded_rect(
                    &mut bar,
                    Rect { x: cx - 3.0, y: 12.0, width: 16.0, height: 16.0 },
                    8.0,
                    hover_bg,
                );
            }
            bar.paint_item(&DisplayCommand::DrawText(
                "x".to_string(),
                text_muted,
                Rect { x: cx + 2.0, y: 11.0, width: 12.0, height: 14.0 },
            ));
        }
    }

    let plus_x = 8.0 + app.tabs.len() as f32 * (TAB_WIDTH + 4.0) + 4.0;
    let plus_hovered = hover_y < TAB_BAR_HEIGHT && hover_x >= plus_x && hover_x <= plus_x + 22.0;
    fill_rounded_rect(
        &mut bar,
        Rect { x: plus_x, y: 8.0, width: 22.0, height: 22.0 },
        11.0,
        if plus_hovered { hover_bg } else { inactive_tab_bg },
    );
    bar.paint_item(&DisplayCommand::DrawText(
        "+".to_string(),
        text_dark,
        Rect { x: plus_x + 7.0, y: 11.0, width: 14.0, height: 16.0 },
    ));

    bar.paint_item(&DisplayCommand::SolidColor(
        toolbar_bg,
        Rect { x: 0.0, y: TAB_BAR_HEIGHT, width: app.width, height: TOOLBAR_HEIGHT },
    ));

    let active = &app.tabs[app.active_tab];
    let back_hex = if active.can_go_back() { "#202124" } else { "#9aa0a6" };
    let fwd_hex = if active.can_go_forward() { "#202124" } else { "#9aa0a6" };

    let back_svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="{back_hex}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><path d="M12 19l-7-7 7-7"/></svg>"##
    );
    let fwd_svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="{fwd_hex}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M12 5l7 7-7 7"/></svg>"##
    );
    let reload_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#202124" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/></svg>"##;

    for (bx, svg) in [
        (10.0, back_svg.as_bytes()),
        (36.0, fwd_svg.as_bytes()),
        (62.0, reload_svg.as_slice()),
    ] {
        if (TAB_BAR_HEIGHT..CHROME_HEIGHT).contains(&hover_y) && hover_x >= bx && hover_x <= bx + 24.0 {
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
    let ow = (app.width - ox - 16.0).max(80.0);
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

    let sec_color = if app.address_bar.starts_with("https://") {
        https_green
    } else {
        text_muted
    };
    fill_rounded_rect(
        &mut bar,
        Rect { x: ox + 11.0, y: oy + 10.0, width: 8.0, height: 8.0 },
        4.0,
        sec_color,
    );

    let text_x = ox + 26.0;

    if let Some((sel_start, sel_end)) = app.selection_range() {
        let sx0 = text_x + measure_prefix(&app.address_bar, sel_start);
        let sx1 = text_x + measure_prefix(&app.address_bar, sel_end);
        let sel_bg = Color { r: 210, g: 227, b: 252, a: 255 };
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

    bar.paint_item(&DisplayCommand::DrawText(
        app.address_bar.clone(),
        text_dark,
        Rect { x: text_x, y: oy + 6.0, width: ow - 36.0, height: 16.0 },
    ));

    if app.address_focused && app.cursor_visible {
        let cx = (text_x + measure_prefix(&app.address_bar, app.cursor_idx))
            .min(ox + ow - 8.0);
        bar.paint_item(&DisplayCommand::SolidColor(
            text_dark,
            Rect { x: cx, y: oy + 6.0, width: 1.5, height: oh - 12.0 },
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
    history: Vec<String>,
    history_idx: usize,
}

impl Tab {
    fn new(url: String, canvas: Canvas, links: Vec<(Rect, String)>) -> Self {
        Self {
            history: vec![url.clone()],
            history_idx: 0,
            url,
            canvas,
            links,
        }
    }

    fn can_go_back(&self) -> bool {
        self.history_idx > 0
    }

    fn can_go_forward(&self) -> bool {
        self.history_idx + 1 < self.history.len()
    }

    fn push_navigation(&mut self, url: String, canvas: Canvas, links: Vec<(Rect, String)>) {
        self.history.truncate(self.history_idx + 1);
        self.history.push(url.clone());
        self.history_idx = self.history.len() - 1;
        self.url = url;
        self.canvas = canvas;
        self.links = links;
    }
}

struct BrowserApp {
    tabs: Vec<Tab>,
    active_tab: usize,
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
    width: f32,
    height: f32,
    css_source: String,
    window: Option<Arc<Window>>,
    gpu: Option<GpuState>,
}

impl BrowserApp {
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
            let attrs = Window::default_attributes()
                .with_title(format!("Rustium — {title}"))
                .with_inner_size(LogicalSize::new(self.width as f64, self.height as f64));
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
            WindowEvent::CloseRequested => event_loop.exit(),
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
                    self.cursor_idx = hit_test_omnibox(&self.address_bar, logical_x - 122.0);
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
                if logical_y < TAB_BAR_HEIGHT {
                    let plus_x = 8.0 + self.tabs.len() as f32 * (TAB_WIDTH + 4.0) + 4.0;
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
                    } else if logical_x >= 8.0 {
                        let idx = ((logical_x - 8.0) / (TAB_WIDTH + 4.0)) as usize;
                        if idx < self.tabs.len() {
                            let tx = 8.0 + idx as f32 * (TAB_WIDTH + 4.0);
                            let close_x = tx + TAB_WIDTH - 22.0;
                            if self.tabs.len() > 1 && logical_x >= close_x && logical_x <= tx + TAB_WIDTH - 4.0 {
                                self.tabs.remove(idx);
                                if self.active_tab >= self.tabs.len() {
                                    self.active_tab = self.tabs.len() - 1;
                                }
                                self.address_bar = self.tabs[self.active_tab].url.clone();
                                self.cursor_idx = self.address_bar.chars().count();
                                self.sel_anchor = None;
                                self.scroll_y = 0.0;
                                if let Some(w) = &self.window {
                                    w.set_title(&format!("Rustium — {}", self.tabs[self.active_tab].url));
                                }
                            } else {
                                self.active_tab = idx;
                                self.address_bar = self.tabs[idx].url.clone();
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
                } else if logical_y < CHROME_HEIGHT {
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
                            self.address_bar = url.clone();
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
                            self.address_bar = url.clone();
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
                    } else if logical_x >= 96.0 {
                        self.address_focused = true;
                        let idx = hit_test_omnibox(&self.address_bar, logical_x - 122.0);
                        self.cursor_idx = idx;
                        self.sel_anchor = Some(idx);
                        self.dragging_omnibox = true;
                        self.reset_blink();
                    } else {
                        self.address_focused = false;
                        self.sel_anchor = None;
                    }
                } else {
                    self.address_focused = false;
                    self.sel_anchor = None;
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
                                self.tabs[self.active_tab].push_navigation(
                                    url.clone(),
                                    canvas,
                                    links,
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
                        self.address_bar = url.clone();
                        self.cursor_idx = self.address_bar.chars().count();
                        self.sel_anchor = None;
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
                                self.tabs[self.active_tab].push_navigation(
                                    url.clone(),
                                    canvas,
                                    links,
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
                        self.address_bar = self.tabs[self.active_tab].url.clone();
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
                        let white = [255u8, 255, 255, 255];
                        let scroll = self.scroll_y as usize;
                        let chrome_h = CHROME_HEIGHT as usize;
                        let cw = canvas.width;
                        let ch = canvas.height;
                        let bw = bar_canvas.width;
                        let sx_lut: Vec<usize> = (0..dst_w).map(|x| (x * cw) / dst_w).collect();

                        for y in 0..dst_h {
                            let sy = (y * ch) / dst_h;
                            if sy < chrome_h {
                                let row_off = sy * bw;
                                for &sx in &sx_lut {
                                    let px = bar_canvas.pixels[row_off + sx.min(bw - 1)];
                                    if bgra {
                                        self.upload_buf.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                    } else {
                                        self.upload_buf.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                    }
                                }
                            } else if sy + scroll < ch {
                                let row_off = (sy + scroll) * cw;
                                for &sx in &sx_lut {
                                    let px = canvas.pixels[row_off + sx];
                                    if bgra {
                                        self.upload_buf.extend_from_slice(&[px.b, px.g, px.r, px.a]);
                                    } else {
                                        self.upload_buf.extend_from_slice(&[px.r, px.g, px.b, px.a]);
                                    }
                                }
                            } else {
                                for _ in 0..dst_w {
                                    self.upload_buf.extend_from_slice(&white);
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
    let mut app = BrowserApp {
        address_bar: initial_bar,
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
