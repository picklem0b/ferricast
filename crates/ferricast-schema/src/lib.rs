//! Versioned AST schema shared with the exporter.
//!
//! The exporter writes `ferricast-ast/1` as JSON. This crate owns the Rust view of
//! that data and the checks that keep a malformed export out of the pipeline.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The schema name written by the exporter and accepted by the frontend.
pub const SCHEMA_NAME: &str = "ferricast-ast/1";
/// The integer schema version. A breaking change bumps this value.
pub const SCHEMA_VERSION: u32 = 1;

/// A complete export: one target and one or more translation units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ast {
    pub schema: String,
    pub target: Target,
    pub translation_units: Vec<TranslationUnit>,
    /// Macro names that were defined by this export: the ones the command
    /// line defined and the ones the source defined. They name the
    /// configuration the export was built for. Sorted, without duplicates.
    #[serde(default)]
    pub defines: Vec<String>,
}

/// Target facts that decide integer widths and pointer layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub triple: String,
    pub pointer_bits: u8,
    pub int_bits: u8,
    pub long_bits: u8,
    pub long_long_bits: u8,
    pub char_signed: bool,
    pub endian: String,
}

/// One preprocessed source file.
///
/// `records`, `enums` and `globals` are additive in M1: an older document
/// simply omits them and decodes to empty vectors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationUnit {
    pub file: String,
    pub functions: Vec<Function>,
    #[serde(default)]
    pub records: Vec<Record>,
    #[serde(default)]
    pub enums: Vec<EnumDef>,
    #[serde(default)]
    pub globals: Vec<Global>,
    /// Macro definitions the exporter saw in this file.
    #[serde(default)]
    pub macros: Vec<MacroDef>,
    /// The line ranges each conditional-compilation branch covers, with the
    /// condition that selected them. An item is selected by the smallest
    /// region containing its line.
    #[serde(default)]
    pub conditional_regions: Vec<ConditionalRegion>,
}

/// One `#define` the exporter saw in the main file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroDef {
    pub name: String,
    /// `Some` for a function-like macro, holding its parameter names in
    /// order. `None` for an object-like macro.
    #[serde(default)]
    pub params: Option<Vec<String>>,
    /// The replacement list as written, without the macro name. Empty for a
    /// macro with no replacement list, which is a feature toggle or an
    /// include guard.
    #[serde(default)]
    pub body: String,
    pub span: Span,
}

/// One branch of one conditional directive: the lines between the directive
/// that opened it and the directive that closed or changed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionalRegion {
    /// First line covered by the branch.
    pub start_line: u32,
    /// Last line covered by the branch.
    pub end_line: u32,
    /// The branch's activation condition in preprocessor syntax, for example
    /// `defined(USE_FAST)` or `!defined(DEBUG)`.
    pub condition: String,
}

/// Whether a record's fields occupy separate offsets (`struct`) or one
/// storage unit (`union`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordKind {
    /// Fields at successive offsets.
    #[default]
    Struct,
    /// Fields at offset zero, overlapping.
    Union,
}

/// A struct or union definition with its fields in declaration order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    /// `struct` or `union`; an older document omits it and is a `struct`.
    #[serde(default)]
    pub kind: RecordKind,
    pub fields: Vec<Field>,
    /// `sizeof` for the record under the exported target, in bytes.
    #[serde(default)]
    pub size: u64,
    /// `alignof` for the record under the exported target, in bytes.
    #[serde(default)]
    pub align: u64,
    pub span: Span,
}

/// One field of a struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Ty,
    pub span: Span,
}

/// An enum definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDef {
    pub name: String,
    pub underlying: Ty,
    pub variants: Vec<Enumerator>,
    pub span: Span,
}

/// One enumerator with the value Clang computed for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Enumerator {
    pub name: String,
    pub value: i64,
}

/// A file-scope variable or constant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Global {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Ty,
    pub init: Option<Expr>,
    pub is_const: bool,
    pub linkage: String,
    pub span: Span,
}

/// A function definition or declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    pub linkage: String,
    pub return_type: Ty,
    pub params: Vec<Param>,
    pub body: Option<Stmt>,
    pub span: Span,
}

/// A function parameter. The name is absent for unnamed declarations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub ty: Ty,
}

