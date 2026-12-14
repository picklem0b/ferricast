//! Preprocessor facts: configuration conditions and macro classification.
//!
//! The exporter reports the `#define`s it saw and the line ranges each
//! conditional branch covers. This module turns that into the TIR view: a
//! boolean condition per region, and a class for every macro (document 05
//! sections 6 and 7).
//!
//! Parsing is deliberately narrow. A condition is built from `defined(NAME)`,
//! bare atom names, `!`, `&&`, `||` and parentheses. Anything else — a value
//! comparison, a function-like test, `#if 0` written with arithmetic — is
//! refused with a message naming the construct, because emitting a `cfg` for a
//! condition ferricast did not understand would select code in configurations the
//! C build never compiled.

use std::collections::BTreeSet;

use ferricast_ir::{is_compiler_atom, platform_cfg, AtomKind, ConfigCondition};
use ferricast_schema as schema;

/// How a macro is used, which decides its Rust target (document 05 section 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroClass {
    /// An object-like macro with a constant value: `const`.
    ObjectConstant,
    /// An object-like macro whose body is an expression ferricast does not
    /// evaluate: expanded at every use.
    ObjectExpr,
    /// A function-like macro that uses each parameter at most once.
    FnExprPure,
    /// A function-like macro that evaluates a parameter more than once.
    FnExprMultiEval,
    /// A statement-like macro, typically a `do { } while (0)` wrapper.
    FnStmt,
    /// A macro whose body returns, jumps or leaves the caller.
    ControlFlow,
    /// A macro whose body declares something.
    DeclGenerating,
    /// A macro that expands to a type.
    TypeMacro,
    /// A macro that stringifies or pastes tokens.
    StringifyPaste,
    /// A macro that uses `__VA_ARGS__`.
    Variadic,
    /// A list macro: one parameter applied with different arguments at several
    /// places, the `#define LIST(X) X(a) X(b)` shape.
    XMacro,
    /// A defined-or-not switch: `#define USE_FAST` with no replacement list.
    FeatureToggle,
    /// An include guard: a file-scope `#define FOO_H` with no body.
    IncludeGuard,
}

/// Whether a name looks like an include guard.
///
/// Guards are removed, not emitted: a module replaces them. The check is on the
/// name because that is all the exporter keeps, and matching too eagerly only
/// costs a feature toggle its own `#[cfg]`.
pub fn is_include_guard(name: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "_H",
        "_H_",
        "_H__",
        "_HH",
        "_HPP",
        "_HPP_",
        "_HXX",
        "_HXX_",
        "_INCLUDED",
        "_INCLUDED_",
        "_INCLUDED__",
    ];
    SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// Classify one macro definition.
pub fn classify(definition: &schema::MacroDef) -> MacroClass {
    let body = definition.body.trim();
    if definition.params.is_none() {
        if body.is_empty() {
            return if is_include_guard(&definition.name) {
                MacroClass::IncludeGuard
            } else {
                MacroClass::FeatureToggle
            };
        }
        return if constant(definition).is_some() {
            MacroClass::ObjectConstant
        } else {
            MacroClass::ObjectExpr
        };
    }

    if body.is_empty() {
        return MacroClass::FnStmt;
    }
    if body.contains("__VA_ARGS__") {
        return MacroClass::Variadic;
    }
    if has_word(body, &["return", "goto", "break", "continue"]) {
        return MacroClass::ControlFlow;
    }
    // A statement wrapper is recognized before the declaration check because
    // its body contains the semicolons of the statements it wraps.
    if first_word(body) == Some("do") {
        return MacroClass::FnStmt;
    }
    if body.contains(';') {
        return MacroClass::DeclGenerating;
    }
    if has_paste_or_stringify(body) {
        return MacroClass::StringifyPaste;
    }
    if has_word(
        body,
        &[
            "struct", "union", "enum", "int", "char", "short", "long", "float", "double", "void",
            "unsigned", "signed", "const",
        ],
    ) {
        return MacroClass::TypeMacro;
    }

    let params = definition
        .params
        .as_ref()
        .expect("function-like macros have parameters");
    if is_x_macro(body, params) {
        return MacroClass::XMacro;
    }
    for param in params {
        if count_word(body, param) > 1 {
            return MacroClass::FnExprMultiEval;
        }
    }
    MacroClass::FnExprPure
}

