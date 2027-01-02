use crate::common::MAX_DOCUMENT_MESSAGE;
use rustium_blink::dom::Node;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Start {
    dom: Node,
    scripts: Vec<String>,
    extensions: Vec<String>,
    modules: Vec<(String, String)>,
    width: f32,
    height: f32,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum PageEvent {
    Click(Vec<usize>, f32, f32),
    Resize(f32, f32),
    Key(String, bool, bool, bool),
    Tick,
    Collect,
    Response(u32, Result<(u16, String), String>),
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Update {
    pub dom: Option<Node>,
    pub errors: Vec<String>,
    pub fetch: Vec<(u32, String)>,
    pub delay: Option<u64>,
    pub click: bool,
    pub prevented: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Import(String),
    Update(Update),
}

pub(crate) fn write_frame(mut stream: impl Write, value: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_DOCUMENT_MESSAGE {
        return Err("renderer message too large".into());
    }
    stream
        .write_all(&(bytes.len() as u64).to_le_bytes())
        .and_then(|_| stream.write_all(&bytes))
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())
}

pub(crate) fn read_frame<T: DeserializeOwned>(mut stream: impl Read) -> Result<T, String> {
    let mut length = [0; 8];
    stream.read_exact(&mut length).map_err(|e| e.to_string())?;
    let size = u64::from_le_bytes(length);
    if size > MAX_DOCUMENT_MESSAGE {
        return Err("renderer message too large".into());
    }
    let mut bytes = vec![0; size as usize];
    stream.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub fn run_document_stdio() -> Result<(), String> {
    crate::sandbox::apply_renderer_sandbox()?;
    let start: Start = read_frame(std::io::stdin().lock())?;
    let mut page = crate::script_dom::Realm::new(start.dom);
    page.enable_imports();
    let errors = page.start(&start.scripts, &start.modules, start.width, start.height);
    drop(start.scripts);
    drop(start.modules);
    let mut update = page.update(errors, true)?;
    if !start.extensions.is_empty() {
        let dom = update.dom.as_mut().unwrap();
        update
            .errors
            .extend(crate::script_dom::run_scripts(dom, &start.extensions).1);
        page.replace_dom(dom.clone());
    }
    drop(start.extensions);
    loop {
        write_frame(std::io::stdout().lock(), &Reply::Update(update))?;
        let Ok(event) = read_frame::<PageEvent>(std::io::stdin().lock()) else {
            return Ok(());
        };
        if matches!(event, PageEvent::Collect) {
            rustium_v8::engine::gc::force_collect();
            update = Update::default();
        } else {
            update = page.dispatch(event)?;
        }
    }
}

type Wake = Arc<std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>>;

/// Only send a new tree when a task changed the document. A click also
/// needs an acknowledgement so the browser can perform default navigation.
pub struct PageUpdate {
    pub dom: Option<Node>,
    pub click_prevented: Option<bool>,
}

pub struct PageSession {
    pub(crate) startup_errors: Vec<String>,
    wake: Wake,
    events: mpsc::SyncSender<PageEvent>,
    updates: mpsc::Receiver<Update>,
    closed: Arc<AtomicBool>,
}

impl Drop for PageSession {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

fn module_source(document: &str, url: &str) -> Result<String, String> {
    let response = rustium_net::fetch_same_origin(document, document, url)?;
    if !(200..300).contains(&response.status_code) {
        return Err(format!("module HTTP {}", response.status_code));
    }
    String::from_utf8(response.body).map_err(|e| e.to_string())
}

impl PageSession {
    pub fn start(
        dom: &mut Node,
        scripts: Vec<String>,
        extensions: &[&str],
        document: &str,
        base: &str,
        size: (f32, f32),
    ) -> Result<Self, String> {
        let mut modules = Vec::new();
        let mut module_bytes = 0;
        let mut module_count = 0;
        let base_url = rustium_url::Gurl::parse(base);
        for node in dom.find_by_tag("script") {
            let Some(tag) = node.as_element() else {
                continue;
            };
            if !tag
                .attr("type")
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("module"))
            {
                continue;
            }
            module_count += 1;
            if module_count > 128 {
                return Err("module limit exceeded".into());
            }
            if let Some(src) = tag.attr("src") {
                let url = base_url.resolve(src).to_string();
                match module_source(document, &url) {
                    Ok(source) => {
                        module_bytes += source.len();
                        modules.push((url, source));
                    }
                    Err(e) => eprintln!("module {url}: {e}"),
                }
            } else {
                let source = node.text_content();
                module_bytes += source.len();
                modules.push((format!("{base}#inline-{}", modules.len()), source));
            }
            if module_bytes > 6 * 1024 * 1024 {
                return Err("module size limit exceeded".into());
            }
        }
        let start = Start {
            dom: dom.clone(),
            scripts,
            extensions: extensions.iter().map(|s| s.to_string()).collect(),
            modules,
            width: size.0,
            height: size.1,
        };
        let (events, rx) = mpsc::sync_channel(64);
        let (tx, updates) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let wake = Wake::default();
        let mut session = Self {
            startup_errors: Vec::new(),
            events,
            updates,
            closed: closed.clone(),
            wake: wake.clone(),
        };
        let (document, base) = (document.to_owned(), base.to_owned());
        thread::spawn(move || {
            if let Err(e) = drive(start, rx, tx, closed, document, base, &wake) {
                eprintln!("renderer: {e}");
            }
            if let Some(notify) = wake.get() {
                notify();
            }
        });
        let mut first = session
            .updates
            .recv()
            .map_err(|_| "renderer failed to start")?;
        session.startup_errors = first.errors;
        *dom = first.dom.take().ok_or("missing initial DOM")?;
        Ok(session)
    }

    pub fn on_update(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.wake.get_or_init(|| Box::new(notify));
    }

    pub fn send(&self, event: PageEvent) -> bool {
        self.events.try_send(event).is_ok()
    }

    pub fn poll(&self) -> Result<Option<PageUpdate>, mpsc::TryRecvError> {
        match self.updates.try_recv() {
            Ok(update) => Ok(Some(PageUpdate {
                dom: update.dom,
                click_prevented: update.click.then_some(update.prevented),
            })),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn drive(
    start: Start,
    events: mpsc::Receiver<PageEvent>,
    updates: mpsc::SyncSender<Update>,
    closed: Arc<AtomicBool>,
    document: String,
    base: String,
    wake: &Wake,
) -> Result<(), String> {
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .args(["--type=renderer", "--document-ipc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    // Read independently so a stalled or looping script can be terminated
    // without waiting on a blocking pipe read.
    let (tx, replies) = mpsc::sync_channel(1);
    thread::spawn(move || {
        while let Ok(reply) = read_frame::<Reply>(&mut output) {
            if tx.send(reply).is_err() {
                break;
            }
        }
    });
    let result = (|| {
        write_frame(&mut input, &start)?;
        drop(start);
        let (network, responses) = mpsc::channel();
        let mut pending = 0usize;
        let mut imports = 0;
        let mut first = true;
        let mut click = false;
        let mut collected = false;
        loop {
            let mut update = loop {
                match replies
                    .recv_timeout(Duration::from_secs(3))
                    .map_err(|_| "renderer exited or exceeded deadline")?
                {
                    Reply::Import(url) => {
                        imports += 1;
                        if imports > 128 {
                            return Err("module limit exceeded".into());
                        }
                        write_frame(&mut input, &module_source(&document, &url))?;
                    }
                    Reply::Update(u) => break u,
                }
            };
            if let Some(error) = update.errors.first() {
                eprintln!("script: {error}");
            }
            if update.fetch.len() > 32 || pending + update.fetch.len() > 64 {
                return Err("fetch queue limit exceeded".into());
            }
            for (id, url) in update.fetch.drain(..) {
                if pending >= 8 {
                    network
                        .send(PageEvent::Response(
                            id,
                            Err("too many pending requests".into()),
                        ))
                        .ok();
                    pending += 1;
                    continue;
                }
                pending += 1;
                let (tx, document, base) = (network.clone(), document.clone(), base.clone());
                thread::spawn(move || {
                    let response = rustium_net::fetch_same_origin(&document, &base, &url)
                        .map(|r| (r.status_code, String::from_utf8_lossy(&r.body).into_owned()));
                    let _ = tx.send(PageEvent::Response(id, response));
                });
            }
            let due = update
                .delay
                .map(|ms| Instant::now() + Duration::from_millis(ms.clamp(4, 2147483647)));
            if first || click || update.dom.is_some() {
                update.click = click;
                if updates.send(update).is_err() {
                    return Ok(());
                }
                if let Some(notify) = wake.get() {
                    notify();
                }
                first = false;
            }
            let event = loop {
                if closed.load(Ordering::Acquire) {
                    return Ok(());
                }
                if let Ok(response) = responses.try_recv() {
                    pending -= 1;
                    break response;
                }
                let wait = due
                    .map(|t| t.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_secs(1));
                if wait.is_zero() {
                    break PageEvent::Tick;
                }
                // Reclaim transient Boa objects once after a burst of activity.
                // An idle renderer then sleeps until the next real input.
                let collect = !collected && due.is_none() && pending == 0;
                let wait = if pending > 0 {
                    wait.min(Duration::from_millis(10))
                } else if collect {
                    Duration::from_millis(250)
                } else {
                    wait
                };
                match events.recv_timeout(wait) {
                    Ok(event) => break event,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(mpsc::RecvTimeoutError::Timeout) if collect => break PageEvent::Collect,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            };
            collected = matches!(event, PageEvent::Collect);
            click = matches!(event, PageEvent::Click(..));
            write_frame(&mut input, &event)?;
        }
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}