/// A source location in the original file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// A type as reported by the exporter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ty {
    Void,
    Bool,
    Int {
        bits: u8,
        signed: bool,
        spelling: String,
    },
    Float {
        bits: u8,
        spelling: String,
    },
    Pointer {
        pointee: Box<Ty>,
        pointee_const: bool,
    },
    Array {
        elem: Box<Ty>,
        len: u64,
    },
    Record {
        name: String,
    },
    Enum {
        name: String,
    },
    Named {
        name: String,
        canonical: Box<Ty>,
    },
    Unknown {
        spelling: String,
    },
}

/// A statement in a function body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Stmt {
    Compound {
        stmts: Vec<Stmt>,
    },
    Decl {
        name: String,
        #[serde(rename = "type")]
        ty: Ty,
        init: Option<Expr>,
        span: Span,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
        span: Span,
    },
    If {
        cond: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
        span: Span,
    },
    Switch {
        scrutinee: Expr,
        cases: Vec<Case>,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
    Empty,
    Unsupported {
        spelling: String,
        span: Span,
    },
}

/// One arm of a `switch` statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Case {
    /// `None` is the `default` arm.
    pub label: Option<i64>,
    pub stmts: Vec<Stmt>,
    pub falls_through: bool,
}

/// A typed expression. The `kind` object is flattened into the expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Expr {
    #[serde(rename = "type")]
    pub ty: Ty,
    #[serde(flatten)]
    pub kind: ExprKind,
}

/// The expression form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExprKind {
    IntLit {
        value: i64,
    },
    FloatLit {
        value: f64,
    },
    StringLit {
        value: String,
    },
    CharLit {
        value: u32,
    },
    DeclRef {
        name: String,
    },
    Binary {
        op: String,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Assign {
        op: String,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Unary {
        op: String,
        operand: Box<Expr>,
        postfix: bool,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Member {
        base: Box<Expr>,
        field: String,
        arrow: bool,
    },
    Cond {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    SizeOf {
        operand: Box<Expr>,
    },
    InitList {
        elems: Vec<Expr>,
    },
    Call {
        callee: String,
        args: Vec<Expr>,
    },
    Cast {
        to: Ty,
        expr: Box<Expr>,
        implicit: bool,
    },
    Paren {
        expr: Box<Expr>,
    },
    Unsupported {
        spelling: String,
    },
}

/// A schema or validation failure with the path that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    pub path: String,
    pub message: String,
}

impl SchemaError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for SchemaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for SchemaError {}

impl Ast {
    /// Parse and validate an exported JSON document.
    pub fn from_json(input: &str) -> Result<Self, SchemaError> {
        let ast: Self = serde_json::from_str(input)
            .map_err(|error| SchemaError::new("$", error.to_string()))?;
        ast.validate()?;
        Ok(ast)
    }

    /// Serialize the document with stable field order.
    pub fn to_json_pretty(&self) -> Result<String, SchemaError> {
        serde_json::to_string_pretty(self).map_err(|error| SchemaError::new("$", error.to_string()))
    }

    /// Check the schema version and every node the M0 pipeline can consume.
    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.schema != SCHEMA_NAME {
            return Err(SchemaError::new(
                "schema",
                format!("expected {SCHEMA_NAME}, found {}", self.schema),
            ));
        }
        validate_target(&self.target)?;

        let mut defines = BTreeSet::new();
        for (index, name) in self.defines.iter().enumerate() {
            if name.is_empty() {
                return Err(SchemaError::new(
                    format!("defines[{index}]"),
                    "must not be empty",
                ));
            }
            if !defines.insert(name.as_str()) {
                return Err(SchemaError::new(
                    format!("defines[{index}]"),
                    format!("duplicate define {name}"),
                ));
            }
        }

        let mut names = BTreeSet::new();
        for (unit_index, unit) in self.translation_units.iter().enumerate() {
            let unit_path = format!("translation_units[{unit_index}]");
            if unit.file.is_empty() {
                return Err(SchemaError::new(
                    format!("{unit_path}.file"),
                    "must name the source file",
                ));
            }
            for (function_index, function) in unit.functions.iter().enumerate() {
                let path = format!("{unit_path}.functions[{function_index}]");
                validate_function(function, &path)?;
                if !names.insert(function.name.clone()) {
                    return Err(SchemaError::new(
                        format!("{path}.name"),
                        format!("duplicate function name {}", function.name),
                    ));
                }
            }
            for (index, record) in unit.records.iter().enumerate() {
                let path = format!("{unit_path}.records[{index}]");
                validate_record(record, &path)?;
                if !names.insert(record.name.clone()) {
                    return Err(SchemaError::new(
                        format!("{path}.name"),
                        format!("duplicate definition of {}", record.name),
                    ));
                }
            }
            for (index, item) in unit.enums.iter().enumerate() {
                let path = format!("{unit_path}.enums[{index}]");
                validate_enum(item, &path)?;
                if !names.insert(item.name.clone()) {
                    return Err(SchemaError::new(
                        format!("{path}.name"),
                        format!("duplicate definition of {}", item.name),
                    ));
                }
                for variant in &item.variants {
                    if !names.insert(variant.name.clone()) {
                        return Err(SchemaError::new(
                            format!("{path}.variants"),
                            format!("duplicate definition of {}", variant.name),
                        ));
                    }
                }
            }
            for (index, global) in unit.globals.iter().enumerate() {
                let path = format!("{unit_path}.globals[{index}]");
                validate_global(global, &path)?;
                if !names.insert(global.name.clone()) {
                    return Err(SchemaError::new(
                        format!("{path}.name"),
                        format!("duplicate definition of {}", global.name),
                    ));
                }
            }
            let mut macros = BTreeSet::new();
            for (index, item) in unit.macros.iter().enumerate() {
                let path = format!("{unit_path}.macros[{index}]");
                validate_macro(item, &path)?;
                if !macros.insert(item.name.as_str()) {
                    return Err(SchemaError::new(
                        format!("{path}.name"),
                        format!("duplicate macro definition of {}", item.name),
                    ));
                }
            }
            for (index, region) in unit.conditional_regions.iter().enumerate() {
                validate_region(region, &format!("{unit_path}.conditional_regions[{index}]"))?;
            }
        }

        Ok(())
    }
}

fn validate_record(record: &Record, path: &str) -> Result<(), SchemaError> {
    if record.name.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.name"),
            "must not be empty",
        ));
    }
    if record.fields.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.fields"),
            "a record needs at least one field",
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, field) in record.fields.iter().enumerate() {
        let field_path = format!("{path}.fields[{index}]");
        if field.name.is_empty() {
            return Err(SchemaError::new(
                format!("{field_path}.name"),
                "must not be empty",
            ));
        }
        if !seen.insert(field.name.clone()) {
            return Err(SchemaError::new(
                format!("{field_path}.name"),
                format!("duplicate field {}", field.name),
            ));
        }
        validate_span(&field.span, &format!("{field_path}.span"))?;
        validate_ty(&field.ty, &format!("{field_path}.type"))?;
    }
    Ok(())
}

