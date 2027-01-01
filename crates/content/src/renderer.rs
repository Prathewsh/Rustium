use rustium_blink::layout::{layout_tree, Dimensions};
use rustium_blink::{css, html, style};
use rustium_v8::Runtime;

use crate::common::{BrowserToRenderer, IpcEndpoint, RendererToBrowser};

pub fn run_renderer(endpoint: IpcEndpoint<RendererToBrowser, BrowserToRenderer>) {
    let mut js = Runtime::new();
    while let Ok(msg) = endpoint.rx.recv() {
        match msg {
            BrowserToRenderer::LoadHtml {
                html: html_src,
                css: css_src,
                viewport_width,
                viewport_height,
            } => {
                let dom = html::parse(&html_src);
                let mut script_results = Vec::new();
                for script in dom.find_by_tag("script") {
                    let code = script.text_content();
                    if !code.trim().is_empty() {
                        match js.eval(&code) {
                            Ok(val) => script_results.push(format!("{val:?}")),
                            Err(e) => {
                                let _ = endpoint.tx.send(RendererToBrowser::Error(e));
                                continue;
                            }
                        }
                    }
                }

                let sheet = css::parse(&css_src);
                let styled = style::style_tree(&dom, &sheet);
                let (root_width, root_height) = match styled
                    .children
                    .iter()
                    .find(|n| matches!(n.display(), style::Display::Block))
                {
                    Some(root_styled) => {
                        let mut vp = Dimensions::default();
                        vp.content.width = viewport_width;
                        vp.content.height = viewport_height;
                        let layout = layout_tree(root_styled, vp);
                        (
                            layout.dimensions.content.width,
                            layout.dimensions.content.height,
                        )
                    }
                    None => (0.0, 0.0),
                };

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
