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
//! condition recast did not understand would select code in configurations the
//! C build never compiled.

use recast_schema as schema;

/// How a macro is used, which decides its Rust target (document 05 section 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroClass {
    /// An object-like macro with a constant value: `const`.
    ObjectConstant,
    /// An object-like macro whose body is an expression recast does not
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
    /// A defined-or-not switch: `#define USE_FAST` with no replacement list.
    FeatureToggle,
    /// An include guard: a file-scope `#define FOO_H` with no body.
    IncludeGuard,
}

impl MacroClass {
    /// A stable spelling used by the dump and by reports.
    pub fn as_str(self) -> &'static str {
        match self {
            MacroClass::ObjectConstant => "object_constant",
            MacroClass::ObjectExpr => "object_expr",
            MacroClass::FnExprPure => "fn_expr_pure",
            MacroClass::FnExprMultiEval => "fn_expr_multi_eval",
            MacroClass::FnStmt => "fn_stmt",
            MacroClass::ControlFlow => "control_flow",
            MacroClass::DeclGenerating => "decl_generating",
            MacroClass::TypeMacro => "type_macro",
            MacroClass::StringifyPaste => "stringify_paste",
            MacroClass::Variadic => "variadic",
            MacroClass::FeatureToggle => "feature_toggle",
            MacroClass::IncludeGuard => "include_guard",
        }
    }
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
        "_HXX",
        "_INCLUDED",
        "_INCLUDED_",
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
        let digits_end = digits
            .find(|character: char| !character.is_ascii_digit() && character != '.')
            .unwrap_or(digits.len());
        let (number, suffix) = digits.split_at(digits_end);
        if negative {
            return None;
        }
        let value: f64 = number.parse().ok()?;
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