fn validate_enum(item: &EnumDef, path: &str) -> Result<(), SchemaError> {
    if item.name.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.name"),
            "must not be empty",
        ));
    }
    validate_ty(&item.underlying, &format!("{path}.underlying"))?;
    if item.variants.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.variants"),
            "an enum needs at least one enumerator",
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, variant) in item.variants.iter().enumerate() {
        if variant.name.is_empty() {
            return Err(SchemaError::new(
                format!("{path}.variants[{index}].name"),
                "must not be empty",
            ));
        }
        if !seen.insert(variant.value) {
            return Err(SchemaError::new(
                format!("{path}.variants[{index}].value"),
                format!("duplicate enumerator value {}", variant.value),
            ));
        }
    }
    Ok(())
}

fn validate_global(global: &Global, path: &str) -> Result<(), SchemaError> {
    if global.name.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.name"),
            "must not be empty",
        ));
    }
    validate_span(&global.span, &format!("{path}.span"))?;
    validate_ty(&global.ty, &format!("{path}.type"))?;
    if let Some(init) = &global.init {
        validate_expr(init, &format!("{path}.init"))?;
    }
    if global.linkage != "external" && global.linkage != "internal" {
        return Err(SchemaError::new(
            format!("{path}.linkage"),
            format!("unknown linkage {}", global.linkage),
        ));
    }
    Ok(())
}

