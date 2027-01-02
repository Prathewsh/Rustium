use std::cell::{Cell, RefCell};

use rustium_blink::dom::{ElementData, Node, NodeData};
use rustium_v8::engine::{
    object::{FunctionObjectBuilder, JsObject, ObjectInitializer},
    property::Attribute,
    Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction,
};
use rustium_v8::{Runtime, Value};

struct DocumentState {
    root: RefCell<Node>,
    dirty: Cell<bool>,
    elements: RefCell<std::collections::HashMap<Vec<usize>, JsObject>>,
    log: RefCell<Vec<Value>>,
}

pub fn run_scripts(dom: &mut Node, scripts: &[String]) -> (Vec<String>, Vec<String>) {
    if scripts.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut realm = Realm::new(dom.clone());
    let errors = realm.start(scripts, &[], 800.0, 600.0);
    *dom = realm.state().root.borrow().clone();
    (realm.results, errors)
}

pub(crate) struct Realm {
    runtime: Runtime,
    loader: std::rc::Rc<crate::modules::Loader>,
    results: Vec<String>,
}

impl Realm {
    pub fn new(dom: Node) -> Self {
        let loader = std::rc::Rc::new(crate::modules::Loader::default());
        let mut runtime = Runtime::with_loader(loader.clone());
        let context = runtime.context();
        context.insert_data(DocumentState {
            root: RefCell::new(dom),
            dirty: Cell::new(false),
            elements: RefCell::default(),
            log: RefCell::new(Vec::new()),
        });

        let global = context.global_object();
        for name in ["window", "self"] {
            context
                .register_global_property(JsString::from(name), global.clone(), Attribute::all())
                .unwrap();
        }

        let document = ObjectInitializer::new(context)
            .function(
                NativeFunction::from_fn_ptr(element_by_path),
                JsString::from("__at"),
                1,
            )
            .function(
                NativeFunction::from_fn_ptr(get_element_by_id),
                JsString::from("getElementById"),
                1,
            )
            .function(
                NativeFunction::from_fn_ptr(query_selector),
                JsString::from("querySelector"),
                1,
            )
            .build();
        let console = ObjectInitializer::new(context)
            .function(
                NativeFunction::from_fn_ptr(console_log),
                JsString::from("log"),
                1,
            )
            .build();
        context
            .register_global_property(JsString::from("document"), document, Attribute::all())
            .unwrap();
        context
            .register_global_property(JsString::from("console"), console, Attribute::all())
            .unwrap();

        Self {
            runtime,
            loader,
            results: Vec::new(),
        }
    }

    pub fn enable_imports(&self) {
        self.loader.ipc.set(true);
    }

    fn state(&mut self) -> &DocumentState {
        self.runtime.context().get_data::<DocumentState>().unwrap()
    }

    pub fn replace_dom(&mut self, dom: Node) {
        *self.state().root.borrow_mut() = dom;
    }

