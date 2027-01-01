use std::cell::RefCell;

use rustium_blink::dom::{ElementData, Node, NodeData};
use rustium_v8::engine::{
    object::{FunctionObjectBuilder, ObjectInitializer},
    property::Attribute,
    Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction,
};
use rustium_v8::{Runtime, Value};

struct DocumentState {
    root: RefCell<Node>,
    log: RefCell<Vec<Value>>,
}

pub fn run_scripts(dom: &mut Node, scripts: &[String]) -> (Vec<String>, Vec<String>) {
    if scripts.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut runtime = Runtime::new();
    let context = runtime.context();
    context.insert_data(DocumentState {
        root: RefCell::new(std::mem::replace(dom, Node::document(Vec::new()))),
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

    let mut results = Vec::new();
    let mut errors = Vec::new();
    for script in scripts {
        let result = runtime.eval(script);
        let state = runtime.context().get_data::<DocumentState>().unwrap();
        results.extend(
            state
                .log
                .borrow_mut()
                .drain(..)
                .map(|entry| format!("{entry:?}")),
        );
        match result {
            Ok(Value::Undefined) => {}
            Ok(value) => results.push(format!("{value:?}")),
            Err(error) => errors.push(error),
        }
    }
    *dom = runtime
        .context()
        .remove_data::<DocumentState>()
        .unwrap()
        .root
        .into_inner();
    (results, errors)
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
                    element.attributes.insert(name, value);
                }
            }
            Ok(JsValue::undefined())
        },
        path,
    );

    Ok(ObjectInitializer::new(context)
        .accessor(
            JsString::from("textContent"),
            Some(getter),
            Some(setter),
            Attribute::CONFIGURABLE,
        )
        .function(get_attribute, JsString::from("getAttribute"), 1)
        .function(set_attribute, JsString::from("setAttribute"), 2)
        .build()
        .into())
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
}