fn validate_macro(item: &MacroDef, path: &str) -> Result<(), SchemaError> {
    if item.name.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.name"),
            "must not be empty",
        ));
    }
    validate_span(&item.span, &format!("{path}.span"))?;
    if let Some(params) = &item.params {
        let mut seen = BTreeSet::new();
        for (index, param) in params.iter().enumerate() {
            if param.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.params[{index}]"),
                    "must not be empty",
                ));
            }
            if !seen.insert(param.as_str()) {
                return Err(SchemaError::new(
                    format!("{path}.params[{index}]"),
                    format!("duplicate parameter {param}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_region(region: &ConditionalRegion, path: &str) -> Result<(), SchemaError> {
    if region.start_line == 0 {
        return Err(SchemaError::new(
            format!("{path}.start_line"),
            "must be a one-based source line",
        ));
    }
    if region.end_line < region.start_line {
        return Err(SchemaError::new(
            format!("{path}.end_line"),
            format!(
                "must not end before it starts ({} < {})",
                region.end_line, region.start_line
            ),
        ));
    }
    if region.condition.trim().is_empty() {
        return Err(SchemaError::new(
            format!("{path}.condition"),
            "must name the condition that selects the region",
        ));
    }
    Ok(())
}

fn validate_target(target: &Target) -> Result<(), SchemaError> {
    if target.triple.is_empty() {
        return Err(SchemaError::new("target.triple", "must not be empty"));
    }
    if !matches!(target.pointer_bits, 32 | 64) {
        return Err(SchemaError::new("target.pointer_bits", "must be 32 or 64"));
    }
    if !matches!(target.int_bits, 16 | 32 | 64) {
        return Err(SchemaError::new("target.int_bits", "must be 16, 32 or 64"));
    }
    if !matches!(target.long_bits, 32 | 64) {
        return Err(SchemaError::new("target.long_bits", "must be 32 or 64"));
    }
    if !matches!(target.long_long_bits, 64) {
        return Err(SchemaError::new("target.long_long_bits", "must be 64"));
    }
    if target.endian != "little" && target.endian != "big" {
        return Err(SchemaError::new("target.endian", "must be little or big"));
    }
    Ok(())
}

fn validate_function(function: &Function, path: &str) -> Result<(), SchemaError> {
    if function.name.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.name"),
            "must not be empty",
        ));
    }
    validate_span(&function.span, &format!("{path}.span"))?;
    validate_ty(&function.return_type, &format!("{path}.return_type"))?;

    for (index, param) in function.params.iter().enumerate() {
        validate_ty(&param.ty, &format!("{path}.params[{index}].type"))?;
    }

    if let Some(body) = &function.body {
        validate_stmt(body, &format!("{path}.body"))?;
    }

    Ok(())
}

fn validate_stmt(stmt: &Stmt, path: &str) -> Result<(), SchemaError> {
    match stmt {
        Stmt::Compound { stmts } => {
            for (index, child) in stmts.iter().enumerate() {
                validate_stmt(child, &format!("{path}.stmts[{index}]"))?;
            }
        }
        Stmt::Decl {
            name,
            ty,
            init,
            span,
        } => {
            if name.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.name"),
                    "must not be empty",
                ));
            }
            validate_span(span, &format!("{path}.span"))?;
            validate_ty(ty, &format!("{path}.type"))?;
            if let Some(init) = init {
                validate_expr(init, &format!("{path}.init"))?;
            }
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
            span,
        } => {
            validate_span(span, &format!("{path}.span"))?;
            if let Some(init) = init {
                validate_stmt(init, &format!("{path}.init"))?;
            }
            if let Some(cond) = cond {
                validate_expr(cond, &format!("{path}.cond"))?;
            }
            if let Some(step) = step {
                validate_expr(step, &format!("{path}.step"))?;
            }
            validate_stmt(body, &format!("{path}.body"))?;
        }
        Stmt::While { cond, body, span } => {
            validate_span(span, &format!("{path}.span"))?;
            validate_expr(cond, &format!("{path}.cond"))?;
            validate_stmt(body, &format!("{path}.body"))?;
        }
        Stmt::If {
            cond,
            then_branch,
            else_branch,
            span,
        } => {
            validate_span(span, &format!("{path}.span"))?;
            validate_expr(cond, &format!("{path}.cond"))?;
            validate_stmt(then_branch, &format!("{path}.then_branch"))?;
            if let Some(else_branch) = else_branch {
                validate_stmt(else_branch, &format!("{path}.else_branch"))?;
            }
        }
        Stmt::Return { value, span } => {
            validate_span(span, &format!("{path}.span"))?;
            if let Some(value) = value {
                validate_expr(value, &format!("{path}.value"))?;
            }
        }
        Stmt::Break { span } | Stmt::Continue { span } => {
            validate_span(span, &format!("{path}.span"))?;
        }
        Stmt::DoWhile { body, cond, span } => {
            validate_span(span, &format!("{path}.span"))?;
            validate_stmt(body, &format!("{path}.body"))?;
            validate_expr(cond, &format!("{path}.cond"))?;
        }
        Stmt::Switch {
            scrutinee,
            cases,
            span,
        } => {
            validate_span(span, &format!("{path}.span"))?;
            validate_expr(scrutinee, &format!("{path}.scrutinee"))?;
            if cases.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.cases"),
                    "a switch needs at least one case",
                ));
            }
            let mut labels = BTreeSet::new();
            let mut defaults = 0;
            for (index, item) in cases.iter().enumerate() {
                let case_path = format!("{path}.cases[{index}]");
                match item.label {
                    Some(label) if !labels.insert(label) => {
                        return Err(SchemaError::new(
                            format!("{case_path}.label"),
                            format!("duplicate case label {label}"),
                        ));
                    }
                    None => defaults += 1,
                    Some(_) => {}
                }
                for (stmt_index, child) in item.stmts.iter().enumerate() {
                    validate_stmt(child, &format!("{case_path}.stmts[{stmt_index}]"))?;
                }
            }
            if defaults > 1 {
                return Err(SchemaError::new(
                    format!("{path}.cases"),
                    "a switch has at most one default",
                ));
            }
        }
        Stmt::Expr { expr, span } => {
            validate_span(span, &format!("{path}.span"))?;
            validate_expr(expr, &format!("{path}.expr"))?;
        }
        Stmt::Empty => {}
        Stmt::Unsupported { spelling, span } => {
            validate_span(span, &format!("{path}.span"))?;
            return Err(SchemaError::new(
                path,
                format!("unsupported construct {spelling}"),
            ));
        }
    }
    Ok(())
}