    pub fn start(
        &mut self,
        scripts: &[String],
        modules: &[(String, String)],
        width: f32,
        height: f32,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        self.eval(include_str!("document_events.js"), &mut errors);
        self.eval(
            &format!("window.innerWidth={width}; window.innerHeight={height}; void 0"),
            &mut errors,
        );
        for script in scripts {
            self.eval(script, &mut errors);
        }
        for (url, source) in modules {
            let ctx = self.runtime.context();
            match self.loader.parse(url, source, ctx) {
                Ok(module) => {
                    let promise = module.load_link_evaluate(ctx);
                    if let Err(e) = ctx.run_jobs() {
                        errors.push(e.to_string());
                    }
                    if let rustium_v8::engine::builtins::promise::PromiseState::Rejected(reason) =
                        promise.state()
                    {
                        errors.push(format!("module {url}: {}", reason.display()));
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        self.eval("__rustiumAdvanceDocument('interactive')", &mut errors);
        self.eval("__rustiumAdvanceDocument('complete')", &mut errors);
        errors
    }

    fn eval(&mut self, script: &str, errors: &mut Vec<String>) {
        let result = self.runtime.eval(script);
        let state = self.runtime.context().get_data::<DocumentState>().unwrap();
        self.results.extend(
            state
                .log
                .borrow_mut()
                .drain(..)
                .map(|entry| format!("{entry:?}")),
        );
        match result {
            Ok(Value::Undefined) => {}
            Ok(value) => self.results.push(format!("{value:?}")),
            Err(error) => errors.push(error),
        }
    }

    // Call the installed functions directly. Compiling an event (including
    // response bodies) as fresh JS source would grow the realm's interner.
    fn call(&mut self, name: JsString, args: &[JsValue]) -> JsResult<JsValue> {
        let context = self.runtime.context();
        let function = context
            .global_object()
            .get(name, context)?
            .as_callable()
            .ok_or_else(|| JsNativeError::typ().with_message("missing runtime hook"))?;
        let result = function.call(&JsValue::undefined(), args, context)?;
        context.run_jobs()?;
        Ok(result)
    }

    pub fn dispatch(
        &mut self,
        event: crate::session::PageEvent,
    ) -> Result<crate::session::Update, String> {
        let mut errors = Vec::new();
        let data = serde_json::to_value(event).map_err(|e| e.to_string())?;
        let arg = JsValue::from_json(&data, self.runtime.context()).map_err(|e| e.to_string())?;
        if let Err(error) = self.call(JsString::from("__rustiumDispatch"), &[arg]) {
            errors.push(error.to_string());
        }
        self.state().log.borrow_mut().clear();
        self.update(errors, false)
    }

    pub fn update(
        &mut self,
        errors: Vec<String>,
        initial: bool,
    ) -> Result<crate::session::Update, String> {
        let result = self
            .call(JsString::from("__rustiumDrain"), &[])
            .map_err(|e| e.to_string())?;
        let Value::String(json) = Value::from(result) else {
            return Err("invalid task state".into());
        };
        let (fetch, delay, prevented) = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        self.results.clear();
        // Mutation bindings mark the DOM instead of retaining and comparing
        // a second complete document on every timer or input event.
        let state = self.state();
        let changed = state.dirty.replace(false);
        let dom = (initial || changed).then(|| state.root.borrow().clone());
        Ok(crate::session::Update {
            dom,
            errors,
            fetch,
            delay,
            prevented,
            click: false,
        })
    }
}

fn element_by_path(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = string_arg(args, 0, context)?;
    let Ok(indices) = path
        .split('.')
        .map(str::parse::<usize>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(JsValue::null());
    };
    if node_at(
        &context.get_data::<DocumentState>().unwrap().root.borrow(),
        &indices,
    )
    .and_then(Node::as_element)
    .is_none()
    {
        return Ok(JsValue::null());
    }
    element_object(context, indices)
}

fn console_log(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let state = context.get_data::<DocumentState>().unwrap();
    state
        .log
        .borrow_mut()
        .extend(args.iter().cloned().map(Value::from));
    Ok(JsValue::undefined())
}

fn get_element_by_id(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = string_arg(args, 0, context)?;
    element_matching(context, |element| element.id() == Some(id.as_str()))
}

fn query_selector(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let selector = string_arg(args, 0, context)?;
    let selector = selector.trim();
    let bare = selector.strip_prefix(['#', '.']).unwrap_or(selector);
    if bare.is_empty()
        || !bare
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '*'))
    {
        return Err(JsNativeError::syntax()
            .with_message("expected a simple tag, class, or ID selector")
            .into());
    }
    element_matching(context, |element| {
        if let Some(id) = selector.strip_prefix('#') {
            element.id() == Some(id)
        } else if let Some(class) = selector.strip_prefix('.') {
            element.has_class(class)
        } else {
            selector == "*" || element.tag_name.eq_ignore_ascii_case(selector)
        }
    })
}

fn string_arg(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<String> {
    Ok(args
        .get(index)
        .cloned()
        .unwrap_or_default()
        .to_string(context)?
        .to_std_string_lossy())
}

fn find_path(node: &Node, path: &mut Vec<usize>, matches: &impl Fn(&ElementData) -> bool) -> bool {
    if node.as_element().is_some_and(matches) {
        return true;
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index);
        if find_path(child, path, matches) {
            return true;
        }
        path.pop();
    }
    false
}

fn node_at<'a>(mut node: &'a Node, path: &[usize]) -> Option<&'a Node> {
    for &index in path {
        node = node.children.get(index)?;
    }
    Some(node)
}

fn node_at_mut<'a>(mut node: &'a mut Node, path: &[usize]) -> Option<&'a mut Node> {
    for &index in path {
        node = node.children.get_mut(index)?;
    }
    Some(node)
}

fn element_matching(
    context: &mut Context,
    matches: impl Fn(&ElementData) -> bool,
) -> JsResult<JsValue> {
    let mut path = Vec::new();
    let state = context.get_data::<DocumentState>().unwrap();
    if !find_path(&state.root.borrow(), &mut path, &matches) {
        return Ok(JsValue::null());
    }

    element_object(context, path)
}