/// A constant an object-like macro stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConstantValue {
    /// An integer, as the bit pattern TIR stores.
    Int(i64),
    /// A floating-point value.
    Float(f64),
}

/// The C type of a macro constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstantType {
    /// An integer type: width, signedness and the C spelling to emit.
    Int {
        bits: u8,
        signed: bool,
        spelling: &'static str,
    },
    /// A floating-point type.
    Float { bits: u16, spelling: &'static str },
}

/// The value and type of a constant macro.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacroConstant {
    pub value: ConstantValue,
    pub ty: ConstantType,
}

/// The constant an object-like macro stands for, when it is a literal.
///
/// Only a single integer or floating literal counts, optionally negated and
/// parenthesized. A constant expression (`(1u << 5)`, `SIZE + 1`) needs a C
/// constant evaluator, which is the next increment; those macros classify as
/// `ObjectExpr` and stay expanded.
pub fn constant(definition: &schema::MacroDef) -> Option<MacroConstant> {
    if definition.params.is_some() {
        return None;
    }
    parse_constant(definition.body.trim())
}

fn parse_constant(text: &str) -> Option<MacroConstant> {
    let mut text = text.trim();
    while text.starts_with('(') && text.ends_with(')') && balanced(&text[1..text.len() - 1]) {
        text = text[1..text.len() - 1].trim();
    }
    if text.is_empty() {
        return None;
    }

    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest.trim()),
        None => (false, text.strip_prefix('+').unwrap_or(text).trim()),
    };

    // A radix prefix decides which characters are digits, so `0xE5` is not
    // mistaken for a float and `0x1Fu` keeps its unsigned suffix.
    let prefix = if digits.starts_with("0x") || digits.starts_with("0X") {
        Some(16)
    } else if digits.starts_with("0b") || digits.starts_with("0B") {
        Some(2)
    } else {
        None
    };
    let is_float =
        prefix.is_none() && (digits.contains('.') || digits.contains('e') || digits.contains('E'));

    if is_float {
        let (number, suffix) = split_float(digits)?;
        let number = normalized_float(number);
        let value: f64 = number.parse().ok()?;
        let value = if negative { -value } else { value };
        let ty = match suffix {
            "" => ConstantType::Float {
                bits: 64,
                spelling: "double",
            },
            "f" | "F" => ConstantType::Float {
                bits: 32,
                spelling: "float",
            },
            "l" | "L" => ConstantType::Float {
                bits: 64,
                spelling: "long double",
            },
            _ => return None,
        };
        return Some(MacroConstant {
            value: ConstantValue::Float(value),
            ty,
        });
    }

    let (number, suffix) = match prefix {
        Some(16) => split_radix(digits, 2, |character| character.is_ascii_hexdigit())?,
        Some(2) => split_radix(digits, 2, |character| matches!(character, '0' | '1'))?,
        _ => {
            let start = usize::from(digits.len() > 1 && digits.starts_with('0'));
            let radix = if start == 1 { 8 } else { 10 };
            let digits_end = digits
                .char_indices()
                .skip(start)
                .find(|(_, character)| !character.is_digit(radix))
                .map(|(index, _)| index)
                .unwrap_or(digits.len());
            if digits_end == start {
                return None;
            }
            digits.split_at(digits_end)
        }
    };

    let unsigned = suffix.contains(['u', 'U']);
    let longs = suffix
        .chars()
        .filter(|character| *character == 'l' || *character == 'L')
        .count();
    let rest: String = suffix
        .chars()
        .filter(|character| !matches!(character, 'u' | 'U' | 'l' | 'L'))
        .collect();
    if !rest.is_empty() || longs > 2 {
        return None;
    }

    let (radix, body) = if let Some(hex) = number.strip_prefix("0x").or(number.strip_prefix("0X")) {
        (16, hex)
    } else if let Some(binary) = number.strip_prefix("0b").or(number.strip_prefix("0B")) {
        (2, binary)
    } else if number.len() > 1 && number.starts_with('0') {
        (8, &number[1..])
    } else {
        (10, number)
    };
    let _ = prefix;
    let magnitude = u64::from_str_radix(body, radix).ok()?;

    let bits = if longs >= 1 { 64 } else { 32 };
    let spelling = match (bits, unsigned) {
        (32, false) => "int",
        (32, true) => "unsigned int",
        (64, false) if longs >= 2 => "long long",
        (64, false) => "long",
        (64, true) if longs >= 2 => "unsigned long long",
        _ => "unsigned long",
    };
    let value = if negative {
        if unsigned {
            return None;
        }
        let magnitude = i64::try_from(magnitude).ok()?;
        magnitude.checked_neg()?
    } else {
        // An unsigned literal whose value does not fit `i64` keeps its bit
        // pattern, which the translator renders back at its own width.
        magnitude as i64
    };

    Some(MacroConstant {
        value: ConstantValue::Int(value),
        ty: ConstantType::Int {
            bits,
            signed: !unsigned,
            spelling,
        },
    })
}