fn validate_expr(expr: &Expr, path: &str) -> Result<(), SchemaError> {
    validate_ty(&expr.ty, &format!("{path}.type"))?;
    match &expr.kind {
        ExprKind::IntLit { .. } | ExprKind::FloatLit { .. } | ExprKind::StringLit { .. } => {}
        ExprKind::DeclRef { name } => {
            if name.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.name"),
                    "must not be empty",
                ));
            }
        }
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Assign { lhs, rhs, .. } => {
            validate_expr(lhs, &format!("{path}.lhs"))?;
            validate_expr(rhs, &format!("{path}.rhs"))?;
        }
        ExprKind::CharLit { .. } => {}
        ExprKind::Unary { operand, .. } => {
            validate_expr(operand, &format!("{path}.operand"))?;
        }
        ExprKind::Index { base, index } => {
            validate_expr(base, &format!("{path}.base"))?;
            validate_expr(index, &format!("{path}.index"))?;
        }
        ExprKind::Member { base, field, .. } => {
            if field.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.field"),
                    "must not be empty",
                ));
            }
            validate_expr(base, &format!("{path}.base"))?;
        }
        ExprKind::Cond {
            cond,
            then_branch,
            else_branch,
        } => {
            validate_expr(cond, &format!("{path}.cond"))?;
            validate_expr(then_branch, &format!("{path}.then_branch"))?;
            validate_expr(else_branch, &format!("{path}.else_branch"))?;
        }
        ExprKind::SizeOf { operand } => {
            validate_expr(operand, &format!("{path}.operand"))?;
        }
        ExprKind::InitList { elems } => {
            for (index, elem) in elems.iter().enumerate() {
                validate_expr(elem, &format!("{path}.elems[{index}]"))?;
            }
        }
        ExprKind::Call { callee, args } => {
            if callee.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.callee"),
                    "must not be empty",
                ));
            }
            for (index, arg) in args.iter().enumerate() {
                validate_expr(arg, &format!("{path}.args[{index}]"))?;
            }
        }
        ExprKind::Cast { to, expr, .. } => {
            validate_ty(to, &format!("{path}.to"))?;
            validate_expr(expr, &format!("{path}.expr"))?;
        }
        ExprKind::Paren { expr } => {
            validate_expr(expr, &format!("{path}.expr"))?;
        }
        ExprKind::Unsupported { spelling } => {
            return Err(SchemaError::new(
                path,
                format!("unsupported expression {spelling}"),
            ));
        }
    }
    Ok(())
}

