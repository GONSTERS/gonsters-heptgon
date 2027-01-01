//! The expression grammar of derived points (FR-D07, ADR-0037).
//!
//! Numbers, `true`, `false`, point names (`temp_c`, or `[spindle/speed]` for a path), `+ - * / %`,
//! comparisons, `&& || !`, parentheses and `abs`, `min`, `max`, `round`. Everything is evaluated
//! as `f64`; `true` is 1 and `false` is 0. No scripting, no side effects, bounded cost: the length
//! and the depth of an expression are limited.

/// Most characters of an expression.
pub const MAX_LENGTH: usize = 256;
/// Deepest nesting.
const MAX_DEPTH: usize = 16;
/// Most different points in one expression.
pub const MAX_INPUTS: usize = 16;

/// A parsed expression. Inputs are numbered in the order of their first use.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// A constant.
    Number(f64),
    /// The value of input `n`.
    Input(usize),
    /// `-x`.
    Negate(Box<Expr>),
    /// `!x`.
    Not(Box<Expr>),
    /// A binary operator.
    Binary(Operator, Box<Expr>, Box<Expr>),
    /// A function of one or two arguments.
    Call(Function, Vec<Expr>),
}

/// The binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Operator {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

fn truth(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

/// `!x`. What is not a number stays so.
pub(crate) fn not(x: f64) -> f64 {
    if x.is_nan() { x } else { truth(x == 0.0) }
}

impl Operator {
    /// The result for two values.
    pub(crate) fn apply(self, a: f64, b: f64) -> f64 {
        // A comparison with NaN must not look like a real answer.
        if a.is_nan() || b.is_nan() {
            return f64::NAN;
        }
        match self {
            Self::Or => truth(a != 0.0 || b != 0.0),
            Self::And => truth(a != 0.0 && b != 0.0),
            Self::Equal => truth(a == b),
            Self::NotEqual => truth(a != b),
            Self::Less => truth(a < b),
            Self::LessEqual => truth(a <= b),
            Self::Greater => truth(a > b),
            Self::GreaterEqual => truth(a >= b),
            Self::Add => a + b,
            Self::Subtract => a - b,
            Self::Multiply => a * b,
            Self::Divide => a / b,
            Self::Remainder => a % b,
        }
    }
}

/// The functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Function {
    Abs,
    Min,
    Max,
    Round,
}

impl Expr {
    /// The value for these inputs. The result may be infinite or `NaN` (division by zero).
    #[must_use]
    pub fn eval(&self, inputs: &[f64]) -> f64 {
        match self {
            Self::Number(x) => *x,
            Self::Input(i) => inputs.get(*i).copied().unwrap_or(f64::NAN),
            Self::Negate(x) => -x.eval(inputs),
            Self::Not(x) => not(x.eval(inputs)),
            Self::Binary(op, a, b) => op.apply(a.eval(inputs), b.eval(inputs)),
            Self::Call(f, args) => {
                let mut args = args.iter().map(|a| a.eval(inputs));
                let first = args.next().unwrap_or(f64::NAN);
                match f {
                    Function::Abs => first.abs(),
                    Function::Round => first.round(),
                    // `f64::min` would drop a NaN, so it is checked first.
                    Function::Min | Function::Max => {
                        let second = args.next().unwrap_or(f64::NAN);
                        if first.is_nan() || second.is_nan() {
                            f64::NAN
                        } else if *f == Function::Min {
                            first.min(second)
                        } else {
                            first.max(second)
                        }
                    }
                }
            }
        }
    }
}

/// Parses `text` into the expression and the names of its inputs.
///
/// # Errors
/// A message that says what is wrong.
pub fn parse(text: &str) -> Result<(Expr, Vec<String>), String> {
    if text.len() > MAX_LENGTH {
        return Err(format!("longer than {MAX_LENGTH} characters"));
    }
    let mut p = Parser {
        rest: text,
        depth: 0,
        inputs: Vec::new(),
    };
    let expr = p.binary(0)?;
    p.space();
    if !p.rest.is_empty() {
        return Err(format!("unexpected '{}'", p.rest));
    }
    Ok((expr, p.inputs))
}

/// Operators by rising binding power. Longer symbols come before their prefixes.
pub(crate) const LEVELS: [&[(&str, Operator)]; 5] = [
    &[("||", Operator::Or)],
    &[("&&", Operator::And)],
    &[
        ("==", Operator::Equal),
        ("!=", Operator::NotEqual),
        ("<=", Operator::LessEqual),
        (">=", Operator::GreaterEqual),
        ("<", Operator::Less),
        (">", Operator::Greater),
    ],
    &[("+", Operator::Add), ("-", Operator::Subtract)],
    &[
        ("*", Operator::Multiply),
        ("/", Operator::Divide),
        ("%", Operator::Remainder),
    ],
];

