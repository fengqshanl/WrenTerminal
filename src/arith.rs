//! `$((...))` 算术展开的整数求值器。
//!
//! bash 的算术展开支持完整的 C 风格表达式；这里实现日常脚本最常用的子集：
//!
//! - 整数：十进制 `42`、十六进制 `0x2a`、八进制 `0755`、二进制 `0b1010`
//! - 运算：`+ - * / % **`（`**` 右结合）、一元 `+ -`、括号
//! - 比较：`< <= > >= == !=`
//! - 逻辑：`&& || !`（C 语义：非 0 为真，结果为 0/1）
//! - 变量：`$name`、`${name}`、裸 `name`，以及 `$?`
//!
//! 变量未定义时按 0 处理（与 bash 一致）。整体除法/取模沿用 Rust 的截断语义，
//! 除法或取模的除数为 0 时返回错误而不是 panic。

/// 变量查询回调：给定名字返回值（未定义返回 None）。
pub type VarLookup<'a> = &'a dyn Fn(&str) -> Option<i64>;

/// 对表达式求值。表达式不应包含外层 `(( ))`。
pub fn eval(expr: &str, lookup: VarLookup<'_>) -> Result<i64, String> {
    let tokens = tokenize(expr)?;
    let mut p = Parser {
        tokens,
        pos: 0,
        lookup,
    };
    let value = p.parse_expr()?;
    if p.pos != p.tokens.len() {
        return Err(format!("算术表达式有剩余内容: {}", expr));
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(i64),
    Var(String),
    Op(&'static str),
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_')
            {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Tok::Num(parse_int_literal(&text)?));
            continue;
        }
        // 变量：`$name` / `${name}` / 裸标识符
        if c == '$' {
            i += 1;
            let braced = chars.get(i) == Some(&'{');
            if braced {
                i += 1;
            }
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '?')
            {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            if braced && chars.get(i) == Some(&'}') {
                i += 1;
            }
            if name.is_empty() {
                return Err("算术展开中出现空变量名".into());
            }
            out.push(Tok::Var(name));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Var(chars[start..i].iter().collect()));
            continue;
        }
        if c == '(' {
            out.push(Tok::LParen);
            i += 1;
            continue;
        }
        if c == ')' {
            out.push(Tok::RParen);
            i += 1;
            continue;
        }

        // 双字符运算符优先匹配
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        match two.as_str() {
            "**" => {
                out.push(Tok::Op("**"));
                i += 2;
                continue;
            },
            "==" => {
                out.push(Tok::Op("=="));
                i += 2;
                continue;
            },
            "!=" => {
                out.push(Tok::Op("!="));
                i += 2;
                continue;
            },
            "<=" => {
                out.push(Tok::Op("<="));
                i += 2;
                continue;
            },
            ">=" => {
                out.push(Tok::Op(">="));
                i += 2;
                continue;
            },
            "&&" => {
                out.push(Tok::Op("&&"));
                i += 2;
                continue;
            },
            "||" => {
                out.push(Tok::Op("||"));
                i += 2;
                continue;
            },
            _ => {},
        }
        let one = match c {
            '+' => Tok::Op("+"),
            '-' => Tok::Op("-"),
            '*' => Tok::Op("*"),
            '/' => Tok::Op("/"),
            '%' => Tok::Op("%"),
            '<' => Tok::Op("<"),
            '>' => Tok::Op(">"),
            '!' => Tok::Op("!"),
            _ => return Err(format!("算术展开中出现非法字符 '{}'", c)),
        };
        out.push(one);
        i += 1;
    }
    Ok(out)
}

fn parse_int_literal(text: &str) -> Result<i64, String> {
    let lower = text.to_ascii_lowercase();
    let (radix, digits) = if let Some(rest) = lower.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = lower.strip_prefix("0b") {
        (2, rest)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, &lower[1..])
    } else {
        (10, lower.as_str())
    };
    i64::from_str_radix(digits, radix)
        .map_err(|_| format!("算术展开中的数字无效: {}", text))
}