fn validate_ty(ty: &Ty, path: &str) -> Result<(), SchemaError> {
    match ty {
        Ty::Void | Ty::Bool => Ok(()),
        Ty::Int { bits, spelling, .. } => {
            if *bits == 0 || spelling.is_empty() {
                return Err(SchemaError::new(
                    path,
                    "integer types need a width and a spelling",
                ));
            }
            Ok(())
        }
        Ty::Float { bits, spelling } => {
            if *bits == 0 || spelling.is_empty() {
                return Err(SchemaError::new(
                    path,
                    "float types need a width and a spelling",
                ));
            }
            Ok(())
        }
        Ty::Pointer { pointee, .. } => validate_ty(pointee, &format!("{path}.pointee")),
        Ty::Array { elem, len } => {
            if *len == 0 {
                return Err(SchemaError::new(
                    format!("{path}.len"),
                    "an array needs a positive length",
                ));
            }
            validate_ty(elem, &format!("{path}.elem"))?;
            if matches!(**elem, Ty::Void) {
                return Err(SchemaError::new(
                    format!("{path}.elem"),
                    "an array cannot have void elements",
                ));
            }
            Ok(())
        }
        Ty::Record { name } | Ty::Enum { name } => {
            if name.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.name"),
                    "must not be empty",
                ));
            }
            Ok(())
        }
        Ty::Named { name, canonical } => {
            if name.is_empty() {
                return Err(SchemaError::new(
                    format!("{path}.name"),
                    "must not be empty",
                ));
            }
            validate_ty(canonical, &format!("{path}.canonical"))
        }
        Ty::Unknown { spelling } => Err(SchemaError::new(
            path,
            format!("unknown type {spelling} cannot enter the M0 pipeline"),
        )),
    }
}

fn validate_span(span: &Span, path: &str) -> Result<(), SchemaError> {
    if span.file.is_empty() {
        return Err(SchemaError::new(
            format!("{path}.file"),
            "must not be empty",
        ));
    }
    if span.line == 0 {
        return Err(SchemaError::new(format!("{path}.line"), "must be positive"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span {
        Span {
            file: "add.c".to_string(),
            line: 1,
            column: 1,
        }
    }

    fn int() -> Ty {
        Ty::Int {
            bits: 32,
            signed: true,
            spelling: "int".to_string(),
        }
    }

    fn sample() -> Ast {
        Ast {
            schema: SCHEMA_NAME.to_string(),
            target: Target {
                triple: "aarch64-unknown-linux-gnu".to_string(),
                pointer_bits: 64,
                int_bits: 32,
                long_bits: 64,
                long_long_bits: 64,
                char_signed: true,
                endian: "little".to_string(),
            },
            defines: Vec::new(),
            translation_units: vec![TranslationUnit {
                file: "add.c".to_string(),
                records: Vec::new(),
                enums: Vec::new(),
                globals: Vec::new(),
                macros: Vec::new(),
                conditional_regions: Vec::new(),
                functions: vec![Function {
                    name: "add".to_string(),
                    linkage: "external".to_string(),
                    return_type: int(),
                    params: vec![
                        Param {
                            name: Some("a".to_string()),
                            ty: int(),
                        },
                        Param {
                            name: Some("b".to_string()),
                            ty: int(),
                        },
                    ],
                    body: Some(Stmt::Compound {
                        stmts: vec![Stmt::Return {
                            value: Some(Expr {
                                ty: int(),
                                kind: ExprKind::Binary {
                                    op: "+".to_string(),
                                    lhs: Box::new(Expr {
                                        ty: int(),
                                        kind: ExprKind::DeclRef {
                                            name: "a".to_string(),
                                        },
                                    }),
                                    rhs: Box::new(Expr {
                                        ty: int(),
                                        kind: ExprKind::DeclRef {
                                            name: "b".to_string(),
                                        },
                                    }),
                                },
                            }),
                            span: span(),
                        }],
                    }),
                    span: span(),
                }],
            }],
        }
    }

    #[test]
    fn round_trips_the_schema() {
        let ast = sample();
        ast.validate().expect("sample is valid");
        let json = ast.to_json_pretty().expect("serializes");
        let decoded = Ast::from_json(&json).expect("parses");
        assert_eq!(ast, decoded);
    }

    #[test]
    fn rejects_unknown_types() {
        let mut ast = sample();
        ast.translation_units[0].functions[0].return_type = Ty::Unknown {
            spelling: "auto".to_string(),
        };
        assert!(ast.validate().is_err());
    }

    #[test]
    fn rejects_duplicate_function_names() {
        let mut ast = sample();
        let function = ast.translation_units[0].functions[0].clone();
        ast.translation_units[0].functions.push(function);
        assert!(ast.validate().is_err());
    }
}
