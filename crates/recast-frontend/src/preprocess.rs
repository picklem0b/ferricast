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
        return MacroClass::ObjectExpr;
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

