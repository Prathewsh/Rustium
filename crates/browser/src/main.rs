use std::fs;
use std::process::ExitCode;

use rustium_base::command_line::CommandLine;
use rustium_base::logging::{log, Level};
use rustium_base::Id;
use rustium_blink::layout::{layout_tree, Dimensions};
use rustium_blink::painting::{build_display_list, Canvas};
use rustium_blink::{css, html, style};
use rustium_cc::{Compositor, Layer, LayerTree};
use rustium_content::browser::RenderProcessHost;
use rustium_content::common::RendererToBrowser;
use rustium_net::{fetch_http, HttpRequest};
use rustium_url::Gurl;

fn main() -> ExitCode {
    let cli = CommandLine::from_env();
    let Some(target) = cli.args().first() else {
        log(
            Level::Error,
            "browser",
            "usage: rustium-browser [--css=<path>] [--out=<path.ppm>] [--width=<px>] [--height=<px>] <url|file>",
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

    if let Some(out_path) = cli.switch_value("out") {
        let dom = html::parse(&html_source);
        let stylesheet = css::parse(&css_source);
        let styled = style::style_tree(&dom, &stylesheet);
        if let Some(root_styled) = styled
            .children
            .iter()
            .find(|n| matches!(n.display(), style::Display::Block))
        {
            let mut viewport = Dimensions::default();
            viewport.content.width = width;
            viewport.content.height = height;
            let layout_root = layout_tree(root_styled, viewport);
            let display_list = build_display_list(&layout_root);
            let tree = LayerTree {
                root: Layer::new(Id(1), display_list),
            };
            let canvas = Compositor::composite(&tree, width as usize, height as usize);
            if let Err(e) = write_ppm(out_path, &canvas) {
                log(Level::Error, "browser", &format!("failed to write ppm: {e}"));
                return ExitCode::FAILURE;
            }
            log(Level::Info, "browser", &format!("wrote {out_path}"));
        }
    }

    ExitCode::SUCCESS
}

fn load_source(target: &str) -> Result<String, String> {
    if target.starts_with("http://") {
        let url = Gurl::parse(target);
        let req = HttpRequest::get(url);
        let res = fetch_http(&req).map_err(|e| format!("network error: {e:?}"))?;
        Ok(res.body_text())
    } else {
        fs::read_to_string(target).map_err(|e| format!("failed to read {target}: {e}"))
    }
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