struct Parser<'a> {
    tokens: Vec<Tok>,
    pos: usize,
    lookup: VarLookup<'a>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn take_op(&mut self, ops: &[&str]) -> Option<&'static str> {
        if let Some(Tok::Op(op)) = self.peek() {
            if ops.contains(op) {
                let op = *op;
                self.pos += 1;
                return Some(op);
            }
        }
        None
    }

    /// 逻辑或（最低优先级）
    fn parse_expr(&mut self) -> Result<i64, String> {
        let mut left = self.parse_and()?;
        while self.take_op(&["||"]).is_some() {
            let right = self.parse_and()?;
            left = if left != 0 || right != 0 { 1 } else { 0 };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<i64, String> {
        let mut left = self.parse_cmp()?;
        while self.take_op(&["&&"]).is_some() {
            let right = self.parse_cmp()?;
            left = if left != 0 && right != 0 { 1 } else { 0 };
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<i64, String> {
        let mut left = self.parse_add()?;
        while let Some(op) = self.take_op(&["==", "!=", "<=", ">=", "<", ">"]) {
            let right = self.parse_add()?;
            left = match op {
                "==" => (left == right) as i64,
                "!=" => (left != right) as i64,
                "<=" => (left <= right) as i64,
                ">=" => (left >= right) as i64,
                "<" => (left < right) as i64,
                _ => (left > right) as i64,
            };
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<i64, String> {
        let mut left = self.parse_mul()?;
        while let Some(op) = self.take_op(&["+", "-"]) {
            let right = self.parse_mul()?;
            left = if op == "+" {
                left.wrapping_add(right)
            } else {
                left.wrapping_sub(right)
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<i64, String> {
        let mut left = self.parse_unary()?;
        while let Some(op) = self.take_op(&["*", "/", "%"]) {
            let right = self.parse_unary()?;
            left = match op {
                "*" => left.wrapping_mul(right),
                "/" => {
                    if right == 0 {
                        return Err("算术展开中除以 0".into());
                    }
                    left.wrapping_div(right)
                },
                _ => {
                    if right == 0 {
                        return Err("算术展开中对 0 取模".into());
                    }
                    left.wrapping_rem(right)
                },
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<i64, String> {
        if self.take_op(&["-"]).is_some() {
            return Ok(self.parse_unary()?.wrapping_neg());
        }
        if self.take_op(&["+"]).is_some() {
            return self.parse_unary();
        }
        if self.take_op(&["!"]).is_some() {
            return Ok((self.parse_unary()? == 0) as i64);
        }
        self.parse_power()
    }

    /// `**` 右结合，且优先级高于一元负号之外的乘除。
    fn parse_power(&mut self) -> Result<i64, String> {
        let base = self.parse_atom()?;
        if self.take_op(&["**"]).is_some() {
            let exp = self.parse_unary()?;
            return Ok(pow_i64(base, exp));
        }
        Ok(base)
    }

    fn parse_atom(&mut self) -> Result<i64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(n)
            },
            Some(Tok::Var(name)) => {
                self.pos += 1;
                // `$?` 由调用方通过 lookup 提供。
                Ok((self.lookup)(&name).unwrap_or(0))
            },
            Some(Tok::LParen) => {
                self.pos += 1;
                let v = self.parse_expr()?;
                match self.peek() {
                    Some(Tok::RParen) => {
                        self.pos += 1;
                        Ok(v)
                    },
                    _ => Err("算术展开缺少右括号".into()),
                }
            },
            other => Err(format!("算术展开中出现意外的记号: {:?}", other)),
        }
    }
}

fn pow_i64(base: i64, exp: i64) -> i64 {
    if exp < 0 {
        // bash 对负指数取整为 0（除非底数为 ±1）。
        return match base {
            1 => 1,
            -1 => {
                if exp % 2 == 0 {
                    1
                } else {
                    -1
                }
            },
            _ => 0,
        };
    }
    let mut result: i64 = 1;
    let mut b = base;
    let mut e = exp as u32;
    while e > 0 {
        if e & 1 == 1 {
            result = result.wrapping_mul(b);
        }
        b = b.wrapping_mul(b);
        e >>= 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_vars(_: &str) -> Option<i64> {
        None
    }

    fn eval_plain(e: &str) -> Result<i64, String> {
        eval(e, &no_vars)
    }

    #[test]
    fn basic_arithmetic() {
        assert_eq!(eval_plain("1+2").unwrap(), 3);
        assert_eq!(eval_plain("10-3*2").unwrap(), 4);
        assert_eq!(eval_plain("(10-3)*2").unwrap(), 14);
        assert_eq!(eval_plain("7/2").unwrap(), 3);
        assert_eq!(eval_plain("7%2").unwrap(), 1);
        assert_eq!(eval_plain("2**10").unwrap(), 1024);
        assert_eq!(eval_plain("-5+3").unwrap(), -2);
    }

    #[test]
    fn power_is_right_associative() {
        // 2**(3**2) = 2**9 = 512
        assert_eq!(eval_plain("2**3**2").unwrap(), 512);
    }

    #[test]
    fn comparisons_and_logic() {
        assert_eq!(eval_plain("3>2").unwrap(), 1);
        assert_eq!(eval_plain("3<2").unwrap(), 0);
        assert_eq!(eval_plain("1&&0").unwrap(), 0);
        assert_eq!(eval_plain("1||0").unwrap(), 1);
        assert_eq!(eval_plain("!0").unwrap(), 1);
    }

    #[test]
    fn variables_are_looked_up() {
        let lookup = |name: &str| -> Option<i64> {
            match name {
                "x" => Some(7),
                "y" => Some(3),
                _ => None,
            }
        };
        assert_eq!(eval("x+y", &lookup).unwrap(), 10);
        assert_eq!(eval("$x*$y", &lookup).unwrap(), 21);
        assert_eq!(eval("${x}-${y}", &lookup).unwrap(), 4);
        // 未定义按 0
        assert_eq!(eval("undefined_var+5", &lookup).unwrap(), 5);
    }

    #[test]
    fn hex_octal_binary_literals() {
        assert_eq!(eval_plain("0x10").unwrap(), 16);
        assert_eq!(eval_plain("0b101").unwrap(), 5);
        assert_eq!(eval_plain("010").unwrap(), 8);
    }

    #[test]
    fn division_by_zero_is_error_not_panic() {
        assert!(eval_plain("1/0").is_err());
        assert!(eval_plain("1%0").is_err());
    }

    #[test]
    fn whitespace_is_ignored() {
        assert_eq!(eval_plain("  1  +  2  ").unwrap(), 3);
    }

    #[test]
    fn empty_expression_errors() {
        assert!(eval_plain("").is_err());
    }
}