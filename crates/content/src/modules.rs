use crate::session::{read_frame, write_frame, Reply};
use rustium_v8::engine::{
    module::{ModuleLoader, ModuleRequest, Referrer},
    Context, JsNativeError, JsResult, Module, Source,
};
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

#[derive(Default)]
pub(crate) struct Loader {
    pub ipc: std::cell::Cell<bool>,
    cache: RefCell<HashMap<String, Module>>,
}

impl Loader {
    pub fn parse(&self, url: &str, source: &str, context: &mut Context) -> JsResult<Module> {
        if let Some(module) = self.cache.borrow().get(url) {
            return Ok(module.clone());
        }
        let module = Module::parse(
            Source::from_bytes(source).with_path(Path::new(url)),
            None,
            context,
        )?;
        self.cache
            .borrow_mut()
            .insert(url.to_owned(), module.clone());
        Ok(module)
    }
}

impl ModuleLoader for Loader {
    async fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        if !self.ipc.get() {
            return Err(JsNativeError::typ()
                .with_message("imports require a page session")
                .into());
        }
        let spec = request.specifier().to_std_string_lossy();
        let base = referrer.path().and_then(Path::to_str).unwrap_or("");
        if !["./", "../", "/", "https://", "http://"]
            .iter()
            .any(|prefix| spec.starts_with(prefix))
        {
            return Err(JsNativeError::typ()
                .with_message("unresolved module specifier")
                .into());
        }
        let url = rustium_url::Gurl::parse(base).resolve(&spec).to_string();
        if let Some(module) = self.cache.borrow().get(&url) {
            return Ok(module.clone());
        }
        let error = |e: String| JsNativeError::typ().with_message(e);
        write_frame(std::io::stdout().lock(), &Reply::Import(url.clone())).map_err(error)?;
        let result: Result<String, String> = read_frame(std::io::stdin().lock()).map_err(error)?;
        self.parse(&url, &result.map_err(error)?, &mut context.borrow_mut())
    }
}
