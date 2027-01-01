use rustium_blink::dom::Node;
use rustium_blink::layout::{layout_tree, Dimensions};
use rustium_blink::{css, html, style};
use rustium_v8::{Runtime, Value};

use crate::common::{BrowserToRenderer, IpcEndpoint, RendererToBrowser};

fn eval_script_with_dom(js: &mut Runtime, dom: &Node, code: &str) -> Result<Value, String> {
    let mut last = Value::Undefined;
    for stmt in code.split(';') {
        let s = stmt.trim();
        if s.is_empty() {
            continue;
        }
        if let Some(arg) = s
            .strip_prefix("console.log(")
            .and_then(|r| r.strip_suffix(')'))
        {
            let val = eval_dom_expr(js, dom, arg.trim())?;
            last = val;
        } else if s.starts_with("document.getElementById(") {
            last = eval_dom_expr(js, dom, s)?;
        } else {
            last = js.eval(s)?;
        }
    }
    Ok(last)
}

fn eval_dom_expr(js: &mut Runtime, dom: &Node, expr: &str) -> Result<Value, String> {
    if let Some(rest) = expr.strip_prefix("document.getElementById(") {
        if let Some((arg, tail)) = rest.split_once(')') {
            let id = arg.trim().trim_matches(|c| c == '"' || c == '\'');
            let node = dom.find_by_id(id);
            if tail.trim() == ".textContent" {
                return Ok(match node {
                    Some(n) => Value::String(n.text_content()),
                    None => Value::Null,
                });
            }
            return Ok(match node {
                Some(_) => Value::String(format!("[Element #{id}]")),
                None => Value::Null,
            });
        }
    }
    js.eval(expr)
}

pub fn run_renderer_stdio() {
    use std::io::{self, BufRead, Write};
    if let Err(err) = crate::sandbox::apply_renderer_sandbox() {
        eprintln!("[ERROR:sandbox] {err}");
        return;
    }
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut js = Runtime::new();
    for line in stdin.lock().lines() {
        let Ok(html_src) = line else {
            break;
        };
        if html_src == "__RUSTIUM_SHUTDOWN__" {
            break;
        }
        let dom = html::parse(&html_src);
        let mut script_results = Vec::new();
        for script in dom.find_by_tag("script") {
            let code = script.text_content();
            if !code.trim().is_empty() {
                if let Ok(val) = eval_script_with_dom(&mut js, &dom, &code) {
                    script_results.push(format!("{val:?}"));
                }
            }
        }
        let _ = writeln!(stdout, "COMMIT scripts={}", script_results.len());
        let _ = stdout.flush();
    }
}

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
                        match eval_script_with_dom(&mut js, &dom, &code) {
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
