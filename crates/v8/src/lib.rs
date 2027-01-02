pub use boa_engine as engine;

use engine::{js_string, Context, JsValue, Source};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f64),
    String(String),
    Bool(bool),
    Null,
    Undefined,
    Object,
}

impl From<JsValue> for Value {
    fn from(value: JsValue) -> Self {
        if let Some(number) = value.as_number() {
            Self::Number(number)
        } else if let Some(string) = value.as_string() {
            Self::String(string.to_std_string_lossy())
        } else if let Some(boolean) = value.as_boolean() {
            Self::Bool(boolean)
        } else if value.is_null() {
            Self::Null
        } else if value.is_undefined() {
            Self::Undefined
        } else {
            Self::Object
        }
    }
}

#[derive(Debug)]
pub struct Runtime {
    context: Context,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::with_loader(std::rc::Rc::new(engine::module::MapModuleLoader::new()))
    }
}

impl Runtime {
    pub fn with_loader(loader: std::rc::Rc<impl engine::module::ModuleLoader>) -> Self {
        let mut context = Context::builder()
            .module_loader(loader)
            .can_block(false)
            .build()
            .expect("initialize JavaScript realm");
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(100_000);
        context.runtime_limits_mut().set_recursion_limit(128);
        Self { context }
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn context(&mut self) -> &mut Context {
        &mut self.context
    }

    pub fn get(&mut self, name: &str) -> Value {
        let global = self.context.global_object();
        global
            .get(js_string!(name), &mut self.context)
            .map(Value::from)
            .unwrap_or(Value::Undefined)
    }

    pub fn eval(&mut self, source: &str) -> Result<Value, String> {
        let result = self
            .context
            .eval(Source::from_bytes(source))
            .map_err(|error| error.to_string())?;
        self.context.run_jobs().map_err(|error| error.to_string())?;
        Ok(result.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_variables_arithmetic_and_strings() {
        let mut rt = Runtime::new();
        assert_eq!(
            rt.eval("let x = 2 + 3; x * 4").unwrap(),
            Value::Number(20.0)
        );
        assert_eq!(rt.eval("x === 5").unwrap(), Value::Bool(true));
        assert_eq!(
            rt.eval(r#"let s = "hi" + "!"; s"#).unwrap(),
            Value::String("hi!".to_string())
        );
    }
}
