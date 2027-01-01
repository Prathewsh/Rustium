use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f64),
    String(String),
    Bool(bool),
    Null,
    Undefined,
}

#[derive(Debug, Default)]
pub struct Runtime {
    env: HashMap<String, Value>,
}

impl Runtime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, name: &str) -> Value {
        self.env.get(name).cloned().unwrap_or(Value::Undefined)
    }

    pub fn eval(&mut self, source: &str) -> Result<Value, String> {
        let mut last = Value::Undefined;
        for stmt in source.split(';') {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            if let Some(rest) = s.strip_prefix("let ") {
                let (name, expr) = rest
                    .split_once('=')
                    .ok_or_else(|| format!("expected '=' in let statement: {s}"))?;
                let val = self.eval_expr(expr.trim())?;
                self.env.insert(name.trim().to_string(), val.clone());
                last = Value::Undefined;
            } else {
                last = self.eval_expr(s)?;
            }
        }
        Ok(last)
    }

    fn eval_expr(&self, expr: &str) -> Result<Value, String> {
        if let Some((lhs, rhs)) = expr.split_once("===") {
            return Ok(Value::Bool(
                self.eval_expr(lhs.trim())? == self.eval_expr(rhs.trim())?,
            ));
        }
        if let Some((lhs, rhs)) = expr.split_once('+') {
            let l = self.eval_expr(lhs.trim())?;
            let r = self.eval_expr(rhs.trim())?;
            return match (l, r) {
                (Value::Number(a), Value::Number(b)) => Ok(Value::Number(a + b)),
                (Value::String(a), Value::String(b)) => Ok(Value::String(format!("{a}{b}"))),
                (a, b) => Err(format!("unsupported '+' operands: {a:?}, {b:?}")),
            };
        }
        if let Some((lhs, rhs)) = expr.split_once('-') {
            let (l, r) = (self.eval_expr(lhs.trim())?, self.eval_expr(rhs.trim())?);
            if let (Value::Number(a), Value::Number(b)) = (l, r) {
                return Ok(Value::Number(a - b));
            }
            return Err("'-' requires numbers".to_string());
        }
        if let Some((lhs, rhs)) = expr.split_once('*') {
            let (l, r) = (self.eval_expr(lhs.trim())?, self.eval_expr(rhs.trim())?);
            if let (Value::Number(a), Value::Number(b)) = (l, r) {
                return Ok(Value::Number(a * b));
            }
            return Err("'*' requires numbers".to_string());
        }
        if let Some((lhs, rhs)) = expr.split_once('/') {
            let (l, r) = (self.eval_expr(lhs.trim())?, self.eval_expr(rhs.trim())?);
            if let (Value::Number(a), Value::Number(b)) = (l, r) {
                return Ok(Value::Number(a / b));
            }
            return Err("'/' requires numbers".to_string());
        }

        if expr == "true" {
            return Ok(Value::Bool(true));
        }
        if expr == "false" {
            return Ok(Value::Bool(false));
        }
        if expr == "null" {
            return Ok(Value::Null);
        }
        if expr == "undefined" {
            return Ok(Value::Undefined);
        }
        if (expr.starts_with('"') && expr.ends_with('"') && expr.len() >= 2)
            || (expr.starts_with('\'') && expr.ends_with('\'') && expr.len() >= 2)
        {
            return Ok(Value::String(expr[1..expr.len() - 1].to_string()));
        }
        if let Ok(n) = expr.parse::<f64>() {
            return Ok(Value::Number(n));
        }
        if expr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return Ok(self.get(expr));
        }

        Err(format!("unsupported expression: {expr}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_variables_arithmetic_and_strings() {
        let mut rt = Runtime::new();
        assert_eq!(rt.eval("let x = 2 + 3; x * 4").unwrap(), Value::Number(20.0));
        assert_eq!(rt.eval("x === 5").unwrap(), Value::Bool(true));
        assert_eq!(
            rt.eval(r#"let s = "hi" + "!"; s"#).unwrap(),
            Value::String("hi!".to_string())
        );
    }
}