fn element_object(context: &mut Context, path: Vec<usize>) -> JsResult<JsValue> {
    let state = context.get_data::<DocumentState>().unwrap();
    if let Some(existing) = state.elements.borrow().get(&path) {
        return Ok(existing.clone().into());
    }
    let key = path
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let getter = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, path, context| {
                let state = context.get_data::<DocumentState>().unwrap();
                let root = state.root.borrow();
                let node = node_at(&root, path).filter(|node| node.as_element().is_some());
                Ok(node.map_or_else(JsValue::null, |node| {
                    JsString::from(node.text_content()).into()
                }))
            },
            path.clone(),
        ),
    )
    .build();
    let setter = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, args, path, context| {
                let value = string_arg(args, 0, context)?;
                let state = context.get_data::<DocumentState>().unwrap();
                let mut root = state.root.borrow_mut();
                if let Some(node) =
                    node_at_mut(&mut root, path).filter(|node| node.as_element().is_some())
                {
                    let same = match node.children.as_slice() {
                        [] => value.is_empty(),
                        [child] => matches!(&child.data, NodeData::Text(text) if *text == value),
                        _ => false,
                    };
                    if same {
                        return Ok(JsValue::undefined());
                    }
                    if node
                        .children
                        .iter()
                        .any(|child| child.as_element().is_some())
                    {
                        state
                            .elements
                            .borrow_mut()
                            .retain(|key, _| key.len() <= path.len() || !key.starts_with(path));
                    }
                    state.dirty.set(true);
                    node.children = if value.is_empty() {
                        Vec::new()
                    } else {
                        vec![Node::text(value)]
                    };
                }
                Ok(JsValue::undefined())
            },
            path.clone(),
        ),
    )
    .build();
    let get_attribute = NativeFunction::from_copy_closure_with_captures(
        |_, args, path, context| {
            let name = string_arg(args, 0, context)?;
            let state = context.get_data::<DocumentState>().unwrap();
            let root = state.root.borrow();
            let value = node_at(&root, path)
                .and_then(Node::as_element)
                .and_then(|element| element.attr(&name));
            Ok(value.map_or_else(JsValue::null, |value| JsString::from(value).into()))
        },
        path.clone(),
    );
    let set_attribute = NativeFunction::from_copy_closure_with_captures(
        |_, args, path, context| {
            let name = string_arg(args, 0, context)?.to_ascii_lowercase();
            let value = string_arg(args, 1, context)?;
            let state = context.get_data::<DocumentState>().unwrap();
            let mut root = state.root.borrow_mut();
            if let Some(node) = node_at_mut(&mut root, path) {
                if let NodeData::Element(element) = &mut node.data {
                    if element.attr(&name) != Some(value.as_str()) {
                        state.dirty.set(true);
                        element.attributes.insert(name, value);
                    }
                }
            }
            Ok(JsValue::undefined())
        },
        path.clone(),
    );

    let object = ObjectInitializer::new(context)
        .property(
            JsString::from("__path"),
            JsString::from(key),
            Attribute::empty(),
        )
        .accessor(
            JsString::from("textContent"),
            Some(getter),
            Some(setter),
            Attribute::CONFIGURABLE,
        )
        .function(get_attribute, JsString::from("getAttribute"), 1)
        .function(set_attribute, JsString::from("setAttribute"), 2)
        .build();
    context
        .get_data::<DocumentState>()
        .unwrap()
        .elements
        .borrow_mut()
        .insert(path, object.clone());
    Ok(object.into())
}

#[cfg(test)]
mod tests {
    use super::run_scripts;
    use rustium_blink::html;

    #[test]
    fn executes_modern_javascript_with_live_dom_bindings() {
        let mut dom = html::parse("<main><p id='message' class='message'>Before</p></main>");
        let scripts = vec![r#"
                if (window !== globalThis || self !== window || window.document !== document) {
                    throw new Error('incorrect window aliases');
                }
                const node = window.document.querySelector('.message');
                const items = [1, 2, 3].map(value => value * 2);
                node.textContent = `Values: ${items.join('; ')}`;
                node.setAttribute('data-ready', 'yes');
                Promise.resolve('done').then(value => node.setAttribute('data-async', value));
            "#
        .to_string()];
        let (_, errors) = run_scripts(&mut dom, &scripts);
        assert!(errors.is_empty(), "{errors:?}");
        let node = dom.find_by_id("message").unwrap();
        assert_eq!(node.text_content(), "Values: 2; 4; 6");
        let element = node.as_element().unwrap();
        assert_eq!(element.attr("data-ready"), Some("yes"));
        assert_eq!(element.attr("data-async"), Some("done"));
    }
    #[test]
    fn document_events_run_in_order_and_drain_promises() {
        let mut dom = html::parse("<p id='out'></p>");
        let script = r#"
            const out = document.getElementById("out");
            const removed = () => { out.textContent = "unexpected"; };
            document.addEventListener("DOMContentLoaded", removed);
            document.removeEventListener("DOMContentLoaded", removed);
            document.addEventListener("readystatechange", () => {
                out.textContent += document.readyState;
            }, {once: true});
            document.addEventListener("DOMContentLoaded", () => {
                Promise.resolve().then(() => { out.textContent += "-ready"; });
            });
            window.onload = () => { out.textContent += "-" + document.readyState; };
        "#;
        let (_, errors) = run_scripts(&mut dom, &[script.into()]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            dom.find_by_id("out").unwrap().text_content(),
            "interactive-ready-complete"
        );
    }

