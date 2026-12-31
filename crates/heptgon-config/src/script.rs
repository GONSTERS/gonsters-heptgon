//! Signal scripts: the expression grammar with `let`, `state`, `if` and functions (ADR-0058).
//!
//! A script is one function of its inputs: statements, then the value. There are no loops, no
//! recursion (a function calls only functions above it) and no way to reach a file, the network
//! or the system. The length, the depth and the operations of one run are limited.
//!
//! ```text
//! fn kwh(kw, seconds) { kw * seconds / 3600 }
//! state total = 0;
//! if running > 0 { total = total + kwh(power, dt); }
//! total
//! ```
//!
//! `dt` is the number of seconds since the last run (0 on the first). A `state` keeps its value
//! between runs; it starts again when the daemon or the connection starts.

use crate::expression::{LEVELS, Operator};

/// Most characters of a script.
pub const MAX_LENGTH: usize = 4096;
/// Most operations of one run.
pub const MAX_STEPS: u32 = 10_000;
/// Highest syntax tree: nesting and the terms of one chain.
const MAX_DEPTH: usize = 48;
/// Most `state` variables.
const MAX_STATES: usize = 16;
/// Most functions.
const MAX_FUNCTIONS: usize = 16;
/// Most variables that are visible at once.
const MAX_LOCALS: usize = 64;
/// Words that cannot be names.
const KEYWORDS: [&str; 8] = ["let", "state", "fn", "if", "else", "true", "false", "dt"];