/// Parse one region condition into a TIR condition.
///
/// `text` is preprocessor syntax as the exporter recorded it, for example
/// `defined(USE_FAST)` or `!defined(DEBUG) && (VERSION)`.
pub fn parse_condition(text: &str) -> Result<ConfigCondition, String> {
    parse_condition_with(text, &BTreeSet::new())
}

/// Parse a condition, classifying a bare atom that names a literal macro as a
/// value atom.
///
/// `#if VERSION` tests the value of `VERSION`, not whether it is defined, so a
/// name that is a literal macro is a value atom and cannot become a Cargo
/// feature. A `defined(VERSION)` test keeps its definedness classification.
pub fn parse_condition_with(
    text: &str,
    values: &BTreeSet<String>,
) -> Result<ConfigCondition, String> {
    let tokens = tokenize(text)?;
    let mut parser = Parser {
        tokens: &tokens,
        position: 0,
        source: text,
        values,
    };
    let condition = parser.parse_or()?;
    if parser.position != tokens.len() {
        return Err(format!(
            "condition `{text}` has trailing `{}`",
            parser.describe(parser.position)
        ));
    }
    Ok(condition)
}

/// Classify one atom of a condition.
pub fn classify_atom(name: &str) -> AtomKind {
    classify_atom_with(name, &BTreeSet::new())
}

fn classify_atom_with(name: &str, values: &BTreeSet<String>) -> AtomKind {
    if is_compiler_atom(name) {
        AtomKind::Compiler
    } else if platform_cfg(name).is_some() {
        AtomKind::Platform
    } else if values.contains(name) {
        AtomKind::Value
    } else {
        AtomKind::Feature
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Number(String),
    Defined,
    Not,
    And,
    Or,
    Open,
    Close,
    Other(char),
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            ' ' | '\t' | '\r' | '\n' => {}
            '(' => tokens.push(Token::Open),
            ')' => tokens.push(Token::Close),
            '!' => {
                if characters.peek() == Some(&'=') {
                    characters.next();
                    tokens.push(Token::Other('≠'));
                } else {
                    tokens.push(Token::Not);
                }
            }
            '&' => {
                if characters.peek() == Some(&'&') {
                    characters.next();
                    tokens.push(Token::And);
                } else {
                    tokens.push(Token::Other('&'));
                }
            }
            '|' => {
                if characters.peek() == Some(&'|') {
                    characters.next();
                    tokens.push(Token::Or);
                } else {
                    tokens.push(Token::Other('|'));
                }
            }
            character if character.is_ascii_alphabetic() || character == '_' => {
                let mut name = String::from(character);
                while let Some(next) = characters.peek() {
                    if next.is_ascii_alphanumeric() || *next == '_' {
                        name.push(*next);
                        characters.next();
                    } else {
                        break;
                    }
                }
                if name == "defined" {
                    tokens.push(Token::Defined);
                } else {
                    tokens.push(Token::Ident(name));
                }
            }
            character if character.is_ascii_digit() => {
                let mut number = String::from(character);
                while let Some(next) = characters.peek() {
                    if next.is_ascii_alphanumeric() {
                        number.push(*next);
                        characters.next();
                    } else {
                        break;
                    }
                }
                tokens.push(Token::Number(number));
            }
            other => tokens.push(Token::Other(other)),
        }
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    position: usize,
    source: &'a str,
    values: &'a BTreeSet<String>,
}