    #[test]
    fn persistent_realm_handles_click_timer_resize_and_fetch() {
        use crate::session::PageEvent;
        let mut page = super::Realm::new(html::parse("<main><button id='b'>start</button></main>"));
        let module = r#"
            const b = document.querySelector('#b');
            let count = 0;
            b.addEventListener('click', e => {
                e.preventDefault();
                b.textContent = 'click' + (++count);
                setTimeout(() => b.classList.add('ready'), 0);
            });
            document.addEventListener('click', e => {
                if (e.target === b) b.setAttribute('bubbled', 'yes');
            });
            window.onresize = () => { b.textContent = String(innerWidth); };
            fetch('/data').then(r => r.json()).then(data => b.textContent = data.msg);
            export { count };
        "#;
        let errors = page.start(
            &[],
            &[("https://example.test/main.js".into(), module.into())],
            300.0,
            200.0,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let initial = page.update(errors, true).unwrap();
        let (id, url) = &initial.fetch[0];
        assert_eq!(url, "/data");
        for n in 1..=2 {
            let click = page
                .dispatch(PageEvent::Click(vec![0, 0], 1.0, 2.0))
                .unwrap();
            assert!(click.prevented);
            let dom = click.dom.unwrap();
            let b = dom.find_by_id("b").unwrap();
            assert_eq!(b.text_content(), format!("click{n}"));
            assert_eq!(b.as_element().unwrap().attr("bubbled"), Some("yes"));
        }
        let tick = page.dispatch(PageEvent::Tick).unwrap();
        assert!(tick
            .dom
            .unwrap()
            .find_by_id("b")
            .unwrap()
            .as_element()
            .unwrap()
            .has_class("ready"));
        let resize = page.dispatch(PageEvent::Resize(510.0, 240.0)).unwrap();
        assert_eq!(
            resize.dom.unwrap().find_by_id("b").unwrap().text_content(),
            "510"
        );
        let response = page
            .dispatch(PageEvent::Response(
                *id,
                Ok((200, r#"{"msg":"done"}"#.into())),
            ))
            .unwrap();
        assert_eq!(
            response
                .dom
                .unwrap()
                .find_by_id("b")
                .unwrap()
                .text_content(),
            "done"
        );
    }

    #[test]
    fn repeated_lookups_reuse_bindings_and_unchanged_writes_skip_snapshots() {
        let mut realm = super::Realm::new(html::parse("<main id='m'><span id='s'>same</span></main>"));
        let script = r#"
            const child = document.getElementById("s");
            window.onresize = () => {
                if (document.querySelector('#s') !== child) throw Error("changed identity");
                child.textContent = "same";
            };
            window.onclick = () => { document.getElementById("m").textContent = "gone"; };
        "#;
        let errors = realm.start(&[script.into()], &[], 500.0, 400.0);
        assert!(errors.is_empty());
        realm.update(errors,true).unwrap();
        for _ in 0..50 {
            let update = realm.dispatch(crate::session::PageEvent::Resize(400.0,300.0)).unwrap();
            assert!(update.errors.is_empty());
            assert!(update.dom.is_none());
        }
        assert_eq!(realm.state().elements.borrow().len(), 1);
        let update = realm.dispatch(crate::session::PageEvent::Click(vec![0], 5.0, 5.0)).unwrap();
        assert!(update.dom.unwrap().find_by_id("s").is_none());
        assert_eq!(realm.state().elements.borrow().len(), 1);
    }

    #[test]
    fn keyboard_uses_clicked_element_and_canceled_timer_stays_canceled() {
        use crate::session::PageEvent;
        let mut page = super::Realm::new(html::parse(
            r#"<button id="b" onclick="this.textContent='go'" onkeydown="this.style.backgroundColor='red';this.textContent+=event.key">start</button>"#,
        ));
        let scripts = ["const timer = setInterval(() => { throw new Error('canceled'); }, 0); clearInterval(timer);".into()];
        let errors = page.start(&scripts, &[], 320.0, 240.0);
        let initial = page.update(errors, true).unwrap();
        assert!(initial.errors.is_empty());
        assert!(initial.delay.is_none());
        let click = page.dispatch(PageEvent::Click(vec![0], 0.0, 0.0)).unwrap();
        assert_eq!(
            click.dom.unwrap().find_by_id("b").unwrap().text_content(),
            "go"
        );
        let key = page
            .dispatch(PageEvent::Key("A".into(), true, true, false))
            .unwrap();
        let dom = key.dom.unwrap();
        let button = dom.find_by_id("b").unwrap();
        assert_eq!(button.text_content(), "goA");
        assert_eq!(
            button.as_element().unwrap().attr("style"),
            Some("background-color: red")
        );
    }
}
