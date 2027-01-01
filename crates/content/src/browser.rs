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

pub fn run_document_in_subprocess(
    dom: &mut rustium_blink::dom::Node,
    page_scripts: &[String],
    extension_scripts: &[&str],
) -> Result<Vec<String>, String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use crate::common::{DocumentReply, DocumentRequestRef, MAX_DOCUMENT_MESSAGE};

    let payload = serde_json::to_vec(&DocumentRequestRef {
        dom,
        page_scripts,
        extension_scripts,
    })
    .map_err(|error| error.to_string())?;
    if payload.len() as u64 > MAX_DOCUMENT_MESSAGE {
        return Err("page exceeds the script renderer's message size limit".into());
    }

    let mut child = Command::new(std::env::current_exe().map_err(|error| error.to_string())?)
        .args(["--type=renderer", "--document-ipc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| error.to_string())?;

    let mut stdin = child.stdin.take().expect("piped renderer input");
    let stdout = child.stdout.take().expect("piped renderer output");
    let response = thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(&payload));
        let reader = scope.spawn(move || {
            let mut response = Vec::new();
            stdout
                .take(MAX_DOCUMENT_MESSAGE + 1)
                .read_to_end(&mut response)?;
            Ok::<_, std::io::Error>(response)
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(match result {
                        Err(error) => error.to_string(),
                        _ => "JavaScript execution exceeded the renderer deadline".to_owned(),
                    });
                }
            }
        }?;
        if !status.success() {
            return Err(format!("script renderer exited with {status}"));
        }
        writer
            .join()
            .map_err(|_| "renderer input writer panicked")?
            .map_err(|error| error.to_string())?;
        reader
            .join()
            .map_err(|_| "renderer output reader panicked")?
            .map_err(|error| error.to_string())
    })?;

    if response.len() as u64 > MAX_DOCUMENT_MESSAGE {
        return Err("renderer response exceeds the size limit".into());
    }
    let reply: DocumentReply =
        serde_json::from_slice(&response).map_err(|error| error.to_string())?;
    *dom = reply.dom;
    Ok(reply.errors)
}