struct Parser<'a> {
    rest: &'a str,
    depth: usize,
    inputs: Vec<String>,
}

impl<'a> Parser<'a> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start();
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

    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        while let Some(&(_, op)) = operators.iter().find(|(symbol, _)| self.eat(symbol)) {
            let right = self.binary(level + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// The one place that can recurse without end, so the depth is counted here.
    fn unary(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(format!("nested deeper than {MAX_DEPTH}"));
        }
        let expr = if self.eat("-") {
            Expr::Negate(Box::new(self.unary()?))
        } else if self.eat("!") {
            Expr::Not(Box::new(self.unary()?))
        } else {
            self.primary()?
        };
        self.depth -= 1;
        Ok(expr)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        if self.eat("(") {
            let expr = self.binary(0)?;
            self.expect(")")?;
            return Ok(expr);
        }
        if self.eat("[") {
            let (name, rest) = self.rest.split_once(']').ok_or("']' expected")?;
            self.rest = rest;
            return self.input(name.trim());
        }
        let digits = self.take(|c| c.is_ascii_digit() || c == '.');
        if !digits.is_empty() {
            return digits
                .parse()
                .map(Expr::Number)
                .map_err(|_| format!("'{digits}' is not a number"));
        }
        if !self
            .rest
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return Err(if self.rest.is_empty() {
                "the expression ends too early".into()
            } else {
                format!("unexpected '{}'", self.rest)
            });
        }
        let word = self.take(|c| c.is_ascii_alphanumeric() || c == '_');
        let function = match word {
            "true" => return Ok(Expr::Number(1.0)),
            "false" => return Ok(Expr::Number(0.0)),
            "abs" => Some((Function::Abs, 1)),
            "round" => Some((Function::Round, 1)),
            "min" => Some((Function::Min, 2)),
            "max" => Some((Function::Max, 2)),
            _ => None,
        };
        match function {
            Some((f, count)) if self.eat("(") => {
                let mut args = vec![self.binary(0)?];
                while args.len() < count {
                    self.expect(",")?;
                    args.push(self.binary(0)?);
                }
                self.expect(")")?;
                Ok(Expr::Call(f, args))
            }
            _ => self.input(word),
        }
    }

    fn take(&mut self, wanted: impl Fn(char) -> bool) -> &'a str {
        self.space();
        let end = self.rest.find(|c| !wanted(c)).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word
    }

    fn input(&mut self, name: &str) -> Result<Expr, String> {
        if let Some(i) = self.inputs.iter().position(|n| n == name) {
            return Ok(Expr::Input(i));
        }
        if self.inputs.len() == MAX_INPUTS {
            return Err(format!("more than {MAX_INPUTS} points"));
        }
        self.inputs.push(name.to_owned());
        Ok(Expr::Input(self.inputs.len() - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn value(text: &str, inputs: &[f64]) -> f64 {
        parse(text)
            .unwrap_or_else(|e| unreachable!("{text}: {e}"))
            .0
            .eval(inputs)
    }

    #[test]
    fn precedence_functions_and_names() {
        for (text, want) in [
            ("1 + 2 * 3", 7.0),
            ("(1 + 2) * 3", 9.0),
            ("10 - 4 - 3", 3.0),
            ("-a % 4", -2.0),
            ("a * 9 / 5 + 32", 50.0),
            ("a > 9 && [b/c] == 2", 1.0),
            ("!(a >= 10) || false", 0.0),
            ("max(min(a, 3), abs(-1)) + round(1.5)", 5.0),
        ] {
            assert_eq!(value(text, &[10.0, 2.0]), want, "{text}");
        }
        let (_, names) = parse("min + [b/c] + min").unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(names, ["min", "b/c"]);
    }

    #[test]
    fn what_cannot_be_computed_is_not_a_number() {
        assert!(!value("1 / 0", &[]).is_finite());
        assert!(value("0 / 0 > 1", &[]).is_nan());
        assert!(value("min(0 / 0, 1)", &[]).is_nan());
        assert!(value("!(0 / 0 > 1)", &[]).is_nan());
    }

    #[test]
    fn what_is_not_in_the_grammar_is_refused() {
        let deep = format!("{}1{}", "(".repeat(20), ")".repeat(20));
        let long = "1+".repeat(200);
        let many = (0..17)
            .map(|i| format!("p{i}"))
            .collect::<Vec<_>>()
            .join("+");
        for text in [
            "",
            "1 +",
            "a b",
            "2a",
            "1..2",
            "[a",
            "abs(1, 2)",
            "min(1)",
            "f(x)",
            "a = 1",
            "a; b",
            &deep,
            &long,
            &many,
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    proptest! {
        #[test]
        fn random_text_never_panics(text in "[ -~]{0,300}") {
            if let Ok((expr, names)) = parse(&text) {
                let _ = expr.eval(&vec![1.0; names.len()]);
            }
        }
    }
}