/// Why a run has no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The run needed more than [`MAX_STEPS`] operations.
    TooManySteps,
    /// The result, a state or a condition is infinite or not a number.
    NotFinite,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Slot {
    Input(usize),
    Dt,
    State(usize),
    Local(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Builtin {
    Abs,
    Round,
    Floor,
    Ceil,
    Sqrt,
    Exp,
    Ln,
    Min,
    Max,
    Pow,
}

fn builtin(name: &str) -> Option<(Builtin, usize)> {
    Some(match name {
        "abs" => (Builtin::Abs, 1),
        "round" => (Builtin::Round, 1),
        "floor" => (Builtin::Floor, 1),
        "ceil" => (Builtin::Ceil, 1),
        "sqrt" => (Builtin::Sqrt, 1),
        "exp" => (Builtin::Exp, 1),
        "ln" => (Builtin::Ln, 1),
        "min" => (Builtin::Min, 2),
        "max" => (Builtin::Max, 2),
        "pow" => (Builtin::Pow, 2),
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(f64),
    Load(Slot),
    Negate(Box<Node>),
    Not(Box<Node>),
    Binary(Operator, Box<Node>, Box<Node>),
    Builtin(Builtin, Vec<Node>),
    Call(usize, Vec<Node>),
    If(Box<Node>, Box<Block>, Option<Box<Node>>),
    Block(Box<Block>),
}

impl Node {
    fn has_value(&self) -> bool {
        match self {
            Self::If(_, then, other) => {
                then.value.is_some() && other.as_ref().is_some_and(|o| o.has_value())
            }
            Self::Block(block) => block.value.is_some(),
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Statement {
    Set(Slot, Node),
    Run(Node),
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Block {
    statements: Vec<Statement>,
    value: Option<Node>,
}

#[derive(Debug, Clone, PartialEq)]
struct Definition {
    name: String,
    parameters: usize,
    locals: usize,
    body: Block,
}

/// A compiled script.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    states: Vec<f64>,
    functions: Vec<Definition>,
    locals: usize,
    body: Block,
}

struct Frame {
    locals: Vec<f64>,
}

struct Machine<'a> {
    functions: &'a [Definition],
    inputs: &'a [f64],
    dt: f64,
    state: Vec<f64>,
    steps: u32,
}

impl Machine<'_> {
    fn step(&mut self) -> Result<(), Fault> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            Err(Fault::TooManySteps)
        } else {
            Ok(())
        }
    }

    fn block(&mut self, block: &Block, frame: &mut Frame) -> Result<f64, Fault> {
        for statement in &block.statements {
            self.step()?;
            match statement {
                Statement::Set(slot, node) => {
                    let value = self.eval(node, frame)?;
                    let target = match slot {
                        Slot::State(i) => self.state.get_mut(*i),
                        Slot::Local(i) => frame.locals.get_mut(*i),
                        // The parser refuses to write to these.
                        Slot::Input(_) | Slot::Dt => None,
                    };
                    if let Some(target) = target {
                        *target = value;
                    }
                }
                Statement::Run(node) => {
                    self.eval(node, frame)?;
                }
            }
        }
        match &block.value {
            Some(node) => self.eval(node, frame),
            None => Ok(0.0),
        }
    }

    fn eval(&mut self, node: &Node, frame: &mut Frame) -> Result<f64, Fault> {
        self.step()?;
        Ok(match node {
            Node::Number(x) => *x,
            Node::Load(slot) => match slot {
                Slot::Input(i) => self.inputs.get(*i).copied(),
                Slot::Dt => Some(self.dt),
                Slot::State(i) => self.state.get(*i).copied(),
                Slot::Local(i) => frame.locals.get(*i).copied(),
            }
            .unwrap_or(f64::NAN),
            Node::Negate(x) => -self.eval(x, frame)?,
            Node::Not(x) => crate::expression::not(self.eval(x, frame)?),
            Node::Binary(op, a, b) => {
                let a = self.eval(a, frame)?;
                op.apply(a, self.eval(b, frame)?)
            }
            Node::Builtin(function, arguments) => {
                let mut values = [f64::NAN; 2];
                for (value, argument) in values.iter_mut().zip(arguments) {
                    *value = self.eval(argument, frame)?;
                }
                let [x, y] = values;
                match function {
                    Builtin::Abs => x.abs(),
                    Builtin::Round => x.round(),
                    Builtin::Floor => x.floor(),
                    Builtin::Ceil => x.ceil(),
                    Builtin::Sqrt => x.sqrt(),
                    Builtin::Exp => x.exp(),
                    Builtin::Ln => x.ln(),
                    // `f64::min` and `powf` can drop a NaN, so it is checked first.
                    _ if x.is_nan() || y.is_nan() => f64::NAN,
                    Builtin::Min => x.min(y),
                    Builtin::Max => x.max(y),
                    Builtin::Pow => x.powf(y),
                }
            }
            Node::Call(index, arguments) => {
                let functions = self.functions;
                let Some(function) = functions.get(*index) else {
                    return Err(Fault::NotFinite);
                };
                let mut inner = Frame {
                    locals: vec![0.0; function.locals.max(function.parameters)],
                };
                for (local, argument) in inner.locals.iter_mut().zip(arguments) {
                    *local = self.eval(argument, frame)?;
                }
                self.block(&function.body, &mut inner)?
            }
            Node::If(condition, then, other) => {
                let condition = self.eval(condition, frame)?;
                // Neither branch is the answer to a question without one.
                if !condition.is_finite() {
                    return Err(Fault::NotFinite);
                }
                if condition != 0.0 {
                    self.block(then, frame)?
                } else if let Some(other) = other {
                    self.eval(other, frame)?
                } else {
                    0.0
                }
            }
            Node::Block(block) => self.block(block, frame)?,
        })
    }
}

impl Script {
    /// The values the `state` variables start with.
    #[must_use]
    pub fn initial_state(&self) -> Vec<f64> {
        self.states.clone()
    }

    /// Runs the script once. `inputs` are in the order given to [`compile`]; `state` is changed
    /// only when the run has a value and every state stays a number.
    ///
    /// # Errors
    /// Why there is no value.
    pub fn run(&self, inputs: &[f64], dt: f64, state: &mut [f64]) -> Result<f64, Fault> {
        let mut machine = Machine {
            functions: &self.functions,
            inputs,
            dt,
            state: state.to_vec(),
            steps: 0,
        };
        let mut frame = Frame {
            locals: vec![0.0; self.locals],
        };
        let value = machine.block(&self.body, &mut frame)?;
        if !value.is_finite() || machine.state.iter().any(|s| !s.is_finite()) {
            return Err(Fault::NotFinite);
        }
        for (kept, new) in state.iter_mut().zip(machine.state) {
            *kept = new;
        }
        Ok(value)
    }
}

/// The names that the code being parsed can see.
#[derive(Default)]
struct Scope {
    locals: Vec<String>,
    most: usize,
}

struct Parser<'a> {
    code: &'a str,
    rest: &'a str,
    depth: usize,
    inputs: &'a [&'a str],
    states: Vec<(String, f64)>,
    functions: Vec<Definition>,
    scope: Scope,
    /// Inside a function, only its parameters and variables are visible.
    in_function: bool,
}

fn name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `name` can be an input, a variable or a function of a script.
#[must_use]
pub fn is_name(name: &str) -> bool {
    name.starts_with(name_start)
        && name.chars().all(name_char)
        && !KEYWORDS.contains(&name)
        && builtin(name).is_none()
}

impl<'a> Parser<'a> {
    fn space(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            match self.rest.strip_prefix("//") {
                Some(comment) => {
                    self.rest = comment.find('\n').map_or("", |end| &comment[end..]);
                }
                None => return,
            }
        }
    }

    fn eat(&mut self, symbol: &str) -> bool {
        self.space();
        match self.rest.strip_prefix(symbol) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, symbol: &str) -> Result<(), String> {
        if self.eat(symbol) {
            Ok(())
        } else {
            Err(format!("'{symbol}' expected"))
        }
    }

    fn peek_word(&mut self) -> &'a str {
        self.space();
        if !self.rest.starts_with(name_start) {
            return "";
        }
        let end = self
            .rest
            .find(|c| !name_char(c))
            .unwrap_or(self.rest.len());
        &self.rest[..end]
    }

    fn keyword(&mut self, word: &str) -> bool {
        let found = self.peek_word() == word;
        if found {
            self.rest = &self.rest[word.len()..];
        }
        found
    }

    fn word(&mut self) -> Result<&'a str, String> {
        let word = self.peek_word();
        if word.is_empty() {
            return Err("a name is expected".into());
        }
        self.rest = &self.rest[word.len()..];
        Ok(word)
    }

    fn visible(&self, name: &str) -> Option<Slot> {
        if let Some(i) = self.scope.locals.iter().rposition(|n| n == name) {
            return Some(Slot::Local(i));
        }
        if self.in_function {
            return None;
        }
        if name == "dt" {
            return Some(Slot::Dt);
        }
        if let Some(i) = self.states.iter().position(|(n, _)| n == name) {
            return Some(Slot::State(i));
        }
        self.inputs.iter().position(|n| *n == name).map(Slot::Input)
    }

    /// A name for something new.
    fn fresh(&mut self) -> Result<String, String> {
        let name = self.word()?;
        if !is_name(name) || self.visible(name).is_some() || self.function(name).is_some() {
            return Err(format!("'{name}' is already used"));
        }
        Ok(name.to_owned())
    }

    fn function(&self, name: &str) -> Option<usize> {
        self.functions.iter().position(|f| f.name == name)
    }

    fn declare(&mut self, name: String) -> Result<Slot, String> {
        if self.scope.locals.len() == MAX_LOCALS {
            return Err(format!("more than {MAX_LOCALS} variables"));
        }
        self.scope.locals.push(name);
        self.scope.most = self.scope.most.max(self.scope.locals.len());
        Ok(Slot::Local(self.scope.locals.len() - 1))
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            Err(format!("nested or chained deeper than {MAX_DEPTH}"))
        } else {
            Ok(())
        }
    }

    fn at_end(&mut self) -> bool {
        self.space();
        self.rest.is_empty() || self.rest.starts_with('}')
    }

    /// Statements and the value up to `}` or the end. `top` allows `fn` and `state`.
    fn statements(&mut self, top: bool) -> Result<Block, String> {
        let mut block = Block::default();
        while !self.at_end() {
            if self.keyword("fn") {
                if !top {
                    return Err("'fn' is only allowed at the top".into());
                }
                self.definition()?;
            } else if self.keyword("state") {
                if !top {
                    return Err("'state' is only allowed at the top".into());
                }
                self.state()?;
            } else if self.keyword("let") {
                let name = self.fresh()?;
                self.expect("=")?;
                let value = self.value()?;
                self.expect(";")?;
                let slot = self.declare(name)?;
                block.statements.push(Statement::Set(slot, value));
            } else if let Some(statement) = self.assignment()? {
                block.statements.push(statement);
            } else if self.keyword("if") {
                let node = self.condition()?;
                let ends = !self.eat(";") && self.at_end();
                if ends && node.has_value() {
                    block.value = Some(node);
                } else {
                    block.statements.push(Statement::Run(node));
                }
            } else {
                block.value = Some(self.value()?);
                break;
            }
        }
        Ok(block)
    }

    fn assignment(&mut self) -> Result<Option<Statement>, String> {
        let before = self.rest;
        let name = self.peek_word();
        if name.is_empty() {
            return Ok(None);
        }
        self.rest = &self.rest[name.len()..];
        self.space();
        if !self.rest.starts_with('=') || self.rest.starts_with("==") {
            self.rest = before;
            return Ok(None);
        }
        self.rest = &self.rest[1..];
        let slot = match self.visible(name) {
            Some(slot @ (Slot::Local(_) | Slot::State(_))) => slot,
            Some(Slot::Input(_)) => return Err(format!("'{name}' is an input and cannot change")),
            Some(Slot::Dt) => return Err("'dt' cannot change".into()),
            None => return Err(format!("'{name}' is not declared; use let")),
        };
        let value = self.value()?;
        self.expect(";")?;
        Ok(Some(Statement::Set(slot, value)))
    }

    fn state(&mut self) -> Result<(), String> {
        let name = self.fresh()?;
        self.expect("=")?;
        let negative = self.eat("-");
        let number = self.number()?.ok_or("a state starts with a number")?;
        self.expect(";")?;
        if self.states.len() == MAX_STATES {
            return Err(format!("more than {MAX_STATES} states"));
        }
        self.states
            .push((name, if negative { -number } else { number }));
        Ok(())
    }

    fn definition(&mut self) -> Result<(), String> {
        let name = self.fresh()?;
        if self.functions.len() == MAX_FUNCTIONS {
            return Err(format!("more than {MAX_FUNCTIONS} functions"));
        }
        let outer = std::mem::take(&mut self.scope);
        let was_inside = std::mem::replace(&mut self.in_function, true);
        self.expect("(")?;
        let mut parameters = 0;
        while !self.eat(")") {
            if parameters > 0 {
                self.expect(",")?;
            }
            let parameter = self.fresh()?;
            self.declare(parameter)?;
            parameters += 1;
        }
        self.expect("{")?;
        let body = self.statements(false)?;
        self.expect("}")?;
        if body.value.is_none() {
            return Err(format!("'{name}' must end with a value"));
        }
        let locals = std::mem::replace(&mut self.scope, outer).most;
        self.in_function = was_inside;
        self.functions.push(Definition {
            name,
            parameters,
            locals,
            body,
        });
        Ok(())
    }

    /// `{ ... }`; its variables end with it.
    fn block(&mut self) -> Result<Block, String> {
        self.expect("{")?;
        let seen = self.scope.locals.len();
        let block = self.statements(false)?;
        self.scope.locals.truncate(seen);
        self.expect("}")?;
        Ok(block)
    }

    /// What follows the word `if`.
    fn condition(&mut self) -> Result<Node, String> {
        self.deeper()?;
        let condition = self.value()?;
        let then = self.block()?;
        let other = if self.keyword("else") {
            Some(Box::new(if self.keyword("if") {
                self.condition()?
            } else {
                Node::Block(Box::new(self.block()?))
            }))
        } else {
            None
        };
        self.depth -= 1;
        Ok(Node::If(Box::new(condition), Box::new(then), other))
    }

    /// An expression that has a value.
    fn value(&mut self) -> Result<Node, String> {
        let node = self.binary(0)?;
        if node.has_value() {
            Ok(node)
        } else {
            Err("an 'if' that is used as a value needs a value in both branches: 'else'".into())
        }
    }

    fn binary(&mut self, level: usize) -> Result<Node, String> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        let depth = self.depth;
        let mut left = self.binary(level + 1)?;
        while let Some(&(_, op)) = operators.iter().find(|(symbol, _)| self.eat(symbol)) {
            // A chain is a tree as high as it is long.
            self.deeper()?;
            let right = self.binary(level + 1)?;
            if !(left.has_value() && right.has_value()) {
                return Err("an 'if' without 'else' has no value".into());
            }
            left = Node::Binary(op, Box::new(left), Box::new(right));
        }
        self.depth = depth;
        Ok(left)
    }

    fn unary(&mut self) -> Result<Node, String> {
        self.deeper()?;
        let node = if self.eat("-") {
            Node::Negate(Box::new(self.operand()?))
        } else if self.eat("!") {
            Node::Not(Box::new(self.operand()?))
        } else {
            self.primary()?
        };
        self.depth -= 1;
        Ok(node)
    }

    fn operand(&mut self) -> Result<Node, String> {
        let node = self.unary()?;
        if node.has_value() {
            Ok(node)
        } else {
            Err("an 'if' without 'else' has no value".into())
        }
    }

    fn number(&mut self) -> Result<Option<f64>, String> {
        self.space();
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(self.rest.len());
        let (digits, rest) = self.rest.split_at(end);
        if digits.is_empty() {
            return Ok(None);
        }
        self.rest = rest;
        digits
            .parse()
            .map(Some)
            .map_err(|_| format!("'{digits}' is not a number"))
    }

    fn arguments(&mut self, name: &str, count: usize) -> Result<Vec<Node>, String> {
        self.expect("(")?;
        let mut arguments = Vec::new();
        for i in 0..count {
            if i > 0 {
                self.expect(",")?;
            }
            arguments.push(self.value()?);
        }
        if !self.eat(")") {
            return Err(format!("'{name}' takes {count} value(s): ')' expected"));
        }
        Ok(arguments)
    }

    fn primary(&mut self) -> Result<Node, String> {
        if self.eat("(") {
            let node = self.value()?;
            self.expect(")")?;
            return Ok(node);
        }
        if let Some(number) = self.number()? {
            return Ok(Node::Number(number));
        }
        if self.keyword("true") {
            return Ok(Node::Number(1.0));
        }
        if self.keyword("false") {
            return Ok(Node::Number(0.0));
        }
        if self.keyword("if") {
            return self.condition();
        }
        if self.peek_word().is_empty() {
            return Err(if self.rest.is_empty() {
                "the script ends too early; it must end with a value".into()
            } else {
                format!("unexpected '{}'", first_line(self.rest))
            });
        }
        let name = self.word()?;
        if let Some((function, count)) = builtin(name) {
            return Ok(Node::Builtin(function, self.arguments(name, count)?));
        }
        if let Some(index) = self.function(name) {
            let count = self.functions[index].parameters;
            return Ok(Node::Call(index, self.arguments(name, count)?));
        }
        self.visible(name)
            .map(Node::Load)
            .ok_or_else(|| format!("'{name}' is not known here"))
    }

    fn line(&self) -> usize {
        let used = &self.code[..self.code.len() - self.rest.len()];
        used.matches('\n').count() + 1
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Compiles `code`; `inputs` are the names the script can read.
///
/// # Errors
/// A message that says what is wrong and on which line.
pub fn compile(code: &str, inputs: &[&str]) -> Result<Script, String> {
    if code.len() > MAX_LENGTH {
        return Err(format!("longer than {MAX_LENGTH} characters"));
    }
    if let Some(name) = inputs.iter().find(|name| !is_name(name)) {
        return Err(format!("'{name}' cannot be the name of an input"));
    }
    let mut parser = Parser {
        code,
        rest: code,
        depth: 0,
        inputs,
        states: Vec::new(),
        functions: Vec::new(),
        scope: Scope::default(),
        in_function: false,
    };
    let body = parser.statements(true).and_then(|body| {
        if !parser.at_end() || !parser.rest.is_empty() {
            Err(format!("unexpected '{}'", first_line(parser.rest)))
        } else if body.value.is_none() {
            Err("the script must end with a value".into())
        } else {
            Ok(body)
        }
    });
    match body {
        Ok(body) => Ok(Script {
            states: parser.states.iter().map(|(_, value)| *value).collect(),
            functions: parser.functions,
            locals: parser.scope.most,
            body,
        }),
        Err(message) => Err(format!("line {}: {message}", parser.line())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn script(code: &str) -> Script {
        compile(code, &["a", "b"]).unwrap_or_else(|e| unreachable!("{code}: {e}"))
    }

    fn value(code: &str) -> Result<f64, Fault> {
        let s = script(code);
        let mut state = s.initial_state();
        s.run(&[10.0, 2.0], 0.5, &mut state)
    }

    #[test]
    fn let_if_and_functions() {
        for (code, want) in [
            ("a * b", 20.0),
            ("let x = a + b; x * x", 144.0),
            ("let x = 1; x = x + a; x", 11.0),
            ("if a > b { 1 } else { 2 }", 1.0),
            ("if a < b { 1 } else if a == 10 { 2 } else { 3 }", 2.0),
            ("let x = 0; if a > 5 { x = 7; } x", 7.0),
            ("fn scale(v, k) { v * k } scale(a, b) + scale(1, 1)", 21.0),
            (
                "fn half(v) { v / 2 }\nfn quarter(v) { half(half(v)) }\nquarter(a)",
                2.5,
            ),
            ("sqrt(b + 2) + floor(2.7) + ceil(2.2) + round(1.5)", 9.0),
            ("pow(b, 3) + min(a, b) + max(a, b) + abs(-1)", 21.0),
            ("exp(0) + ln(1) // a comment\n", 1.0),
            ("let x = if a > b { a } else { b }; x + dt", 10.5),
        ] {
            assert_eq!(value(code), Ok(want), "{code}");
        }
    }

    #[test]
    fn state_is_kept_between_runs() {
        let s = script("state total = 100; total = total + a * dt; total");
        let mut state = s.initial_state();
        assert_eq!(state, [100.0]);
        assert_eq!(s.run(&[10.0, 0.0], 1.0, &mut state), Ok(110.0));
        assert_eq!(s.run(&[10.0, 0.0], 2.0, &mut state), Ok(130.0));
    }

    #[test]
    fn a_failed_run_leaves_the_state_as_it_was() {
        let s = script("state n = 1; n = n + 1; n / b");
        let mut state = s.initial_state();
        assert_eq!(s.run(&[0.0, 0.0], 1.0, &mut state), Err(Fault::NotFinite));
        assert_eq!(state, [1.0]);
        // A state that would not be a number is not kept either, whatever the result is.
        let s = script("state n = 1; n = a / b; 5");
        let mut state = s.initial_state();
        assert_eq!(s.run(&[0.0, 0.0], 1.0, &mut state), Err(Fault::NotFinite));
        assert_eq!(state, [1.0]);
    }

    #[test]
    fn a_condition_that_is_not_a_number_chooses_nothing() {
        assert_eq!(value("if 0 / 0 > 1 { 1 } else { 2 }"), Err(Fault::NotFinite));
    }

    #[test]
    fn work_is_bounded() {
        let mut code = String::from("fn f0(x) { x + x }\n");
        for i in 1..16 {
            let p = i - 1;
            code.push_str(&format!("fn f{i}(x) {{ f{p}(x) + f{p}(x) }}\n"));
        }
        code.push_str("f15(a)");
        assert_eq!(value(&code), Err(Fault::TooManySteps));
    }

    #[test]
    fn what_is_wrong_is_refused_with_the_line() {
        for (code, says) in [
            ("", "value"),
            ("c + 1", "'c'"),
            ("let x = 1;", "value"),
            ("x = 1; a", "'x'"),
            ("a = 1; a", "input"),
            ("dt = 1; a", "dt"),
            ("let a = 1; a", "'a'"),
            ("fn f(x) { f(x) } f(1)", "'f'"),
            ("fn f(x) { a } f(1)", "'a'"),
            ("state s = 0; fn f(x) { s } f(1)", "'s'"),
            ("fn min(x) { x } a", "'min'"),
            ("if a > 1 { state s = 0; } a", "state"),
            ("state s = a; s", "number"),
            ("let x = if a > 1 { 1 }; x", "else"),
            ("if a > 1 { let y = 1; } y", "'y'"),
            ("min(a)", "','"),
            ("a +", "ends"),
            ("a; b", "a; b"),
            ("let x = 1;\nlet y = ;\nx", "line 2"),
        ] {
            let error = match compile(code, &["a", "b"]) {
                Err(error) => error,
                Ok(_) => unreachable!("{code} compiled"),
            };
            if says != "a; b" {
                assert!(error.contains(says), "{code}: {error}");
            }
        }
        let chain = format!("{}1", "1+".repeat(100));
        assert!(compile(&chain, &[]).is_err_and(|e| e.contains("deeper")));
        let deep = format!("{}1{}", "(".repeat(60), ")".repeat(60));
        let long = "1+".repeat(MAX_LENGTH);
        let states: String = (0..17).map(|i| format!("state s{i} = 0;")).collect();
        for code in [deep, long, format!("{states} 1")] {
            assert!(compile(&code, &[]).is_err(), "{code}");
        }
        let ifs = format!("{}1{}", "if 1 { ".repeat(60), " }".repeat(60));
        assert!(compile(&ifs, &[]).is_err());
    }

    proptest! {
        #[test]
        fn random_text_never_panics(code in "[ -~\n]{0,400}") {
            if let Ok(s) = compile(&code, &["a", "b"]) {
                let mut state = s.initial_state();
                let _ = s.run(&[1.0, 2.0], 1.0, &mut state);
            }
        }

        #[test]
        fn text_made_of_script_words_never_panics(
            words in prop::collection::vec(
                prop::sample::select(vec![
                    "let", "state", "fn", "if", "else", "a", "x", "f", "=", ";", "(", ")",
                    "{", "}", ",", "+", "-", "!", "1", "min",
                ]),
                0..200,
            )
        ) {
            if let Ok(s) = compile(&words.join(" "), &["a"]) {
                let mut state = s.initial_state();
                let _ = s.run(&[1.0], 1.0, &mut state);
            }
        }
    }
}
