use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rustium_base::command_line::CommandLine;
use rustium_base::logging::{log, Level};
use rustium_base::Id;
use rustium_blink::css::Color;
use rustium_blink::dom::Node;
use rustium_blink::image::{self, DecodedImage};
use rustium_blink::layout::{collect_links, layout_tree, Dimensions, Rect};
use rustium_blink::painting::{build_display_list_with_fetcher, Canvas, DisplayCommand};
use rustium_blink::{css, html, style};
use rustium_cc::{Compositor, Layer, LayerTree};
use rustium_content::browser::{PageEvent, PageSession, PageUpdate};
use rustium_content::extensions::Extension;
use rustium_content::renderer::collect_page_scripts;
use rustium_net::{fetch_web, fetch_web_with_url};
use rustium_url::Gurl;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

fn main() -> ExitCode {
    let cli = CommandLine::from_env();
    if cli.switch_value("type") == Some("renderer") {
        if cli.has_switch("document-ipc") {
            if let Err(error) = rustium_content::renderer::run_document_stdio() {
                log(Level::Error, "renderer", &error);
                return ExitCode::FAILURE;
            }
        } else {
            rustium_content::renderer::run_renderer_stdio();
        }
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

    let extension = match cli.switch_value("extension").map(|path| Extension::load(Path::new(path))).transpose() {
        Ok(extension) => extension,
        Err(error) => {
            log(Level::Error, "extension", &error);
            return ExitCode::FAILURE;
        }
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
        if let Err(e) = run_gui("about:newtab".to_string(), canvas, Vec::new(), None, css_source, extension) {
            log(Level::Error, "browser", &format!("gui error: {e}"));
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    };

    let page = match load_source(target) {
        Ok(src) => src,
        Err(err) => {
            log(Level::Error, "browser", &err);
            return ExitCode::FAILURE;
        }
    };

    let (mut frame, mut links) = render_page(&page.url, &page.html, &css_source, width, height, extension.as_ref());

    if let Some(out_path) = cli.switch_value("out") {
        if let Some(ms) = cli.switch_value("wait-ms").and_then(|s| s.parse::<u32>().ok()) {
            frame.wait_for_scripts(Duration::from_millis(ms.into()), &mut links);
        }
        if let Err(e) = write_ppm(out_path, frame.rasterize(1.0)) {
            log(Level::Error, "browser", &format!("failed to write ppm: {e}"));
            return ExitCode::FAILURE;
        }
        log(Level::Info, "browser", &format!("wrote {out_path}"));
    }

    if cli.has_switch("gui") {
        let favicon = fetch_favicon(&page.url, &page.html);
        drop(page.html);
        if let Err(e) = run_gui(page.url, frame, links, favicon, css_source, extension) {
            log(Level::Error, "browser", &format!("gui error: {e}"));
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}

fn normalize_url(input: &str) -> String {
    let trimmed = input.trim();
    let parsed = Gurl::parse(trimmed);
    if matches!(parsed.scheme(), "http" | "https") {
        parsed.to_string()
    } else if trimmed.starts_with("http://")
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

struct PageSource {
    url: String,
    html: String,
}

fn load_source(target: &str) -> Result<PageSource, String> {
    let url = Gurl::parse(target);
    if matches!(url.scheme(), "http" | "https") {
        let (url, response) = fetch_web_with_url(url.spec())
            .map_err(|error| format!("network error: {error:?}"))?;
        return Ok(PageSource { url, html: response.body_text() });
    }
    if target.starts_with("http://") || target.starts_with("https://") {
        return Err(format!("invalid URL: {target}"));
    }
    let html = fs::read_to_string(target).map_err(|error| format!("failed to read {target}: {error}"))?;
    Ok(PageSource { url: target.to_owned(), html })
}

const TAB_BAR_HEIGHT: f32 = 41.0;
const TAB_TOP: f32 = 6.0;
const TAB_CENTER_Y: f32 = (TAB_BAR_HEIGHT + TAB_TOP) / 2.0;
const TAB_BUTTON_SIZE: f32 = 28.0;
const TAB_FAVICON_SIZE: usize = 16;
const TAB_FAVICON_INSET: f32 = 12.0;
const TAB_GAP: f32 = 4.0;
const TOOLBAR_HEIGHT: f32 = 44.0;
const TOOLBAR_BUTTON_SIZE: f32 = 34.0;
const TOOLBAR_BUTTON_X: [f32; 3] = [8.0, 46.0, 84.0];
const OMNIBOX_HEIGHT: f32 = 34.0;
const OMNIBOX_X: f32 = 122.0;
const OMNIBOX_TEXT_X: f32 = OMNIBOX_X + 30.0;
const OMNIBOX_RIGHT_INSET: f32 = 86.0;
const BOOKMARKS_HEIGHT: f32 = 34.0;
const CHROME_HEIGHT: f32 = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT + BOOKMARKS_HEIGHT;
const TAB_MAX_WIDTH: f32 = 232.0;
const TAB_MIN_WIDTH: f32 = 72.0;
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

fn load_page_resource(document: &str, base: &Gurl, reference: &str) -> Option<Vec<u8>> {
    let reference = reference.trim();
    if reference.is_empty() {
        return None;
    }
    let resolved = if base.is_valid() {
        base.resolve(reference)
    } else {
        Gurl::parse(reference)
    };
    match resolved.scheme() {
        "http" | "https" => {
            let response = fetch_web(resolved.spec()).ok()?;
            (200..300).contains(&response.status_code).then_some(response.body)
        }
        "" if !base.is_valid() => {
            let path = reference.split(['?', '#']).next()?;
            let directory = Path::new(document).parent()?;
            fs::read(directory.join(path)).ok()
        }
        _ => None,
    }
}

fn collect_page_styles(
    node: &Node,
    stylesheet: &mut css::Stylesheet,
    load: &mut impl FnMut(&str) -> Option<Vec<u8>>,
) {
    if let Some(element) = node.as_element() {
        let media = element.attr("media").unwrap_or("").trim();
        let applies = stylesheet.viewport.matches(media);
        if applies && element.tag_name == "style" {
            stylesheet.rules.extend(css::parse_for_viewport(&node.text_content(), stylesheet.viewport).rules);
        }
        if applies
            && element.tag_name == "link"
            && element.attr("disabled").is_none()
            && element.attr("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("stylesheet"))
                    && !rel.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("alternate"))
            })
        {
            if let Some(bytes) = element.attr("href").and_then(&mut *load) {
                stylesheet.rules.extend(css::parse_for_viewport(&String::from_utf8_lossy(&bytes), stylesheet.viewport).rules);
            }
        }
    }
    for child in &node.children {
        collect_page_styles(child, stylesheet, load);
    }
}

fn render_page(
    base_url: &str,
    html_source: &str,
    user_css: &str,
    width: f32,
    height: f32,
    extension: Option<&Extension>,
) -> (PageFrame, Vec<(Rect, String)>) {
    let mut dom = html::parse(html_source);

    let document = Gurl::parse(base_url);
    let base_gurl = dom.find_by_tag("base").into_iter()
        .find_map(|node| node.as_element()?.attr("href"))
        .map(|href| document.resolve(href))
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or_else(|| document.clone());
    let mut load_resource = |reference: &str| load_page_resource(base_url, &base_gurl, reference);

    let matching: Vec<_> = extension
        .into_iter()
        .flat_map(|extension| extension.content_for(&document))
        .collect();
    let mut sources = vec![user_css.to_owned()];
    for (styles, _) in &matching {
        sources.extend(styles.iter().cloned());
    }
    let extension_scripts: Vec<_> = matching
        .iter()
        .flat_map(|(_, scripts)| scripts.iter().map(String::as_str))
        .collect();
    let page_scripts = collect_page_scripts(&dom, &mut load_resource);
    let modules = dom.find_by_tag("script").iter().any(|node| {
        node.as_element().and_then(|tag| tag.attr("type"))
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("module"))
    });
    fn has_handler(node: &Node) -> bool {
        node.as_element().is_some_and(|el| ["onclick", "onkeydown", "onkeyup"].iter().any(|name| el.attr(name).is_some()))
            || node.children.iter().any(has_handler)
    }
    let session = if modules || has_handler(&dom) || !extension_scripts.is_empty() || !page_scripts.is_empty() {
        PageSession::start(&mut dom, page_scripts, &extension_scripts, base_url, base_gurl.spec(),
            (width, (height - CHROME_HEIGHT).max(0.0)))
            .map_err(|error| log(Level::Warn, "renderer", &error)).ok()
    } else {
        None
    };
    let mut page = PageDocument {
        session,
        targets: Vec::new(),
        clicks: Default::default(),
        dom,
        base_gurl,
        base_url: base_url.to_owned(),
        sources,
        resources: Default::default(),
    };
    let (tree, links) = page.layout(width, height);
    (
        PageFrame::Document {
            page: Box::new(page),
            tree,
            width: width as usize,
            height: height as usize,
            raster: None,
        },
        links,
    )
}

// Keep the post-script DOM so resizing never re-executes page code.
struct PageDocument {
    session: Option<PageSession>,
    targets: Vec<(Rect, Vec<usize>)>,
    clicks: std::collections::VecDeque<Option<String>>,
    dom: Node,
    base_gurl: Gurl,
    base_url: String,
    sources: Vec<String>,
    resources: ResourceCache,
}

// Page scripts may rotate image URLs indefinitely. Only keep resources
// used by the current layout, and bound both bytes and failed lookups.
#[derive(Default)]
struct ResourceCache {
    entries: std::collections::HashMap<String, Option<Vec<u8>>>,
    bytes: usize,
}

impl ResourceCache {
    const MAX_BYTES: usize = 8 * 1024 * 1024;
    const MAX_ENTRIES: usize = 256;

    fn load(&mut self, reference: &str, fetch: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        if let Some(value) = self.entries.get(reference) {
            return value.clone();
        }
        let value = fetch();
        let cost = reference.len() + value.as_ref().map_or(0, Vec::capacity);
        if self.entries.len() < Self::MAX_ENTRIES && cost <= Self::MAX_BYTES - self.bytes {
            self.entries.insert(reference.into(), value.clone());
            self.bytes += cost;
        }
        value
    }

    fn retain(&mut self, used: &std::collections::HashSet<String>) {
        self.entries.retain(|key, value| {
            if used.contains(key) { return true; }
            self.bytes -= key.len() + value.as_ref().map_or(0, Vec::capacity);
            false
        });
    }
}

impl PageDocument {
    fn layout(&mut self, width: f32, height: f32) -> (LayerTree, Vec<(Rect, String)>) {
        let Self { dom, base_gurl, base_url, sources, resources, targets, session, .. } = self;
        let mut used = std::collections::HashSet::new();
        let mut load_resource = |reference: &str| {
            used.insert(reference.to_owned());
            resources.load(reference, || load_page_resource(base_url, base_gurl, reference))
        };
        let mut viewport = Dimensions::default();
        viewport.content.width = width;
        viewport.content.height = (height - CHROME_HEIGHT).max(0.0);
        let size = css::Viewport { width, height: viewport.content.height };
        let mut stylesheet = css::parse_for_viewport(
            "html, body, div, p, h1, h2, h3, h4, ul, ol, li, form, header, footer, main, section, nav, article, center { display: block; }\n\
             h1 { font-size: 2em; } h2 { font-size: 1.5em; } h3 { font-size: 1.17em; }\n",
            size,
        );
        for source in sources {
            stylesheet.rules.extend(css::parse_for_viewport(source, size).rules);
        }
        collect_page_styles(dom, &mut stylesheet, &mut load_resource);
        let styled = style::style_tree(dom, &stylesheet);
        let layout_root = layout_tree(&styled, viewport);
        if session.is_some() {
            *targets = rustium_blink::layout::event_targets(dom, &layout_root);
        }
        let links = collect_links(&layout_root)
            .into_iter()
            .filter_map(|(rect, href)| {
                if !base_gurl.is_valid() {
                    return Some((rect, href));
                }
                let resolved = base_gurl.resolve(&href);
                resolved.is_valid().then(|| (rect, resolved.to_string()))
            })
            .collect();

        let page_display_list = build_display_list_with_fetcher(&layout_root, load_resource);

        resources.retain(&used);
        let mut page_layer = Layer::new(Id(2), page_display_list);
        page_layer.offset_y = CHROME_HEIGHT;

        let mut root = Layer::new(Id(1), Vec::new());
        root.children.push(page_layer);

        (LayerTree { root }, links)
    }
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
    scale: f32,
    extension: Option<&Extension>,
) -> Canvas {
    let w = width as usize;
    let h = height as usize;
    let mut canvas = Canvas::with_scale(w, h, scale);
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

    for (i, (label, target)) in SETTINGS_SIDEBAR.iter().enumerate() {
        let active = *target == url || (*target == CHROME_WEB_STORE && url == "rustium://extensions");
        let sy = CHROME_HEIGHT + SETTINGS_SIDEBAR_TOP + i as f32 * SETTINGS_SIDEBAR_ROW;
        if active {
            fill_rounded_rect(
                &mut canvas,
                Rect { x: 12.0, y: sy, width: sidebar_w - 24.0, height: 28.0 },
                14.0,
                border,
            );
        }
        canvas.paint_item(&DisplayCommand::DrawText(
            (*label).to_string(),
            if active { accent } else { fg },
            Rect { x: 26.0, y: sy + 7.0, width: 140.0, height: 16.0 },
        ));
        if *label == "Extensions" {
            let ext_hex = if active { "#8ab4f8" } else { "#9aa0a6" };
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
                extension.map_or_else(
                    || "Start Rustium with --extension=<path>".to_string(),
                    |ext| {
                        let source = if ext.web_store_verified {
                            "Web Store signature verified"
                        } else if ext.id.is_some() {
                            "Developer signature verified"
                        } else {
                            "Unpacked"
                        };
                        format!("{} {} · {source}", ext.name, ext.version)
                    },
                ),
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

const RUSTIUM_LOGO_PNG: &[u8] = include_bytes!("../../../docs/logo.png");

#[cfg(target_os = "macos")]
fn set_macos_application_icon() {
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    if let Some(main_thread) = MainThreadMarker::new() {
        let data = NSData::with_bytes(RUSTIUM_LOGO_PNG);
        if let Some(image) = NSImage::initWithData(main_thread.alloc(), &data) {
            // The event loop owns the AppKit main thread and NSApplication retains the image.
            unsafe { NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&image)) };
        }
    }
}

fn rustium_logo() -> Option<&'static DecodedImage> {
    static LOGO: std::sync::OnceLock<Option<DecodedImage>> = std::sync::OnceLock::new();
    LOGO.get_or_init(|| image::decode(RUSTIUM_LOGO_PNG).ok())
        .as_ref()
}

fn render_new_tab(width: f32, height: f32) -> Canvas {
    render_new_tab_themed(width, height, Theme::Dark, 1.0)
}

fn render_new_tab_themed(width: f32, height: f32, theme: Theme, scale: f32) -> Canvas {
    let w = width as usize;
    let h = height as usize;
    let mut canvas = Canvas::with_scale(w, h, scale);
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

    let (text_width, font_size) = match rustium_blink::font::system_font() {
        Some(font) => {
            let size = 64.0;
            let width = label.chars().map(|ch| font.metrics(ch, size).advance_width).sum();
            (width, size)
        }
        None => (42.0, 14.0),
    };
    canvas.paint_item(&DisplayCommand::DrawSizedText(
        label.to_owned(),
        fg,
        Rect {
            x: (width - text_width) * 0.5,
            y: CHROME_HEIGHT + page_h * 0.5 + 36.0 - font_size,
            width: text_width,
            height: font_size,
        },
        font_size,
    ));

    canvas
}

fn fill_rounded_rect_alpha(canvas: &mut Canvas, rect: Rect, radius: f32, color: Color) {
    let rect = canvas.device_rect(rect);
    let radius = radius * canvas.scale();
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

fn new_transparent_canvas(width: usize, height: usize, scale: f32) -> Canvas {
    let mut canvas = Canvas::with_scale(width, height, scale);
    canvas.pixels.fill(Color { r: 0, g: 0, b: 0, a: 0 });
    canvas
}

fn fill_rounded_rect(canvas: &mut Canvas, rect: Rect, radius: f32, color: Color) {
    let rect = canvas.device_rect(rect);
    let radius = radius * canvas.scale();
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
    let rect = canvas.device_rect(rect);
    let radius = radius * canvas.scale();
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

fn favicon_candidates(document: &Gurl, html_source: &str, target: usize) -> Vec<Gurl> {
    let dom = html::parse(html_source);
    let base = dom.find_by_tag("base").into_iter()
        .find_map(|node| node.as_element()?.attr("href"))
        .map(|href| document.resolve(href))
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or_else(|| document.clone());
    let mut candidates = Vec::new();
    for link in dom.find_by_tag("link").into_iter().filter_map(Node::as_element) {
        let is_icon = link.attr("rel").is_some_and(|rel| {
            rel.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("icon"))
        });
        let Some(href) = link.attr("href").filter(|href| !href.trim().is_empty() && is_icon) else {
            continue;
        };
        let url = base.resolve(href);
        if !matches!(url.scheme(), "http" | "https" | "data") {
            continue;
        }
        let sizes = link.attr("sizes").unwrap_or("");
        let score = if sizes.split_ascii_whitespace().any(|s| s.eq_ignore_ascii_case("any"))
            || link.attr("type") == Some("image/svg+xml")
        {
            (0, 0)
        } else {
            sizes.split_ascii_whitespace().filter_map(|size| {
                let (width, height) = size.split_once(['x', 'X'])?;
                let width: usize = width.parse().ok()?;
                let height: usize = height.parse().ok()?;
                let size = width.min(height);
                Some((if size >= target { 1 } else { 3 }, size.abs_diff(target)))
            }).min().unwrap_or((2, 0))
        };
        candidates.push((score, url));
    }
    // Chromium prefers the later declaration when equally suitable icons are available.
    candidates.reverse();
    candidates.sort_by_key(|(score, _)| *score);
    let mut urls: Vec<Gurl> = Vec::new();
    for url in candidates.into_iter().map(|(_, url)| url).chain([document.resolve("/favicon.ico")]) {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

fn fetch_favicon(base_url: &str, html_source: &str) -> Option<DecodedImage> {
    let document = Gurl::parse(base_url);
    if !matches!(document.scheme(), "http" | "https") {
        return None;
    }
    let size = TAB_FAVICON_SIZE * 2;
    favicon_candidates(&document, html_source, size)
        .into_iter()
        .find_map(|url| {
            if url.scheme() == "data" {
                return decode_inline_favicon(url.spec(), size);
            }
            let response = fetch_web(url.spec()).ok()?;
            if !(200..300).contains(&response.status_code) {
                return None;
            }
            image::decode_favicon(&response.body, size).ok()
        })
}

fn decode_inline_favicon(spec: &str, size: usize) -> Option<DecodedImage> {
    if spec.len() > 256 * 1024 {
        return None;
    }
    let data = data_url::DataUrl::process(spec).ok()?;
    if data.mime_type().type_ != "image" {
        return None;
    }
    let (bytes, _) = data.decode_to_vec().ok()?;
    image::decode_favicon(&bytes, size).ok()
}

fn blit_image_scaled(canvas: &mut Canvas, img: &DecodedImage, x: f32, y: f32, target: usize) {
    let x = x * canvas.scale();
    let y = y * canvas.scale();
    let target = (target as f32 * canvas.scale()).round() as usize;
    if img.width == 0 || img.height == 0 || target == 0 {
        return;
    }
    let factor = target as f32 / img.width.max(img.height) as f32;
    let width = (img.width as f32 * factor).round().max(1.0) as usize;
    let height = (img.height as f32 * factor).round().max(1.0) as usize;
    let bx = (x + (target - width) as f32 / 2.0).round() as usize;
    let by = (y + (target - height) as f32 / 2.0).round() as usize;
    let sx_scale = img.width as f32 / width as f32;
    let sy_scale = img.height as f32 / height as f32;
    let sample = |ix: usize, iy: usize| -> Color {
        img.pixels[iy.min(img.height - 1) * img.width + ix.min(img.width - 1)]
    };

    for dy in 0..height {
        let py = by + dy;
        if py >= canvas.height {
            break;
        }
        let fy = ((dy as f32 + 0.5) * sy_scale - 0.5).max(0.0);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(img.height - 1);
        let wy = fy - y0 as f32;
        for dx in 0..width {
            let px = bx + dx;
            if px >= canvas.width {
                break;
            }
            let fx = ((dx as f32 + 0.5) * sx_scale - 0.5).max(0.0);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(img.width - 1);
            let wx = fx - x0 as f32;

            let p00 = sample(x0, y0);
            let p10 = sample(x1, y0);
            let p01 = sample(x0, y1);
            let p11 = sample(x1, y1);

            let bilerp = |a: f32, b: f32, c: f32, d: f32| -> f32 {
                let top = a * (1.0 - wx) + b * wx;
                let bot = c * (1.0 - wx) + d * wx;
                top * (1.0 - wy) + bot * wy
            };

            let src_a = bilerp(p00.a.into(), p10.a.into(), p01.a.into(), p11.a.into()) / 255.0;
            if src_a > 0.0 {
                let idx = py * canvas.width + px;
                let dst = canvas.pixels[idx];
                let channel = |channel: fn(Color) -> u8, background: u8| -> u8 {
                    let premultiply = |p: Color| channel(p) as f32 * p.a as f32 / 255.0;
                    (bilerp(premultiply(p00), premultiply(p10), premultiply(p01), premultiply(p11))
                        + background as f32 * (1.0 - src_a))
                        .round() as u8
                };
                canvas.pixels[idx] = Color {
                    r: channel(|p| p.r, dst.r),
                    g: channel(|p| p.g, dst.g),
                    b: channel(|p| p.b, dst.b),
                    a: 255,
                };
            }
        }
    }
}

fn blit_svg(canvas: &mut Canvas, x: f32, y: f32, svg: &[u8]) {
    if let Ok(img) = rustium_blink::image::decode_svg(svg) {
        canvas.paint_item(&DisplayCommand::DrawImage(
            Arc::new(img),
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
        extension: None,
        event_proxy: None,
        window: None,
        gpu: None,
    };
    draw_chrome(&app)
}

struct TabStrip {
    first: usize,
    count: usize,
    tab_width: f32,
}

impl TabStrip {
    fn new(width: f32, count: usize, active: usize) -> Self {
        let available = (width - TAB_START_X - TAB_BUTTON_SIZE - 12.0).max(TAB_MIN_WIDTH);
        let visible = count.min(((available + TAB_GAP) / (TAB_MIN_WIDTH + TAB_GAP)) as usize);
        let first = active.saturating_sub(visible / 2).min(count - visible);
        let tab_width = ((available + TAB_GAP) / visible.max(1) as f32 - TAB_GAP).min(TAB_MAX_WIDTH);
        Self { first, count: visible, tab_width }
    }

    fn tab_x(&self, index: usize) -> f32 {
        TAB_START_X + (index - self.first) as f32 * (self.tab_width + TAB_GAP)
    }

    fn close_x(&self, index: usize) -> f32 {
        self.tab_x(index) + self.tab_width - 28.0
    }

    fn new_tab_x(&self) -> f32 {
        self.tab_x(self.first + self.count)
    }

    fn tab_at(&self, x: f32) -> Option<usize> {
        (self.first..self.first + self.count).find(|&index| {
            let left = self.tab_x(index);
            (left..left + self.tab_width).contains(&x)
        })
    }
}

fn elide_tab_title(label: &str, width: f32) -> String {
    let count = label.chars().count();
    if measure_prefix(label, count) <= width {
        return label.to_owned();
    }
    let ellipsis_width = measure_prefix("…", 1);
    if ellipsis_width > width {
        return String::new();
    }
    let count = hit_test_omnibox(label, width - ellipsis_width);
    let count = count.saturating_sub(usize::from(measure_prefix(label, count) + ellipsis_width > width));
    let mut title: String = label.chars().take(count).collect();
    title.push('…');
    title
}

fn draw_chrome(app: &BrowserApp) -> Canvas {
    let w = app.width as usize;
    let h = CHROME_HEIGHT as usize;
    let scale = app
        .window
        .as_ref()
        .map(|win| win.scale_factor())
        .unwrap_or(1.0);
    let mut bar = Canvas::with_scale(w, h, scale as f32);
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

    bar.paint_item(&DisplayCommand::SolidColor(
        tab_strip_bg,
        Rect { x: 0.0, y: 0.0, width: app.width, height: TAB_BAR_HEIGHT },
    ));

    let tab_search_x = 8.0;
    let button_y = TAB_CENTER_Y - TAB_BUTTON_SIZE / 2.0;
    let tab_search_hovered =
        hover_y < TAB_BAR_HEIGHT && (tab_search_x..tab_search_x + TAB_BUTTON_SIZE).contains(&hover_x);
    fill_rounded_rect(
        &mut bar,
        Rect { x: tab_search_x, y: button_y, width: TAB_BUTTON_SIZE, height: TAB_BUTTON_SIZE },
        10.0,
        if tab_search_hovered { hover_bg } else { active_tab_bg },
    );
    let chevron_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z"/></svg>"##;
    blit_svg(&mut bar, tab_search_x + 6.0, TAB_CENTER_Y - 8.0, chevron_svg);

    let strip = TabStrip::new(app.width, app.tabs.len(), app.active_tab);
    for i in strip.first..strip.first + strip.count {
        let tab = &app.tabs[i];
        let tx = strip.tab_x(i);
        let is_hovered = hover_y < TAB_BAR_HEIGHT && strip.tab_at(hover_x) == Some(i);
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
            Rect { x: tx, y: TAB_TOP, width: strip.tab_width, height: TAB_BAR_HEIGHT - TAB_TOP },
            10.0,
            bg,
        );

        let icon_x = tx + TAB_FAVICON_INSET;
        let icon_y = TAB_CENTER_Y - TAB_FAVICON_SIZE as f32 / 2.0;
        let internal = tab.url.starts_with("about:") || tab.url.starts_with("rustium://");
        let icon = tab.favicon.as_ref().or_else(|| if internal { rustium_logo() } else { None });
        if let Some(icon) = icon {
            blit_image_scaled(&mut bar, icon, icon_x, icon_y, TAB_FAVICON_SIZE);
        } else {
            let globe = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="#9aa0a6" stroke-width="1.2"><circle cx="8" cy="8" r="6.6"/><ellipse cx="8" cy="8" rx="3" ry="6.6"/><path d="M1.5 8h13"/></svg>"##;
            blit_svg(&mut bar, icon_x, icon_y, globe);
        }

        let label: String = match tab.url.as_str() {
            "about:newtab" | "about:blank" => "New Tab".to_string(),
            "rustium://settings" => "Settings".to_string(),
            "rustium://history" => "History".to_string(),
            "rustium://downloads" => "Downloads".to_string(),
            "rustium://bookmarks" => "Bookmarks".to_string(),
            "rustium://extensions" => "Extensions".to_string(),
            "rustium://about" => "About Rustium".to_string(),
            u => u.trim_start_matches("https://").trim_start_matches("http://").to_owned(),
        };
        let title_x = icon_x + TAB_FAVICON_SIZE as f32 + 8.0;
        let cx = strip.close_x(i);
        let title_width = (cx - title_x - 4.0).max(0.0);
        bar.paint_item(&DisplayCommand::DrawText(
            elide_tab_title(&label, title_width),
            fg,
            Rect { x: title_x, y: TAB_CENTER_Y - 9.0, width: title_width, height: 18.0 },
        ));

        if is_hovered && (cx..cx + 24.0).contains(&hover_x) {
            fill_rounded_rect(
                &mut bar,
                Rect { x: cx, y: TAB_CENTER_Y - 12.0, width: 24.0, height: 24.0 },
                12.0,
                hover_bg,
            );
        }
        let close_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>"##;
        blit_svg(&mut bar, cx + 5.0, TAB_CENTER_Y - 7.0, close_svg);
    }

    let plus_x = strip.new_tab_x();
    if hover_y < TAB_BAR_HEIGHT && (plus_x..plus_x + TAB_BUTTON_SIZE).contains(&hover_x) {
        fill_rounded_rect(
            &mut bar,
            Rect { x: plus_x, y: button_y, width: TAB_BUTTON_SIZE, height: TAB_BUTTON_SIZE },
            14.0,
            hover_bg,
        );
    }
    let plus_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="#e8eaed"><path d="M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z"/></svg>"##;
    blit_svg(&mut bar, plus_x + 6.0, TAB_CENTER_Y - 8.0, plus_svg);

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

    let toolbar_center = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT / 2.0;
    let toolbar_button_y = toolbar_center - TOOLBAR_BUTTON_SIZE / 2.0;
    for (bx, svg, enabled) in [
        (TOOLBAR_BUTTON_X[0], back_svg.as_bytes(), active.can_go_back()),
        (TOOLBAR_BUTTON_X[1], fwd_svg.as_bytes(), active.can_go_forward()),
        (TOOLBAR_BUTTON_X[2], reload_svg.as_bytes(), true),
    ] {
        if enabled
            && (TAB_BAR_HEIGHT..TAB_BAR_HEIGHT + TOOLBAR_HEIGHT).contains(&hover_y)
            && hover_x >= bx
            && hover_x <= bx + TOOLBAR_BUTTON_SIZE
        {
            fill_rounded_rect(
                &mut bar,
                Rect { x: bx, y: toolbar_button_y, width: TOOLBAR_BUTTON_SIZE, height: TOOLBAR_BUTTON_SIZE },
                TOOLBAR_BUTTON_SIZE / 2.0,
                hover_bg,
            );
        }
        blit_svg(&mut bar, bx + 9.0, toolbar_center - 8.0, svg);
    }

    let ox = OMNIBOX_X;
    let oy = toolbar_center - OMNIBOX_HEIGHT / 2.0;
    let ow = (app.width - ox - OMNIBOX_RIGHT_INSET).max(1.0);
    let oh = OMNIBOX_HEIGHT;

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
    blit_svg(&mut bar, ox + 10.0, oy + 10.0, lock_svg.as_bytes());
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
        blit_svg(&mut bar, star_x, oy + 10.0, star_svg.as_bytes());
    }

    let avatar_x = app.width - 62.0;
    fill_rounded_rect(
        &mut bar,
        Rect { x: avatar_x, y: toolbar_center - 10.0, width: 20.0, height: 20.0 },
        10.0,
        Color { r: 60, g: 64, b: 67, a: 255 },
    );
    bar.paint_item(&DisplayCommand::DrawText(
        "R".to_string(),
        text_dark,
        Rect { x: avatar_x + 5.5, y: toolbar_center - 7.0, width: 12.0, height: 14.0 },
    ));

    let menu_x = app.width - 38.0;
    if (TAB_BAR_HEIGHT..TAB_BAR_HEIGHT + TOOLBAR_HEIGHT).contains(&hover_y)
        && hover_x >= menu_x
        && hover_x <= menu_x + TOOLBAR_BUTTON_SIZE
    {
        fill_rounded_rect(
            &mut bar,
            Rect { x: menu_x, y: toolbar_button_y, width: TOOLBAR_BUTTON_SIZE, height: TOOLBAR_BUTTON_SIZE },
            TOOLBAR_BUTTON_SIZE / 2.0,
            hover_bg,
        );
    }
    let dots_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="#e8eaed"><circle cx="12" cy="5" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="12" cy="19" r="2"/></svg>"##;
    blit_svg(&mut bar, menu_x + 9.0, toolbar_center - 8.0, dots_svg);

    let text_x = OMNIBOX_TEXT_X;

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
            Rect { x: text_x, y: oy + 9.0, width: ow - 36.0, height: 16.0 },
        ));
    } else {
        bar.paint_item(&DisplayCommand::DrawText(
            app.address_bar.clone(),
            text_dark,
            Rect { x: text_x, y: oy + 9.0, width: ow - 36.0, height: 16.0 },
        ));
    }

    if app.address_focused && app.cursor_visible {
        let cx = (text_x + measure_prefix(&app.address_bar, app.cursor_idx))
            .min(ox + ow - 8.0);
        bar.paint_item(&DisplayCommand::SolidColor(
            text_dark,
            Rect { x: cx, y: oy + 9.0, width: 1.5, height: oh - 12.0 },
        ));
    }

    let bm_y = TAB_BAR_HEIGHT + TOOLBAR_HEIGHT;
    let apps_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="#9aa0a6"><path d="M4 8h4V4H4v4zm6 12h4v-4h-4v4zm-6 0h4v-4H4v4zm0-6h4v-4H4v4zm6 0h4v-4h-4v4zm6-10v4h4V4h-4zm-6 4h4V4h-4v4zm6 6h4v-4h-4v4zm0 6h4v-4h-4v4z"/></svg>"##;
    blit_svg(&mut bar, 12.0, bm_y + 9.0, apps_svg);
    bar.paint_item(&DisplayCommand::SolidColor(
        divider,
        Rect { x: 34.0, y: bm_y + 9.0, width: 1.0, height: 14.0 },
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
            Rect { x: bx + 6.0, y: bm_y + 9.0, width: 64.0, height: 14.0 },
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

enum PageFrame {
    DormantInternal,
    Bitmap(Canvas),
    Document {
        page: Box<PageDocument>,
        tree: LayerTree,
        width: usize,
        height: usize,
        raster: Option<Canvas>,
    },
}

impl From<Canvas> for PageFrame {
    fn from(canvas: Canvas) -> Self {
        Self::Bitmap(canvas)
    }
}

impl PageFrame {
    fn logical_size(&self) -> (usize, usize) {
        match self {
            Self::DormantInternal => (0, 0),
            Self::Bitmap(canvas) => (canvas.width, canvas.height),
            Self::Document { width, height, .. } => (*width, *height),
        }
    }

    fn wait_for_scripts(&mut self, duration: Duration, links: &mut Vec<(Rect, String)>) {
        let Self::Document { page, tree, width, height, raster } = self else { return };
        let Some(session) = &page.session else { return };
        let deadline = Instant::now() + duration;
        let mut changed = false;
        while Instant::now() < deadline {
            match session.poll() {
                Ok(Some(PageUpdate { dom: Some(dom), .. })) => {
                    page.dom = dom;
                    changed = true;
                }
                Ok(_) => std::thread::sleep(Duration::from_millis(4)),
                Err(_) => break,
            }
        }
        if changed {
            (*tree, *links) = page.layout(*width as f32, *height as f32);
            *raster = None;
        }
    }

    fn resize(&mut self, w: f32, h: f32, links: &mut Vec<(Rect, String)>) {
        if let Self::Document { page, tree, width, height, raster } = self {
            if (*width, *height) != (w as usize, h as usize) {
                if let Some(session) = &page.session {
                    session.send(PageEvent::Resize(w, (h - CHROME_HEIGHT).max(0.0)));
                }
                (*tree, *links) = page.layout(w, h);
                *width = w as usize;
                *height = h as usize;
                *raster = None;
            }
        }
    }

    fn rasterize(&mut self, scale: f32) -> &Canvas {
        match self {
            Self::DormantInternal => unreachable!("restore internal tab before painting"),
            Self::Bitmap(canvas) => canvas,
            Self::Document { tree, width, height, raster, .. } => {
                if raster.as_ref().is_some_and(|canvas| canvas.scale() != scale) {
                    *raster = None;
                }
                raster.get_or_insert_with(|| Compositor::composite_scaled(tree, *width, *height, scale))
            }
        }
    }
}

struct LoadedTab {
    url: String,
    canvas: PageFrame,
    links: Vec<(Rect, String)>,
    favicon: Option<DecodedImage>,
}

struct Tab {
    url: String,
    canvas: PageFrame,
    links: Vec<(Rect, String)>,
    favicon: Option<DecodedImage>,
    is_secure: bool,
    cert_info: String,
    history: Vec<String>,
    history_idx: usize,
    pending: Option<mpsc::Receiver<Result<LoadedTab, String>>>,
}

impl Tab {
    fn discard_pixels(&mut self) {
        match &mut self.canvas {
            PageFrame::Document { raster, .. } => *raster = None,
            PageFrame::Bitmap(_) if self.url == "about:newtab" || self.url.starts_with("rustium://") => {
                self.canvas = PageFrame::DormantInternal;
            }
            _ => {}
        }
    }

    fn new(url: String, canvas: impl Into<PageFrame>, links: Vec<(Rect, String)>) -> Self {
        let is_secure = url.starts_with("https://");
        let cert_info = if is_secure {
            "Certificate verified via rustls TLS".to_string()
        } else {
            "Not using TLS encryption".to_string()
        };
        Self {
            history: vec![url.clone()],
            history_idx: 0,
            pending: None,
            url,
            canvas: canvas.into(),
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
        canvas: impl Into<PageFrame>,
        links: Vec<(Rect, String)>,
        favicon: Option<DecodedImage>,
    ) {
        if self.url != url {
            record_history(&url);
            self.history.truncate(self.history_idx + 1);
            self.history.push(url.clone());
            self.history_idx = self.history.len() - 1;
        }
        self.replace_page(url, canvas, links, favicon);
    }

    fn replace_page(
        &mut self,
        url: String,
        canvas: impl Into<PageFrame>,
        links: Vec<(Rect, String)>,
        favicon: Option<DecodedImage>,
    ) {
        self.pending = None;
        self.is_secure = url.starts_with("https://");
        self.cert_info = if self.is_secure {
            "Certificate verified via rustls TLS".to_string()
        } else {
            "Not using TLS encryption".to_string()
        };
        self.url = url;
        self.canvas = canvas.into();
        self.links = links;
        self.favicon = favicon;
    }
}

const CHROME_WEB_STORE: &str = "https://chromewebstore.google.com/";
const SETTINGS_SIDEBAR_TOP: f32 = 58.0;
const SETTINGS_SIDEBAR_ROW: f32 = 34.0;
const SETTINGS_SIDEBAR: [(&str, &str); 6] = [
    ("Appearance", "rustium://settings"),
    ("History", "rustium://history"),
    ("Downloads", "rustium://downloads"),
    ("Bookmarks", "rustium://bookmarks"),
    ("Extensions", CHROME_WEB_STORE),
    ("About Rustium", "rustium://about"),
];

fn settings_sidebar_target(page_y: f32) -> Option<&'static str> {
    if page_y < SETTINGS_SIDEBAR_TOP {
        return None;
    }
    let row = ((page_y - SETTINGS_SIDEBAR_TOP) / SETTINGS_SIDEBAR_ROW) as usize;
    SETTINGS_SIDEBAR.get(row).map(|(_, target)| *target)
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
    extension: Option<Arc<Extension>>,
    event_proxy: Option<EventLoopProxy<()>>,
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
    MenuEntry::Item { label: "Extensions", shortcut: ">", dest: CHROME_WEB_STORE },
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
    fn poll_documents(&mut self) {
        let mut navigate = None;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if index != self.active_tab {
                tab.discard_pixels();
            }
            let PageFrame::Document { page, tree, width, height, raster } = &mut tab.canvas else { continue };
            let Some(session) = &page.session else { continue };
            if let Some(proxy) = self.event_proxy.clone() {
                session.on_update(move || { let _ = proxy.send_event(()); });
            }
            let mut changed = false;
            for _ in 0..4 {
                match session.poll() {
                    Ok(Some(PageUpdate { dom, click_prevented })) => {
                        if let Some(root) = dom {
                            page.dom = root;
                            changed = true;
                        }
                        if let Some(prevented) = click_prevented {
                            let href = page.clicks.pop_front().flatten();
                            if !prevented && index == self.active_tab && href.is_some() {
                                navigate = href;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        page.session = None;
                        page.clicks.clear();
                        break;
                    }
                }
            }
            if changed {
                (*tree, tab.links) = page.layout(*width as f32, *height as f32);
                *raster = None;
                if index == self.active_tab {
                    if let Some(window) = &self.window { window.request_redraw(); }
                }
            }
        }
        if let Some(href) = navigate {
            if let Ok(page) = load_source(&normalize_url(&href)) {
                self.commit_navigation(page);
                self.scroll_y = 0.0;
                self.chrome_dirty = true;
                if let Some(window) = &self.window { window.request_redraw(); }
            }
        }
    }

    fn commit_navigation(&mut self, page: PageSource) {
        self.address_focused = false;
        self.sel_anchor = None;
        let (canvas, links) = render_page(&page.url, &page.html, &self.css_source, self.width, self.height, self.extension.as_deref());
        let favicon = fetch_favicon(&page.url, &page.html);
        self.address_bar.clone_from(&page.url);
        self.cursor_idx = self.address_bar.chars().count();
        if let Some(window) = &self.window {
            window.set_title(&format!("Rustium — {}", page.url));
        }
        self.tabs[self.active_tab].push_navigation(page.url, canvas, links, favicon);
    }

    fn restore_navigation(&mut self, index: usize) {
        let url = &self.tabs[self.active_tab].history[index];
        let Ok(page) = load_source(url) else {
            return;
        };
        let (canvas, links) = render_page(&page.url, &page.html, &self.css_source, self.width, self.height, self.extension.as_deref());
        let favicon = fetch_favicon(&page.url, &page.html);
        self.address_bar.clone_from(&page.url);
        self.cursor_idx = self.address_bar.chars().count();
        self.scroll_y = 0.0;
        if let Some(window) = &self.window {
            window.set_title(&format!("Rustium — {}", page.url));
        }
        let tab = &mut self.tabs[self.active_tab];
        tab.history_idx = index;
        tab.history[index].clone_from(&page.url);
        tab.replace_page(page.url, canvas, links, favicon);
    }

    fn open_web_tab(&mut self, url: &str) {
        let Some(proxy) = self.event_proxy.clone() else { return };
        let url = url.to_owned();
        let (sender, receiver) = mpsc::channel();
        let mut tab = Tab::new(url.clone(), self.tab_status("Loading…"), Vec::new());
        tab.pending = Some(receiver);
        // Site security is only reported after navigation has completed.
        tab.is_secure = false;
        tab.cert_info = "Connection pending".to_owned();
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.address_bar.clone_from(&url);
        self.cursor_idx = self.address_bar.chars().count();
        self.address_focused = false;
        self.sel_anchor = None;
        self.scroll_y = 0.0;
        self.chrome_dirty = true;
        if let Some(window) = &self.window {
            window.set_title(&format!("Rustium — {url}"));
            window.request_redraw();
        }

        let (width, height) = (self.width, self.height);
        let css = self.css_source.clone();
        let extension = self.extension.clone();
        std::thread::spawn(move || {
            let result = load_source(&url).map(|page| {
                let (canvas, links) = render_page(&page.url, &page.html, &css, width, height, extension.as_deref());
                let favicon = fetch_favicon(&page.url, &page.html);
                LoadedTab { url: page.url, canvas, links, favicon }
            });
            let _ = sender.send(result);
            let _ = proxy.send_event(());
        });
    }

    fn tab_status(&self, message: &str) -> Canvas {
        let mut canvas = Canvas::with_scale(self.width as usize, self.height as usize, self.device_scale());
        canvas.paint_item(&DisplayCommand::DrawText(
            message.to_owned(),
            Color { r: 32, g: 33, b: 36, a: 255 },
            Rect { x: 24.0, y: CHROME_HEIGHT + 24.0, width: (self.width - 48.0).max(0.0), height: 20.0 },
        ));
        canvas
    }

    fn open_internal_tab(&mut self, url: &str) {
        if matches!(Gurl::parse(url).scheme(), "http" | "https") {
            self.open_web_tab(url);
            return;
        }
        let canvas = if url == "about:newtab" {
            render_new_tab_themed(self.width, self.height, self.theme, self.device_scale())
        } else {
            let hist = self.tabs[self.active_tab].history.clone();
            render_internal_page(url, self.width, self.height, self.theme, &hist, self.device_scale(), self.extension.as_deref())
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

    fn device_scale(&self) -> f32 {
        self.window.as_ref().map_or(1.0, |window| window.scale_factor() as f32)
    }

    fn refresh_internal_tabs(&mut self) {
        let scale = self.device_scale();
        let hist = self.tabs[self.active_tab].history.clone();
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if index != self.active_tab {
                tab.discard_pixels();
            } else if tab.url == "about:newtab" {
                tab.canvas = render_new_tab_themed(self.width, self.height, self.theme, scale).into();
            } else if tab.url.starts_with("rustium://") {
                tab.canvas = render_internal_page(&tab.url, self.width, self.height, self.theme, &hist, scale, self.extension.as_deref()).into();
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
            let attrs = Window::default_attributes()
                .with_title(format!("Rustium — {title}"))
                .with_inner_size(LogicalSize::new(self.width as f64, self.height as f64));
            #[cfg(target_os = "macos")]
            set_macos_application_icon();
            #[cfg(not(target_os = "macos"))]
            let attrs = {
                let icon = rustium_logo().and_then(|logo| {
                    let mut rgba = Vec::with_capacity(logo.pixels.len() * 4);
                    for pixel in &logo.pixels {
                        rgba.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
                    }
                    winit::window::Icon::from_rgba(rgba, logo.width as u32, logo.height as u32).ok()
                });
                attrs.with_window_icon(icon)
            };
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
            self.refresh_internal_tabs();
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
                    self.cursor_idx = hit_test_omnibox(&self.address_bar, logical_x - OMNIBOX_TEXT_X);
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
                                        let canvas = render_internal_page(&url, self.width, self.height, self.theme, &[], self.device_scale(), self.extension.as_deref());
                                        self.tabs.push(Tab::new(url, canvas, Vec::new()));
                                    } else if let Ok(page) = load_source(&url) {
                                        let (canvas, links) = render_page(&page.url, &page.html, &self.css_source, self.width, self.height, self.extension.as_deref());
                                        let fav = fetch_favicon(&page.url, &page.html);
                                        let mut tab = Tab::new(page.url, canvas, links);
                                        tab.favicon = fav;
                                        self.tabs.push(tab);
                                    }
                                }
                                if self.tabs.is_empty() {
                                    self.tabs.push(Tab::new("about:newtab".to_string(), render_new_tab_themed(self.width, self.height, self.theme, self.device_scale()), Vec::new()));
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
                    let strip = TabStrip::new(self.width, self.tabs.len(), self.active_tab);
                    let plus_x = strip.new_tab_x();
                    if (plus_x..plus_x + TAB_BUTTON_SIZE).contains(&logical_x) {
                        let blank = render_new_tab_themed(self.width, self.height, self.theme, self.device_scale());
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
                    } else if let Some(idx) = strip.tab_at(logical_x) {
                        let close_x = strip.close_x(idx);
                        if (close_x..close_x + 24.0).contains(&logical_x)
                            && (TAB_CENTER_Y - 12.0..TAB_CENTER_Y + 12.0).contains(&logical_y)
                        {
                            if self.tabs.len() == 1 {
                                let _ = fs::remove_file(SESSION_FILE);
                                event_loop.exit();
                                return;
                            }
                            self.tabs.remove(idx);
                            if idx < self.active_tab {
                                self.active_tab -= 1;
                            }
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
                    self.address_focused = false;
                } else if logical_y < TAB_BAR_HEIGHT + TOOLBAR_HEIGHT {
                    if (TOOLBAR_BUTTON_X[0]..TOOLBAR_BUTTON_X[0] + TOOLBAR_BUTTON_SIZE).contains(&logical_x) && self.tabs[self.active_tab].can_go_back() {
                        self.restore_navigation(self.tabs[self.active_tab].history_idx - 1);
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if (TOOLBAR_BUTTON_X[1]..TOOLBAR_BUTTON_X[1] + TOOLBAR_BUTTON_SIZE).contains(&logical_x) && self.tabs[self.active_tab].can_go_forward() {
                        self.restore_navigation(self.tabs[self.active_tab].history_idx + 1);
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if (TOOLBAR_BUTTON_X[2]..TOOLBAR_BUTTON_X[2] + TOOLBAR_BUTTON_SIZE).contains(&logical_x) {
                        self.restore_navigation(self.tabs[self.active_tab].history_idx);
                        self.address_focused = false;
                        self.sel_anchor = None;
                    } else if logical_x >= self.width - 38.0 {
                        self.settings_open = !self.settings_open;
                        self.address_focused = false;
                    } else if (OMNIBOX_X..OMNIBOX_TEXT_X).contains(&logical_x) && !self.address_bar.is_empty() {
                        self.site_info_open = !self.site_info_open;
                        self.settings_open = false;
                        self.address_focused = false;
                    } else if (self.width - OMNIBOX_RIGHT_INSET - 30.0..=self.width - OMNIBOX_RIGHT_INSET).contains(&logical_x) && !self.address_bar.is_empty() {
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
                    } else if (OMNIBOX_X..=self.width - OMNIBOX_RIGHT_INSET).contains(&logical_x) {
                        self.site_info_open = false;
                        self.address_focused = true;
                        let idx = hit_test_omnibox(&self.address_bar, logical_x - OMNIBOX_TEXT_X);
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
                            if let Ok(page) = load_source(&url) {
                                self.commit_navigation(page);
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
                            if let Some(url) = settings_sidebar_target(page_y) {
                                if url.starts_with("https://") || url.starts_with("http://") {
                                    self.open_internal_tab(url);
                                } else {
                                    let hist = self.tabs[self.active_tab].history.clone();
                                    let canvas = render_internal_page(url, self.width, self.height, self.theme, &hist, self.device_scale(), self.extension.as_deref());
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
                    if let PageFrame::Document { page, .. } = &mut self.tabs[self.active_tab].canvas {
                        if let Some(session) = &page.session {
                            let path = page.targets.iter().rev().find(|(r, _)| {
                                page_x >= r.x && page_x < r.x + r.width &&
                                page_y >= r.y && page_y < r.y + r.height
                            }).map(|(_, path)| path.clone()).unwrap_or_default();
                            if session.send(PageEvent::Click(path, page_x, page_y - self.scroll_y)) {
                                page.clicks.push_back(hit);
                                self.chrome_dirty = true;
                                return;
                            }
                        }
                    }
                    if let Some(href) = hit {
                        let url = normalize_url(&href);
                        self.address_bar = url.clone();
                        self.cursor_idx = self.address_bar.chars().count();
                        self.scroll_y = 0.0;
                        match load_source(&url) {
                            Ok(page) => {
                                self.commit_navigation(page);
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
            WindowEvent::KeyboardInput { event, .. } => {
                let ctrl_or_cmd =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();
                if !ctrl_or_cmd && !self.address_focused && !self.settings_open && !self.site_info_open {
                    if let PageFrame::Document { page, .. } = &self.tabs[self.active_tab].canvas {
                        if let Some(session) = &page.session {
                            let key = match &event.logical_key {
                                Key::Character(ch) => ch.to_string(),
                                Key::Named(NamedKey::Space) => " ".to_owned(),
                                Key::Named(key) => format!("{key:?}"),
                                _ => "Unidentified".to_owned(),
                            };
                            session.send(PageEvent::Key(key, event.state == ElementState::Pressed,
                                self.modifiers.state().shift_key(), event.repeat));
                        }
                    }
                }
                if event.state != ElementState::Pressed { return; }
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
                            let canvas = render_new_tab_themed(self.width, self.height, self.theme, self.device_scale());
                            self.tabs[self.active_tab].push_navigation(url, canvas, Vec::new(), None);
                            if let Some(w) = &self.window {
                                w.set_title("Rustium — New Tab");
                                w.request_redraw();
                            }
                            return;
                        }
                        if url.starts_with("rustium://") {
                            let hist = self.tabs[self.active_tab].history.clone();
                            let canvas = render_internal_page(&url, self.width, self.height, self.theme, &hist, self.device_scale(), self.extension.as_deref());
                            self.tabs[self.active_tab].push_navigation(url.clone(), canvas, Vec::new(), None);
                            if let Some(w) = &self.window {
                                w.set_title(&format!("Rustium — {url}"));
                                w.request_redraw();
                            }
                            return;
                        }
                        match load_source(&url) {
                            Ok(page) => {
                                self.commit_navigation(page);
                                if let Some(w) = &self.window {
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
                if new_w != self.width || new_h != self.height {
                    self.width = new_w;
                    self.height = new_h;
                    self.chrome_dirty = true;
                    self.refresh_internal_tabs();
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.refresh_internal_tabs();
                self.chrome_dirty = true;
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if matches!(self.tabs[self.active_tab].canvas, PageFrame::DormantInternal) {
                    self.refresh_internal_tabs();
                }
                let scale = self.device_scale();
                if self.chrome_dirty || self.chrome_cache.as_ref().is_none_or(|bar| bar.scale() != scale) {
                    self.chrome_cache = Some(draw_chrome(self));
                    self.chrome_dirty = false;
                }
                if let (Some(gpu), Some(bar_canvas)) = (&self.gpu, &self.chrome_cache) {
                    if let wgpu::CurrentSurfaceTexture::Success(frame) =
                        gpu.surface.get_current_texture()
                    {
                        let active = &mut self.tabs[self.active_tab];
                        active.canvas.resize(self.width, self.height, &mut active.links);
                        let is_dark_page = active.url == "about:newtab" || active.url.starts_with("rustium://");
                        let active_url = &active.url;
                        let active_secure = active.is_secure;
                        let active_certificate = &active.cert_info;
                        let canvas = active.canvas.rasterize(scale);

                        let dst_w = gpu.config.width.max(1) as usize;
                        let dst_h = gpu.config.height.max(1) as usize;
                        let bgra = gpu.config.format == wgpu::TextureFormat::Bgra8Unorm
                            || gpu.config.format == wgpu::TextureFormat::Bgra8UnormSrgb;
                        let needed = dst_w * dst_h * 4;
                        self.upload_buf.clear();
                        if self.upload_buf.capacity() > needed.saturating_mul(2) {
                            self.upload_buf = Vec::with_capacity(needed);
                        } else {
                            self.upload_buf.reserve(needed);
                        }
                        let pad_color = if is_dark_page {
                            self.theme.tab_strip_bg()
                        } else {
                            Color { r: 255, g: 255, b: 255, a: 255 }
                        };
                        let scroll = (self.scroll_y * canvas.scale()).round() as usize;
                        let page_coordinates = |coordinate: usize| {
                            if canvas.scale() == scale {
                                coordinate
                            } else {
                                (coordinate as f32 * canvas.scale() / scale) as usize
                            }
                        };

                        let mut menu_overlay: Option<(f32, f32, Canvas)> = None;
                        if !self.restore_urls.is_empty() && !self.settings_open && !self.site_info_open {
                            let mw = 260usize;
                            let mh = 88usize;
                            let mut mc = new_transparent_canvas(mw, mh, scale);
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 0.0, y: 0.0, width: mw as f32, height: mh as f32 }, 12.0, self.theme.hover_bg());
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 1.0, y: 1.0, width: (mw - 2) as f32, height: (mh - 2) as f32 }, 11.0, self.theme.toolbar_bg());
                            mc.paint_item(&DisplayCommand::DrawText("Restore pages?".to_string(), self.theme.text_primary(), Rect { x: 16.0, y: 14.0, width: 228.0, height: 18.0 }));
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 12.0, y: 48.0, width: 104.0, height: 28.0 }, 14.0, self.theme.accent());
                            mc.paint_item(&DisplayCommand::DrawText("Restore".to_string(), Color { r: 20, g: 24, b: 30, a: 255 }, Rect { x: 38.0, y: 54.0, width: 70.0, height: 16.0 }));
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 128.0, y: 48.0, width: 116.0, height: 28.0 }, 14.0, self.theme.hover_bg());
                            mc.paint_item(&DisplayCommand::DrawText("Dismiss".to_string(), self.theme.text_primary(), Rect { x: 160.0, y: 54.0, width: 70.0, height: 16.0 }));
                            menu_overlay = Some((self.width - mw as f32 - 12.0, CHROME_HEIGHT + 8.0, mc));
                        } else if self.site_info_open {
                            let mw = 280usize;
                            let mh = 92usize;
                            let mut mc = new_transparent_canvas(mw, mh, scale);
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 0.0, y: 0.0, width: mw as f32, height: mh as f32 }, 12.0, self.theme.hover_bg());
                            fill_rounded_rect_alpha(&mut mc, Rect { x: 1.0, y: 1.0, width: (mw - 2) as f32, height: (mh - 2) as f32 }, 11.0, self.theme.toolbar_bg());
                            let status = if active_secure {
                                "Connection is secure"
                            } else {
                                "Connection is not secure"
                            };
                            let status_color = if active_secure {
                                Color { r: 129, g: 201, b: 149, a: 255 }
                            } else {
                                self.theme.text_muted()
                            };
                            mc.paint_item(&DisplayCommand::DrawText(status.to_string(), status_color, Rect { x: 16.0, y: 16.0, width: 248.0, height: 18.0 }));
                            mc.paint_item(&DisplayCommand::DrawText(active_certificate.clone(), self.theme.text_muted(), Rect { x: 16.0, y: 42.0, width: 248.0, height: 16.0 }));
                            mc.paint_item(&DisplayCommand::DrawText(active_url.clone(), self.theme.text_primary(), Rect { x: 16.0, y: 64.0, width: 248.0, height: 16.0 }));
                            menu_overlay = Some((OMNIBOX_X, TAB_BAR_HEIGHT + TOOLBAR_HEIGHT, mc));
                        } else if self.settings_open {
                            let mw = MENU_WIDTH as usize;
                            let mh = menu_total_height() as usize;
                            let mut mc = new_transparent_canvas(mw, mh, scale);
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

                        let menu_overlay = menu_overlay.map(|(x, y, canvas)| {
                            ((x * scale).round() as usize, (y * scale).round() as usize, canvas)
                        });
                        for y in 0..dst_h {
                            let page_y = page_coordinates(y) + scroll;
                            for x in 0..dst_w {
                                let bg = if y < bar_canvas.height {
                                    bar_canvas.pixels[y * bar_canvas.width + x.min(bar_canvas.width - 1)]
                                } else {
                                    let page_x = page_coordinates(x);
                                    if page_y < canvas.height && page_x < canvas.width {
                                        canvas.pixels[page_y * canvas.width + page_x]
                                    } else {
                                        pad_color
                                    }
                                };
                                let px = match &menu_overlay {
                                    Some((mx, my, menu))
                                        if x >= *mx && y >= *my && x - mx < menu.width && y - my < menu.height =>
                                    {
                                        blend_overlay(menu.pixels[(y - my) * menu.width + (x - mx)], bg)
                                    }
                                    _ => bg,
                                };
                                let color = if bgra { [px.b, px.g, px.r, px.a] } else { [px.r, px.g, px.b, px.a] };
                                self.upload_buf.extend_from_slice(&color);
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

    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {
        for index in 0..self.tabs.len() {
            let Some(receiver) = &self.tabs[index].pending else { continue };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => Err("tab load stopped".to_owned()),
            };
            let error_canvas = result.as_ref().err().map(|_| self.tab_status("Could not load this page."));
            let tab = &mut self.tabs[index];
            tab.pending = None;
            match result {
                Ok(page) => {
                    tab.history[tab.history_idx].clone_from(&page.url);
                    tab.replace_page(page.url, page.canvas, page.links, page.favicon);
                }
                Err(error) => {
                    log(Level::Warn, "browser", &format!("{}: {error}", tab.url));
                    tab.cert_info = "Connection unavailable".to_owned();
                    if let Some(canvas) = error_canvas {
                        tab.canvas = canvas.into();
                    }
                }
            }
            if index == self.active_tab {
                if !self.address_focused {
                    self.address_bar.clone_from(&tab.url);
                    self.cursor_idx = self.address_bar.chars().count();
                }
                if let Some(window) = &self.window {
                    window.set_title(&format!("Rustium — {}", tab.url));
                }
            }
            self.chrome_dirty = true;
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.poll_documents();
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
    canvas: impl Into<PageFrame>,
    links: Vec<(Rect, String)>,
    favicon: Option<DecodedImage>,
    css_source: String,
    extension: Option<Extension>,
) -> Result<(), String> {
    let canvas = canvas.into();
    let (width, height) = canvas.logical_size();
    let (width, height) = (width as f32, height as f32);
    let event_loop = EventLoop::<()>::with_user_event().build().map_err(|e| e.to_string())?;
    let event_proxy = Some(event_loop.create_proxy());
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
    let mut tab = Tab::new(title, canvas, links);
    tab.favicon = favicon;
    let mut app = BrowserApp {
        address_bar: initial_bar,
        theme: Theme::Dark,
        settings_open: false,
        site_info_open: false,
        restore_urls,
        address_focused: initial_len == 0,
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
        tabs: vec![tab],
        active_tab: 0,
        modifiers: Modifiers::default(),
        bookmarks: load_bookmarks(),
        width,
        height,
        css_source,
        extension: extension.map(Arc::new),
        event_proxy,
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

#[cfg(test)]
mod tests {
    #[test]
    fn inactive_tabs_release_and_recreate_pixels() {
        use super::{Tab, PageFrame, Canvas};
        let mut blank = Tab::new("about:newtab".into(), Canvas::new(320, 240), Vec::new());
        blank.discard_pixels();
        assert!(matches!(blank.canvas, PageFrame::DormantInternal));
        let (frame, links) = render_page("https://example.test/", "<p>Hello</p>", "", 320.0, 240.0, None);
        let mut tab = Tab::new("https://example.test/".into(), frame, links);
        let pixels = tab.canvas.rasterize(2.0).pixels.clone();
        tab.discard_pixels();
        assert!(matches!(tab.canvas, PageFrame::Document { raster: None, .. }));
        assert_eq!(tab.canvas.rasterize(2.0).pixels, pixels);
    }

    #[test]
    fn resource_cache_bounds_bytes_and_evicts_stale_references() {
        use super::ResourceCache;
        let mut cache = ResourceCache::default();
        for n in 0..1000 {
            cache.load(&format!("missing{n}"), || None);
        }
        assert_eq!(cache.entries.len(), ResourceCache::MAX_ENTRIES);
        cache.retain(&Default::default());
        assert_eq!(cache.bytes, 0);
        cache.load("too-big", || Some(vec![0; ResourceCache::MAX_BYTES]));
        assert!(cache.entries.is_empty());
        cache.load("tile", || Some(vec![42]));
        assert_eq!(cache.load("tile", || panic!("cache miss")), Some(vec![42]));
        cache.retain(&Default::default());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn extensions_shortcuts_target_the_same_store() {
        use super::{settings_sidebar_target, MenuEntry, CHROME_WEB_STORE, MENU_ENTRIES};

        assert_eq!(settings_sidebar_target(201.0), Some(CHROME_WEB_STORE));
        assert_eq!(settings_sidebar_target(57.0), None);
        assert!(MENU_ENTRIES.iter().any(|entry| {
            matches!(entry, MenuEntry::Item { label: "Extensions", dest, .. } if *dest == CHROME_WEB_STORE)
        }));
    }

    use super::{collect_page_styles, css, html, normalize_url, render_page, style, Color};
    use super::{decode_inline_favicon, favicon_candidates, TabStrip, TAB_BUTTON_SIZE, TAB_MAX_WIDTH};
    use rustium_url::Gurl;

    #[test]
    fn favicon_candidates_prefer_retina_sizes_and_keep_the_origin_fallback() {
        let page = Gurl::parse("https://example.test/page");
        let candidates = favicon_candidates(
            &page,
            r#"<html><head>
                <base href="/static/">
                <link rel="apple-touch-icon" href="touch.png" sizes="180x180">
                <link rel="shortcut icon" href="small.ico" sizes="16x16">
                <link rel="icon" href="retina.png" sizes="32x32">
                <link rel="icon" href="other.png" sizes="32x32">
                <link rel="icon" href="retina.png" sizes="32x32">
            </head></html>"#,
            32,
        );
        let urls: Vec<_> = candidates.iter().map(Gurl::spec).collect();
        assert_eq!(urls, [
            "https://example.test/static/retina.png",
            "https://example.test/static/other.png",
            "https://example.test/static/small.ico",
            "https://example.test/favicon.ico",
        ]);
    }

    #[test]
    fn inline_svg_favicon_preserves_aspect_ratio_and_transparency() {
        let url = concat!(
            "data:image/svg+xml,",
            "%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='16'%20height='8'%3E",
            "%3Crect%20width='16'%20height='8'%20fill='red'%20opacity='0.5'/%3E%3C/svg%3E"
        );
        let icon = decode_inline_favicon(url, 32).unwrap();
        assert_eq!((icon.width, icon.height), (32, 16));
        assert_eq!(icon.pixels[0].r, 255);
        assert!((127..=128).contains(&icon.pixels[0].a));
    }

    #[test]
    fn tab_strip_keeps_active_tab_and_new_tab_button_inside_the_window() {
        let wide = TabStrip::new(900.0, 2, 0);
        assert_eq!(wide.tab_width, TAB_MAX_WIDTH);
        let narrow = TabStrip::new(480.0, 12, 10);
        assert!(narrow.count < 12);
        assert_eq!(narrow.tab_at(narrow.close_x(10)), Some(10));
        assert_eq!(narrow.tab_at(narrow.new_tab_x()), None);
        assert!(narrow.new_tab_x() + TAB_BUTTON_SIZE <= 480.0);
    }

    #[test]
    fn rasterizes_page_text_at_the_device_scale() {
        let (mut page, _) = render_page(
            "https://example.test/",
            "<html><body><p>Rustium text clarity</p></body></html>",
            "",
            180.0,
            160.0,
            None,
        );
        let normal = page.rasterize(1.0);
        let (width, height) = (normal.width, normal.height);
        let normal_pixels = normal.pixels.clone();
        let retina = page.rasterize(2.0);
        assert_eq!((retina.width, retina.height), (2 * width, 2 * height));
        if rustium_blink::font::system_font().is_some() {
            assert!(retina.pixels.iter().enumerate().any(|(index, pixel)| {
                let x = index % retina.width;
                let y = index / retina.width;
                *pixel != normal_pixels[(y / 2) * width + x / 2]
            }));
        }
        assert_eq!(page.rasterize(1.0).pixels, normal_pixels);
    }

    #[test]
    fn applies_external_and_inline_styles_in_document_order() {
        let dom = html::parse(
            r#"<html><head>
                <style>article { background: red; }</style>
                <link rel="StyleSheet" href="site.css">
                <link rel="alternate stylesheet" href="alternate.css">
                <link rel="stylesheet" href="print.css" media="print">
                <style>article { color: green; }</style>
            </head><body><article>Styled</article></body></html>"#,
        );
        let mut sheet = css::parse("");
        collect_page_styles(&dom, &mut sheet, &mut |url| {
            assert_eq!(url, "site.css");
            Some(b"article { background-color: blue; color: red; }".to_vec())
        });
        let styled = style::style_tree(&dom, &sheet);
        let article = &styled.children[0].children[1].children[0];
        assert_eq!(
            article.value("background-color"),
            Some(&css::Value::Color(Color { r: 0, g: 0, b: 255, a: 255 }))
        );
        assert_eq!(
            article.value("color"),
            Some(&css::Value::Color(Color { r: 0, g: 128, b: 0, a: 255 }))
        );
    }

    #[test]
    fn resize_recomputes_media_rules_and_link_hit_targets() {
        let (mut frame, mut links) = render_page(
            "https://example.test/",
            r#"<html><head>
                <style media="(max-width: 499px)">a { display: none }</style>
                </head><body><a href="/next">Next</a></body></html>"#,
            "", 400.0, 300.0, None,
        );
        assert!(links.is_empty());
        frame.resize(500.0, 300.0, &mut links);
        assert_eq!(links[0].1, "https://example.test/next");
        assert_eq!(frame.rasterize(1.0).width, 500);
        frame.resize(499.0, 300.0, &mut links);
        assert!(links.is_empty());
        assert_eq!(frame.rasterize(1.0).width, 499);
    }

    #[test]
    fn resolves_links_in_rendered_pages() {
        let (_, links) = render_page(
            "https://example.test/dir/page?old=1",
            r##"<html><body>
                <a href="../next">Next</a>
                <a href="?new=2">Query</a>
                <a href="#top">Top</a>
                <a href="//cdn.example.test/doc">Document</a>
                <a href="//">Invalid</a>
            </body></html>"##,
            "",
            320.0,
            240.0,
            None,
        );
        let targets: Vec<_> = links.iter().map(|(_, url)| url.as_str()).collect();
        assert_eq!(
            targets,
            [
                "https://example.test/next",
                "https://example.test/dir/page?new=2",
                "https://example.test/dir/page?old=1#top",
                "https://cdn.example.test/doc",
            ]
        );
    }

    #[test]
    fn normalizes_explicit_web_urls_in_the_omnibox() {
        assert_eq!(
            normalize_url(" HTTPS://Example.test:443/a/../b "),
            "https://example.test/b"
        );
    }
}