impl Parser<'_> {
    fn parse_or(&mut self) -> Result<ConfigCondition, String> {
        let mut terms = vec![self.parse_and()?];
        while self.peek() == Some(&Token::Or) {
            self.position += 1;
            terms.push(self.parse_and()?);
        }
        Ok(ConfigCondition::any(terms))
    }

    fn parse_and(&mut self) -> Result<ConfigCondition, String> {
        let mut terms = vec![self.parse_unary()?];
        while self.peek() == Some(&Token::And) {
            self.position += 1;
            terms.push(self.parse_unary()?);
        }
        Ok(ConfigCondition::all(terms))
    }

    fn parse_unary(&mut self) -> Result<ConfigCondition, String> {
        if self.peek() == Some(&Token::Not) {
            self.position += 1;
            return Ok(ConfigCondition::negate(self.parse_unary()?));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<ConfigCondition, String> {
        let token = match self.peek().cloned() {
            Some(token) => token,
            None => return Err(format!("condition `{}` ends early", self.source)),
        };
        self.position += 1;
        match token {
            Token::Open => {
                let inner = self.parse_or()?;
                if self.peek() != Some(&Token::Close) {
                    return Err(format!("condition `{}` is missing a `)`", self.source));
                }
                self.position += 1;
                Ok(inner)
            }
            Token::Ident(name) => {
                if let Some(Token::Other(operator)) = self.peek() {
                    return Err(format!(
                        "condition `{}` applies `{operator}` to `{name}`; a comparison needs a \
                         value atom, which M4 does not emit yet",
                        self.source
                    ));
                }
                Ok(ConfigCondition::atom(
                    name.clone(),
                    classify_atom_with(&name, self.values),
                ))
            }
            Token::Defined => {
                let parenthesized = self.peek() == Some(&Token::Open);
                if parenthesized {
                    self.position += 1;
                }
                let name = match self.peek().cloned() {
                    Some(Token::Ident(name)) => name,
                    _ => {
                        return Err(format!(
                            "condition `{}` tests `defined` without a macro name",
                            self.source
                        ))
                    }
                };
                self.position += 1;
                if parenthesized {
                    if self.peek() != Some(&Token::Close) {
                        return Err(format!("condition `{}` is missing a `)`", self.source));
                    }
                    self.position += 1;
                }
                Ok(ConfigCondition::atom(name.clone(), classify_atom(&name)))
            }
            Token::Number(number) => match number.as_str() {
                "0" => Ok(ConfigCondition::Never),
                "1" => Ok(ConfigCondition::Always),
                other => Err(format!(
                    "condition `{}` tests the number {other}; a numeric test is a value atom, \
                     which needs `const` items per configuration (M4)",
                    self.source
                )),
            },
            other => Err(format!(
                "condition `{}` uses `{}`, which ferricast does not classify; only `defined(NAME)`, \
                 atom names, `!`, `&&`, `||` and parentheses are supported",
                self.source,
                describe(&other)
            )),
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn describe(&self, position: usize) -> String {
        self.tokens
            .get(position)
            .map(describe)
            .unwrap_or_else(|| "end of condition".to_string())
    }
}

fn describe(token: &Token) -> String {
    match token {
        Token::Ident(name) => name.clone(),
        Token::Number(number) => number.clone(),
        Token::Defined => "defined".to_string(),
        Token::Not => "!".to_string(),
        Token::And => "&&".to_string(),
        Token::Or => "||".to_string(),
        Token::Open => "(".to_string(),
        Token::Close => ")".to_string(),
        Token::Other(character) => character.to_string(),
    }
}

/// Split a decimal float literal into its number and its suffix.
///
/// The number is a mantissa (`1`, `1.5`, `.5`) and an optional exponent
/// (`1e9`, `2E-3`), so `1e9f` keeps its `f` suffix and does not lose the
/// exponent the way a plain digit run would.
fn split_float(text: &str) -> Option<(&str, &str)> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let mut seen_dot = false;
    let mut seen_digit = false;
    while index < chars.len() {
        match chars[index] {
            character if character.is_ascii_digit() => {
                seen_digit = true;
                index += 1;
            }
            '.' if !seen_dot => {
                seen_dot = true;
                index += 1;
            }
            _ => break,
        }
    }
    if !seen_digit {
        return None;
    }
    if index < chars.len() && matches!(chars[index], 'e' | 'E') {
        let mut cursor = index + 1;
        if cursor < chars.len() && matches!(chars[cursor], '+' | '-') {
            cursor += 1;
        }
        let start = cursor;
        while cursor < chars.len() && chars[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor == start {
            return None;
        }
        index = cursor;
    }
    let split = text
        .char_indices()
        .nth(index)
        .map_or(text.len(), |(offset, _)| offset);
    Some(text.split_at(split))
}

/// Give a float mantissa the leading and trailing digit `f64` parsing expects.
///
/// `.5` and `5.` are C literals; Rust's parser wants a digit on both sides of
/// the point, so the spelling gains the missing zero and keeps its exponent.
fn normalized_float(number: &str) -> String {
    let (mantissa, exponent) =
        match number.find(|character: char| character == 'e' || character == 'E') {
            Some(at) => (&number[..at], &number[at..]),
            None => (number, ""),
        };
    let mut mantissa = mantissa.to_string();
    if mantissa.starts_with('.') {
        mantissa.insert(0, '0');
    }
    if mantissa.ends_with('.') {
        mantissa.push('0');
    }
    format!("{mantissa}{exponent}")
}

/// Whether the body applies one parameter to two different argument lists.
///
/// `#define LIST(X) X(a) X(b)` is a list macro: the same parameter is applied
/// with different arguments, which is how a source enumerates variants. It is
/// a class of its own because its target is per-use expansion, not a function
/// (document 05 section 7.1).
fn is_x_macro(body: &str, params: &[String]) -> bool {
    params.iter().any(|param| {
        let mut arguments: Vec<String> = Vec::new();
        for argument in applications(body, param) {
            if !arguments.contains(&argument) {
                arguments.push(argument);
            }
        }
        arguments.len() > 1
    })
}

/// The argument text of every `param(...)` application in `body`.
fn applications(body: &str, param: &str) -> Vec<String> {
    let chars: Vec<char> = body.chars().collect();
    let target: Vec<char> = param.chars().collect();
    let mut found = Vec::new();
    if target.is_empty() || chars.len() < target.len() {
        return found;
    }
    let mut index = 0;
    while index + target.len() <= chars.len() {
        let matches = chars[index..index + target.len()] == target[..];
        let before_ok = index == 0 || !is_ident_char(chars[index - 1]);
        let after = index + target.len();
        let after_ok = after == chars.len() || !is_ident_char(chars[after]);
        if !matches || !before_ok || !after_ok {
            index += 1;
            continue;
        }
        let mut open = after;
        while open < chars.len() && chars[open].is_whitespace() {
            open += 1;
        }
        if open >= chars.len() || chars[open] != '(' {
            index = after;
            continue;
        }
        let start = open + 1;
        let mut depth = 0usize;
        let mut end = start;
        while end < chars.len() {
            match chars[end] {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            end += 1;
        }
        let argument: String = chars[start..end].iter().collect();
        found.push(argument.trim().to_string());
        index = end + 1;
    }
    found
}

/// Split `text` after its prefix and digit run, the way `split_radix` does.
fn split_radix(
    text: &str,
    prefix_len: usize,
    is_digit: impl Fn(char) -> bool,
) -> Option<(&str, &str)> {
    let digits_end = text
        .char_indices()
        .skip(prefix_len)
        .find(|(_, character)| !is_digit(*character))
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    if digits_end == prefix_len {
        return None;
    }
    Some(text.split_at(digits_end))
}

fn balanced(text: &str) -> bool {
    let mut depth: i32 = 0;
    for character in text.chars() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

fn has_paste_or_stringify(body: &str) -> bool {
    body.contains("##") || body.contains('#')
}

fn first_word(body: &str) -> Option<&str> {
    body.split_whitespace().next()
}

fn has_word(body: &str, words: &[&str]) -> bool {
    words.iter().any(|word| count_word(body, word) > 0)
}

/// Count `word` in `body` as a whole identifier.
fn count_word(body: &str, word: &str) -> usize {
    let bytes: Vec<char> = body.chars().collect();
    let target: Vec<char> = word.chars().collect();
    if target.is_empty() || bytes.len() < target.len() {
        return 0;
    }
    let mut count = 0;
    let mut index = 0;
    while index + target.len() <= bytes.len() {
        let matches = bytes[index..index + target.len()] == target[..];
        let before_ok = index == 0 || !is_ident_char(bytes[index - 1]);
        let after = index + target.len();
        let after_ok = after == bytes.len() || !is_ident_char(bytes[after]);
        if matches && before_ok && after_ok {
            count += 1;
            index += target.len();
        } else {
            index += 1;
        }
    }
    count
}

fn is_ident_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

#[cfg(test)]
mod tests {
    use super::{
        classify, constant, is_include_guard, parse_condition, ConstantType, ConstantValue,
        MacroClass,
    };
    use ferricast_ir::{AtomKind, ConfigCondition};
    use ferricast_schema::{MacroDef, Span};

    fn definition(name: &str, params: Option<Vec<&str>>, body: &str) -> MacroDef {
        MacroDef {
            name: name.to_string(),
            params: params.map(|params| params.into_iter().map(str::to_string).collect()),
            body: body.to_string(),
            span: Span {
                file: "case.c".to_string(),
                line: 1,
                column: 1,
            },
        }
    }

    #[test]
    fn object_constants_keep_their_c_type() {
        let plain = constant(&definition("MAX", None, "100")).expect("an int literal");
        assert_eq!(plain.value, ConstantValue::Int(100));
        assert_eq!(
            plain.ty,
            ConstantType::Int {
                bits: 32,
                signed: true,
                spelling: "int"
            }
        );

        let unsigned = constant(&definition("MASK", None, "(0xFFu)")).expect("a hex literal");
        assert_eq!(unsigned.value, ConstantValue::Int(255));
        assert_eq!(
            unsigned.ty,
            ConstantType::Int {
                bits: 32,
                signed: false,
                spelling: "unsigned int"
            }
        );

        let long = constant(&definition("BIG", None, "42L")).expect("a long literal");
        assert_eq!(
            long.ty,
            ConstantType::Int {
                bits: 64,
                signed: true,
                spelling: "long"
            }
        );

        let negative = constant(&definition("LOW", None, "-7")).expect("a negated literal");
        assert_eq!(negative.value, ConstantValue::Int(-7));

        let float = constant(&definition("HALF", None, "0.5f")).expect("a float literal");
        assert_eq!(float.value, ConstantValue::Float(0.5));
        assert_eq!(
            float.ty,
            ConstantType::Float {
                bits: 32,
                spelling: "float"
            }
        );

        assert_eq!(
            classification(&definition("MASK", None, "(1u << 5)")),
            MacroClass::ObjectExpr
        );
        assert_eq!(
            classification(&definition("EXPR", None, "SIZE + 1")),
            MacroClass::ObjectExpr
        );
        assert!(constant(&definition("EXPR", None, "1 + 2")).is_none());
    }

    #[test]
    fn float_literals_keep_their_exponent_and_sign() {
        let exponent = constant(&definition("SCALE", None, "1e9")).expect("an exponent");
        assert_eq!(exponent.value, ConstantValue::Float(1e9));
        assert_eq!(
            exponent.ty,
            ConstantType::Float {
                bits: 64,
                spelling: "double"
            }
        );

        let negative = constant(&definition("TEMP", None, "-2.5f")).expect("a negated float");
        assert_eq!(negative.value, ConstantValue::Float(-2.5));
        assert_eq!(
            negative.ty,
            ConstantType::Float {
                bits: 32,
                spelling: "float"
            }
        );

        let bare = constant(&definition("HALF", None, ".5")).expect("a bare mantissa");
        assert_eq!(bare.value, ConstantValue::Float(0.5));
    }

    #[test]
    fn a_list_macro_is_classified_by_name() {
        assert_eq!(
            classification(&definition("VALUES", Some(vec!["X"]), "X(1) X(2)")),
            MacroClass::XMacro
        );
        assert_eq!(
            classification(&definition("SQUARE", Some(vec!["x"]), "( ( x ) * ( x ) )")),
            MacroClass::FnExprMultiEval,
            "a repeated parameter that is not applied is not a list macro"
        );
    }

    fn classification(item: &MacroDef) -> MacroClass {
        classify(item)
    }

    #[test]
    fn guards_and_toggles_are_separate_classes() {
        assert!(is_include_guard("CASE_H"));
        assert!(is_include_guard("CASE_HPP"));
        assert!(is_include_guard("CASE_HPP_"));
        assert!(is_include_guard("CASE_HXX_"));
        assert!(is_include_guard("CASE_H_INCLUDED__"));
        assert!(!is_include_guard("USE_FAST"));
        assert_eq!(
            classification(&definition("CASE_H", None, "")),
            MacroClass::IncludeGuard
        );
        assert_eq!(
            classification(&definition("USE_FAST", None, "")),
            MacroClass::FeatureToggle
        );
    }

    #[test]
    fn function_like_macros_classify_by_their_body() {
        assert_eq!(
            classification(&definition("SQUARE", Some(vec!["x"]), "( ( x ) * ( x ) )")),
            MacroClass::FnExprMultiEval
        );
        assert_eq!(
            classification(&definition("NEGATE", Some(vec!["x"]), "( - x )")),
            MacroClass::FnExprPure
        );
        assert_eq!(
            classification(&definition(
                "CHECK",
                Some(vec!["x"]),
                "do { if (!(x)) return -1; } while (0)"
            )),
            MacroClass::ControlFlow
        );
        assert_eq!(
            classification(&definition("LOG", Some(vec!["fmt"]), "do { } while (0)")),
            MacroClass::FnStmt
        );
        assert_eq!(
            classification(&definition("TRACE", Some(vec!["fmt"]), "__VA_ARGS__")),
            MacroClass::Variadic
        );
        assert_eq!(
            classification(&definition("NAME", Some(vec!["x"]), "x ## _t")),
            MacroClass::StringifyPaste
        );
        assert_eq!(
            classification(&definition("DECL", Some(vec!["T"]), "T T ## _var;")),
            MacroClass::DeclGenerating
        );
    }

    #[test]
    fn conditions_parse_into_classified_atoms() {
        let feature = parse_condition("defined(USE_FAST)").expect("a feature test");
        assert_eq!(
            feature,
            ConfigCondition::atom("USE_FAST", AtomKind::Feature)
        );

        let negated = parse_condition("!defined(DEBUG)").expect("a negated test");
        assert_eq!(
            negated.render(),
            "!DEBUG".to_string(),
            "negation renders in the canonical text form"
        );

        let platform = parse_condition("defined(__linux__)").expect("a platform test");
        assert_eq!(
            platform.atoms()[0].kind,
            AtomKind::Platform,
            "platform atoms are classified from the shared table"
        );

        let conjunction =
            parse_condition("!defined(PROBE_H) && (defined(USE_FAST))").expect("a conjunction");
        assert_eq!(
            conjunction.features(),
            vec!["PROBE_H".to_string(), "USE_FAST".to_string()]
        );
    }

    #[test]
    fn conditions_are_refused_by_name() {
        let value = parse_condition("VERSION >= 3").expect_err("comparisons are value atoms");
        assert!(value.contains("VERSION"), "{value}");
        assert!(value.contains("value atom"), "{value}");

        let numeric = parse_condition("2").expect_err("a number is a value test");
        assert!(numeric.contains("value atom"), "{numeric}");

        let call = parse_condition("defined FOO(1)").expect_err("a call is not a condition");
        assert!(call.contains("FOO"), "{call}");

        assert_eq!(parse_condition("0"), Ok(ConfigCondition::Never));
        assert_eq!(parse_condition("1"), Ok(ConfigCondition::Always));
    }
}
