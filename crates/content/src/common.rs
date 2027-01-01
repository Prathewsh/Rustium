use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug, Clone)]
pub enum BrowserToRenderer {
    LoadHtml {
        html: String,
        css: String,
        viewport_width: f32,
        viewport_height: f32,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RendererToBrowser {
    FrameCommitted {
        root_width: f32,
        root_height: f32,
        script_results: Vec<String>,
    },
    Error(String),
}

pub struct IpcEndpoint<Tx, Rx> {
    pub tx: Sender<Tx>,
    pub rx: Receiver<Rx>,
}

pub fn create_ipc_pair() -> (
    IpcEndpoint<BrowserToRenderer, RendererToBrowser>,
    IpcEndpoint<RendererToBrowser, BrowserToRenderer>,
) {
    let (b2r_tx, b2r_rx) = mpsc::channel();
    let (r2b_tx, r2b_rx) = mpsc::channel();
    (
        IpcEndpoint {
            tx: b2r_tx,
            rx: r2b_rx,
        },
        IpcEndpoint {
            tx: r2b_tx,
            rx: b2r_rx,
        },
    )
}

pub(crate) const MAX_DOCUMENT_MESSAGE: u64 = 16 * 1024 * 1024;

#[derive(serde::Serialize)]
pub(crate) struct DocumentRequestRef<'a> {
    pub dom: &'a rustium_blink::dom::Node,
    pub page_scripts: &'a [String],
    pub extension_scripts: &'a [&'a str],
}

#[derive(serde::Deserialize)]
pub(crate) struct DocumentRequest {
    pub dom: rustium_blink::dom::Node,
    pub page_scripts: Vec<String>,
    pub extension_scripts: Vec<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct DocumentReply {
    pub dom: rustium_blink::dom::Node,
    pub errors: Vec<String>,
}
