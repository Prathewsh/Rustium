use std::io::{self, BufRead, Read, Write};

use rustium_blink::dom::Node;
use rustium_blink::layout::{layout_tree, Dimensions};
use rustium_blink::{css, html, style};

use crate::common::{
    BrowserToRenderer, DocumentReply, DocumentRequest, IpcEndpoint, RendererToBrowser,
    MAX_DOCUMENT_MESSAGE,
};
use crate::script_dom::run_scripts;

pub fn collect_page_scripts(
    dom: &Node,
    mut fetch: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<String> {
    let mut immediate = Vec::new();
    let mut deferred = Vec::new();
    let mut total_bytes = 0;
    for node in dom.find_by_tag("script") {
        let Some(script) = node.as_element() else {
            continue;
        };
        if script.attr("type").is_some_and(|kind| {
            !matches!(
                kind.trim().to_ascii_lowercase().as_str(),
                "" | "text/javascript" | "application/javascript"
            )
        }) {
            continue;
        }
        let source = match script.attr("src") {
            Some(url) => fetch(url)
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .unwrap_or_default(),
            None => node.text_content(),
        };
        if source.trim().is_empty() || source.len() > 2 * 1024 * 1024 {
            continue;
        }
        total_bytes += source.len();
        if total_bytes > 6 * 1024 * 1024 {
            break;
        }
        if script.attr("src").is_some()
            && script.attr("defer").is_some()
            && script.attr("async").is_none()
        {
            deferred.push(source);
        } else {
            immediate.push(source);
        }
    }
    immediate.extend(deferred);
    immediate
}

pub fn run_content_scripts<'a>(
    dom: &mut Node,
    scripts: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    run_scripts(
        dom,
        &scripts.into_iter().map(str::to_owned).collect::<Vec<_>>(),
    )
    .1
}

pub fn run_document_stdio() -> Result<(), String> {
    crate::sandbox::apply_renderer_sandbox()?;
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_DOCUMENT_MESSAGE + 1)
        .read_to_end(&mut input)
        .map_err(|error| error.to_string())?;
    if input.len() as u64 > MAX_DOCUMENT_MESSAGE {
        return Err("renderer input exceeds the size limit".into());
    }
    let DocumentRequest {
        mut dom,
        page_scripts,
        extension_scripts,
    } = serde_json::from_slice(&input).map_err(|error| error.to_string())?;
    let (_, mut errors) = run_scripts(&mut dom, &page_scripts);
    errors.extend(run_scripts(&mut dom, &extension_scripts).1);
    serde_json::to_writer(io::stdout().lock(), &DocumentReply { dom, errors })
        .map_err(|error| error.to_string())
}

pub fn run_renderer_stdio() {
    if let Err(error) = crate::sandbox::apply_renderer_sandbox() {
        eprintln!("[ERROR:sandbox] {error}");
        return;
    }
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(html_source) = line else { break };
        if html_source == "__RUSTIUM_SHUTDOWN__" {
            break;
        }
        let mut dom = html::parse(&html_source);
        let scripts = collect_page_scripts(&dom, |_| None);
        let (results, _) = run_scripts(&mut dom, &scripts);
        if writeln!(stdout, "COMMIT scripts={}", results.len())
            .and_then(|_| stdout.flush())
            .is_err()
        {
            break;
        }
    }
}

pub fn run_renderer(endpoint: IpcEndpoint<RendererToBrowser, BrowserToRenderer>) {
    while let Ok(message) = endpoint.rx.recv() {
        match message {
            BrowserToRenderer::LoadHtml {
                html: html_source,
                css: css_source,
                viewport_width,
                viewport_height,
            } => {
                let mut dom = html::parse(&html_source);
                let scripts = collect_page_scripts(&dom, |_| None);
                let (script_results, errors) = run_scripts(&mut dom, &scripts);
                if let Some(error) = errors.into_iter().next() {
                    let _ = endpoint.tx.send(RendererToBrowser::Error(error));
                    continue;
                }

                let sheet = css::parse(&css_source);
                let styled = style::style_tree(&dom, &sheet);
                let (root_width, root_height) = styled
                    .children
                    .iter()
                    .find(|node| node.display().is_block())
                    .map_or((0.0, 0.0), |root| {
                        let mut viewport = Dimensions::default();
                        viewport.content.width = viewport_width;
                        viewport.content.height = viewport_height;
                        let layout = layout_tree(root, viewport);
                        (
                            layout.dimensions.content.width,
                            layout.dimensions.content.height,
                        )
                    });

                let _ = endpoint.tx.send(RendererToBrowser::FrameCommitted {
                    root_width,
                    root_height,
                    script_results,
                });
            }
            BrowserToRenderer::Shutdown => break,
        }
    }
}
