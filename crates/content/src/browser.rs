use std::thread::{self, JoinHandle};

use crate::common::{create_ipc_pair, BrowserToRenderer, IpcEndpoint, RendererToBrowser};
use crate::renderer::run_renderer;

pub struct RenderProcessHost {
    endpoint: IpcEndpoint<BrowserToRenderer, RendererToBrowser>,
    handle: Option<JoinHandle<()>>,
}

impl RenderProcessHost {
    pub fn spawn() -> Self {
        let (browser_ep, renderer_ep) = create_ipc_pair();
        let handle = thread::spawn(move || run_renderer(renderer_ep));
        Self {
            endpoint: browser_ep,
            handle: Some(handle),
        }
    }

    pub fn load_html(
        &self,
        html: impl Into<String>,
        css: impl Into<String>,
        viewport_width: f32,
        viewport_height: f32,
    ) -> Result<RendererToBrowser, String> {
        self.endpoint
            .tx
            .send(BrowserToRenderer::LoadHtml {
                html: html.into(),
                css: css.into(),
                viewport_width,
                viewport_height,
            })
            .map_err(|e| e.to_string())?;
        self.endpoint.rx.recv().map_err(|e| e.to_string())
    }

    pub fn shutdown(mut self) {
        let _ = self.endpoint.tx.send(BrowserToRenderer::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_and_renderer_communicate_over_ipc() {
        let host = RenderProcessHost::spawn();
        let reply = host
            .load_html(
                r#"<div id="app"><script>let x = 2 + 3; x * 10</script></div>"#,
                "div { display: block; height: 120px; }",
                800.0,
                600.0,
            )
            .unwrap();
        assert_eq!(
            reply,
            RendererToBrowser::FrameCommitted {
                root_width: 800.0,
                root_height: 120.0,
                script_results: vec!["Number(50.0)".to_string()],
            }
        );
        host.shutdown();
    }

    #[test]
    fn evaluates_dom_binding_in_script() {
        let host = RenderProcessHost::spawn();
        let reply = host
            .load_html(
                r#"<div id="msg">Hello Rustium</div><script>console.log(document.getElementById("msg").textContent)</script>"#,
                "div { display: block; }",
                800.0,
                600.0,
            )
            .unwrap();
        assert_eq!(
            reply,
            RendererToBrowser::FrameCommitted {
                root_width: 800.0,
                root_height: 22.0,
                script_results: vec![r#"String("Hello Rustium")"#.to_string()],
            }
        );
        host.shutdown();
    }
}

pub use crate::session::{PageEvent, PageSession, PageUpdate};

/// Compatibility entry point for callers that only need the startup DOM.
pub fn run_document_in_subprocess(
    dom: &mut rustium_blink::dom::Node,
    page_scripts: &[String],
    extension_scripts: &[&str],
) -> Result<Vec<String>, String> {
    let mut session = PageSession::start(
        dom,
        page_scripts.to_vec(),
        extension_scripts,
        "about:blank",
        "about:blank",
        (800.0, 600.0),
    )?;
    Ok(std::mem::take(&mut session.startup_errors))
}
