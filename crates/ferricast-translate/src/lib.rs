//! Translation from TIR to Rust.
//!
//! M1 covers the L0 subset at tier T0: scalar and pointer-free functions,
//! structs by value, fixed arrays, enums (as their underlying integer),
//! constants, `if`, `while`, `do-while`, `for`, `switch`, `break` and
//! `continue`.
//!
//! Slice recognition is deliberately conservative: a pointer parameter is
//! treated as a slice only when the pointer group is followed by a `size_t`,
//! and every use of the pointer must be an index and every use of the length
//! must be a standalone local. Anything else is refused rather than translated
//! unsafely. The rule itself lives in [`ferricast_ir::slice`], so the signature,
//! the driver's call sites and the tier rules cannot disagree about which
//! parameters are one slice.

pub mod config;
pub mod rust;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fmt;

use ferricast_ir::{
    is_size_t, slice_group, Block, Callee, Case, ConfigCondition, Expr, ExprKind, Function, Global,
    Linkage, Program, RecordDef, RecordKind, Stmt, StmtKind, Type, TypeId,
};
use rust::{
    Expr as RExpr, File as RFile, Fn as RFn, Item as RItem, MatchArm, Pattern, Stmt as RStmt,
};

/// Generated Rust source for one program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    pub source: String,
}

/// A construct M1 cannot translate without guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslateError {
    pub function: String,
    pub message: String,
}

impl TranslateError {
    fn new(function: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            function: function.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for TranslateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.function, self.message)
    }
}

impl std::error::Error for TranslateError {}

/// Translate every function with a body, plus records and constants.
pub fn translate(program: &Program) -> Result<Translation, TranslateError> {
    let mut file = RFile {
        attrs: vec![
            "#![forbid(unsafe_code)]".to_string(),
            "#![allow(dead_code, non_camel_case_types, non_snake_case, unused_labels)]".to_string(),
        ],
        items: Vec::new(),
        fns: Vec::new(),
    };
    for record in &program.records {
        append_record(program, record, &mut file)?;
    }
    for global in &program.globals {
        append_global(program, global, &mut file)?;
    }
    for function in &program.functions {
        if function.body.is_none() {
            continue;
        }
        check_ident(&function.name)
            .map_err(|message| TranslateError::new(&function.name, message))?;
        let translator = Translator::new(program, function)?;
        file.fns.push(translator.function_item(function)?);
    }
    Ok(Translation {
        source: file.render(),
    })
}

/// Rust keywords, including the reserved ones of edition 2021.
///
/// A C name in this set does not parse as a Rust identifier, and the raw form
/// is not available either: `r#crate`, `r#self` and `r#super` are rejected.
const RUST_KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "if", "impl", "in",
    "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "true", "try", "type",
    "typeof", "union", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Refuse a C name that is a Rust keyword.
///
/// Renaming would need the C name kept for the ABI and the Rust name kept in
/// step across every use site; until that pass exists, a named refusal is
/// better than Rust that does not parse.
fn check_ident(name: &str) -> Result<(), String> {
    if RUST_KEYWORDS.contains(&name) {
        return Err(format!(
            "`{name}` is a Rust keyword, so a C name that collides with one needs the M2 rename pass"
        ));
    }
    Ok(())
}

fn append_record(
    program: &Program,
    record: &RecordDef,
    file: &mut RFile,
) -> Result<(), TranslateError> {
    let context = format!("record {}", record.name);
    check_ident(&record.name).map_err(|message| TranslateError::new(&context, message))?;
    if record.kind == RecordKind::Union {
        return Err(TranslateError::new(
            &context,
            "a union has overlapping fields, which needs the M2 layout model",
        ));
    }
    let mut fields = Vec::with_capacity(record.fields.len());
    for field in &record.fields {
        check_ident(&field.name).map_err(|message| TranslateError::new(&context, message))?;
        fields.push((
            field.name.clone(),
            type_name(program, field.ty)
                .map_err(|message| TranslateError::new(&context, message))?,
        ));
    }
    let cfg = cfg_for(&context, &record.provenance.config)?;
    file.items.push(RItem::Struct {
        cfg: cfg.clone(),
        docs: vec![format!(
            "ferricast: translated from C struct {} (document 06 section 5.1)",
            record.name
        )],
        name: record.name.clone(),
        fields,
    });
    if record.size > 0 {
        file.items.push(RItem::LayoutAssert {
            cfg,
            name: record.name.clone(),
            size: record.size,
            align: record.align,
        });
    }
    Ok(())
}

fn append_global(
    program: &Program,
    global: &Global,
    file: &mut RFile,
) -> Result<(), TranslateError> {
    check_ident(&global.name).map_err(|message| TranslateError::new(&global.name, message))?;
    if !global.is_const {
        return Err(TranslateError::new(
            &global.name,
            "mutable file-scope variables need the T1 ownership model (document 06 section 14.6); M1 translates constants only",
        ));
    }
    let init = global.init.as_ref().ok_or_else(|| {
        TranslateError::new(
            &global.name,
            "a constant needs an initializer to become a Rust const",
        )
    })?;
    let ty = type_name(program, global.ty)
        .map_err(|message| TranslateError::new(&global.name, message))?;
    let translator = Translator {
        labels: Cell::new(0),
        program,
        function: &global.name,
        ret: global.ty,
        assigned: BTreeSet::new(),
        params: BTreeSet::new(),
        slices: Vec::new(),
        borrowed: RefCell::new(BTreeSet::new()),
        heap: RefCell::new(BTreeSet::new()),
        freed: RefCell::new(BTreeSet::new()),
        written: BTreeSet::new(),
    };
    let value = translator.value(init, global.ty)?;
    file.items.push(RItem::Const {
        cfg: cfg_for(&global.name, &global.provenance.config)?,
        name: global.name.clone(),
        ty,
        value,
    });
    Ok(())
}

/// The `#[cfg]` conditions of an item, refused by name when Rust cannot spell
/// the condition the C build selected the item with.
fn cfg_for(context: &str, condition: &ConfigCondition) -> Result<Vec<String>, TranslateError> {
    match config::cfg_expression(condition) {
        Ok(Some(predicate)) => Ok(vec![predicate]),
        Ok(None) => Ok(Vec::new()),
        Err(message) => Err(TranslateError::new(context, message)),
    }
}

#[derive(Debug, Clone)]
struct SlicePlan {
    pointer: String,
    length: String,
    element: TypeId,
    is_const: bool,
}

/// Where a statement sits, for `break` and `continue` decisions.
#[derive(Debug, Clone, Default)]
struct Context {
    /// Loops entered since the nearest enclosing `switch` arm.
    break_depth: usize,
    /// Whether a `continue` is legal here.
    can_continue: bool,
    /// The label a `continue` must jump to when it targets a loop whose step
    /// runs after the body.
    continue_label: Option<String>,
    /// The label a `break` must jump to when the loop body is a labeled block,
    /// because an unlabeled `break` inside such a block is an error.
    break_label: Option<String>,
    /// Whether the statement is directly inside a `switch` arm.
    in_arm: bool,
}

impl Context {
    fn loop_body(&self, continue_label: Option<String>, break_label: Option<String>) -> Self {
        Self {
            break_depth: self.break_depth + 1,
            can_continue: true,
            continue_label,
            break_label,
            in_arm: false,
        }
    }

    fn switch_arm(&self) -> Self {
        Self {
            break_depth: 0,
            can_continue: self.can_continue,
            continue_label: self.continue_label.clone(),
            // A `break` inside an arm leaves the switch, not the loop.
            break_label: None,
            in_arm: true,
        }
    }
}

struct Translator<'a> {
    program: &'a Program,
    function: &'a str,
    ret: TypeId,
    assigned: BTreeSet<String>,
    params: BTreeSet<String>,
    slices: Vec<SlicePlan>,
    /// Root places a mutable pointer local borrows. Rust allows one live
    /// `&mut` per place, so a second borrow or a write through the place is
    /// refused rather than emitted as borrow-checker errors.
    borrowed: RefCell<BTreeSet<String>>,
    /// Locals bound to a heap allocation in this function: their Rust binding
    /// is a `Box`, so they are not references and `free` is a drop.
    heap: RefCell<BTreeSet<String>>,
    /// Heap locals already released: a later use is UB-003, which safe Rust
    /// cannot express at all.
    freed: RefCell<BTreeSet<String>>,
    /// Locals whose place is written through (`*p`, `p.f`, `p[i]`), which is
    /// what makes the Rust binding need `mut`.
    written: BTreeSet<String>,
    /// Serial for generated labels, so two nested loops cannot shadow another
    /// loop's label.
    labels: Cell<u32>,
}

impl<'a> Translator<'a> {
    fn new(program: &'a Program, function: &'a Function) -> Result<Self, TranslateError> {
        // The C idiom `(const T *a, const T *b, ..., size_t n)`: every pointer
        // before a `size_t` shares that length. One rule, shared with the
        // driver, so the signature and the call sites cannot disagree.
        let mut slices = Vec::new();
        if let Some(group) = slice_group(program, &function.signature.params) {
            if let Some(length_name) = function.signature.params[group.length].name.clone() {
                for index in &group.pointers {
                    let param = &function.signature.params[*index];
                    let Some(pointer_name) = &param.name else {
                        continue;
                    };
                    let Some(Type::Pointer { pointee, is_const }) = program.types.get(param.ty)
                    else {
                        continue;
                    };
                    slices.push(SlicePlan {
                        pointer: pointer_name.clone(),
                        length: length_name.clone(),
                        element: *pointee,
                        is_const: *is_const,
                    });
                }
            }
        }

        let mut assigned = BTreeSet::new();
        let mut written = BTreeSet::new();
        if let Some(body) = &function.body {
            collect_assigned(body, &mut assigned);
            collect_mutable_borrows(program, body, &mut assigned);
            collect_place_writes(body, &mut written);
        }

        let mut params = BTreeSet::new();
        for param in &function.signature.params {
            if let Some(name) = &param.name {
                params.insert(name.clone());
            }
        }

        Ok(Self {
            program,
            function: &function.name,
            ret: function.signature.ret,
            assigned,
            params,
            slices,
            borrowed: RefCell::new(BTreeSet::new()),
            heap: RefCell::new(BTreeSet::new()),
            freed: RefCell::new(BTreeSet::new()),
            written,
            labels: Cell::new(0),
        })
    }

    /// A distinct label name for one generated loop or block.
    fn label(&self, stem: &str) -> String {
        let serial = self.labels.get() + 1;
        self.labels.set(serial);
        format!("{stem}_{serial}")
    }

    fn function_item(&self, function: &Function) -> Result<RFn, TranslateError> {
        let source = function
            .body
            .as_ref()
            .ok_or_else(|| self.error("only function definitions are translated"))?;

        let mut params = Vec::new();
        for param in &function.signature.params {
            let mut name = param
                .name
                .clone()
                .ok_or_else(|| self.error("a parameter has no name"))?;
            check_ident(&name).map_err(|message| self.error(message))?;
            if self.slice_by_length(&name).is_some() {
                // The length is not an argument: every use of it lowers to
                // `{slice}.len()`, whether or not the body mentions it.
                continue;
            }
            if let Some(plan) = self.slice_by_pointer(&name) {
                let element = self.rust_type(plan.element)?;
                let reference = if plan.is_const { "&" } else { "&mut " };
                params.push((name, format!("{reference}[{element}]")));
                continue;
            }
            if !block_mentions(source, &name) {
                // C allows an unused parameter; Rust warns about it, and V1
                // runs clippy with `-D warnings` on the generated crate.
                name = format!("_{name}");
            } else if self.assigned.contains(&name) {
                // C parameters are mutable; Rust parameters are not unless
                // asked, and assigning through a parameter is ordinary L0.
                name = format!("mut {name}");
            }
            params.push((name, self.rust_type(param.ty)?));
        }

        if self.is_pointer(function.signature.ret) {
            return Err(self.error(
                "a function returning a pointer needs an explicit lifetime; outside the M2 pointer step",
            ));
        }
        let ret = self.rust_type(function.signature.ret)?;
        let value = !is_unit(self.program, function.signature.ret);
        let body = self.body(source, value)?;
        let span = &function.provenance.span;
        Ok(RFn {
            cfg: cfg_for(self.function, &function.provenance.config)?,
            docs: vec![format!(
                "ferricast: translated from {}:{}",
                span.file, span.line
            )],
            name: function.name.clone(),
            public: function.linkage == Linkage::External,
            params,
            ret,
            body,
        })
    }

    fn body(&self, block: &Block, returns_value: bool) -> Result<Vec<RStmt>, TranslateError> {
        let ctx = Context::default();
        let mut out = Vec::new();
        for (index, stmt) in block.stmts.iter().enumerate() {
            let last = index + 1 == block.stmts.len();
            if last && returns_value {
                if let StmtKind::Return(Some(value)) = &stmt.kind {
                    out.push(RStmt::Tail(self.value(value, self.ret)?));
                    continue;
                }
            }
            if last && !returns_value {
                if let StmtKind::Return(None) = &stmt.kind {
                    continue;
                }
            }
            out.extend(self.stmt(stmt, &ctx)?);
        }
        if returns_value {
            match block.stmts.last() {
                Some(stmt) if statement_diverges(stmt) => {}
                _ => {
                    // Falling off the end of a non-void C function is UB if the
                    // value is used. A panic preserves that reading instead of
                    // inventing a value.
                    out.push(RStmt::Expr(RExpr::Call {
                        callee: Box::new(RExpr::Path("unreachable!".to_string())),
                        args: Vec::new(),
                    }));
                }
            }
        }
        Ok(out)
    }

    fn nested(&self, block: &Block, ctx: &Context) -> Result<Vec<RStmt>, TranslateError> {
        self.nested_stmts(&block.stmts, ctx)
    }

    fn nested_stmts(&self, stmts: &[Stmt], ctx: &Context) -> Result<Vec<RStmt>, TranslateError> {
        let mut out = Vec::new();
        for stmt in stmts {
            out.extend(self.stmt(stmt, ctx)?);
        }
        Ok(out)
    }

    fn stmt(&self, stmt: &Stmt, ctx: &Context) -> Result<Vec<RStmt>, TranslateError> {
        let single = match &stmt.kind {
            StmtKind::Decl { name, ty, init } => vec![self.decl(name, *ty, init.as_ref())?],
            StmtKind::Expr(expr) => vec![self.expr_statement(expr)?],
            StmtKind::If {
                cond,
                then_branch,
                else_branch,
            } => vec![RStmt::If {
                cond: self.condition(cond)?,
                then_body: self.nested(then_branch, ctx)?,
                else_body: match else_branch {
                    Some(block) => Some(self.nested(block, ctx)?),
                    None => None,
                },
            }],
            StmtKind::While { cond, body } => {
                let body_ctx = ctx.loop_body(None, None);
                vec![RStmt::While {
                    cond: self.condition(cond)?,
                    body: self.nested(body, &body_ctx)?,
                }]
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => self.for_loop(init.as_deref(), cond.as_ref(), step.as_ref(), body, ctx)?,
            StmtKind::DoWhile { body, cond } => self.do_while(body, cond, ctx)?,
            StmtKind::Switch { scrutinee, cases } => {
                vec![self.switch(scrutinee, cases, ctx)?]
            }
            StmtKind::Return(value) => vec![RStmt::Return(match value {
                Some(value) => Some(self.value(value, self.ret)?),
                None => None,
            })],
            StmtKind::Break => {
                if ctx.in_arm && ctx.break_depth == 0 {
                    return Err(self.error(
                        "a break in the middle of a switch case needs a labeled block (document 06 section 10.2); M1 supports only a trailing break",
                    ));
                }
                match &ctx.break_label {
                    Some(label) => vec![RStmt::BreakLabel(label.clone())],
                    None => vec![RStmt::Break],
                }
            }
            StmtKind::Continue => {
                if !ctx.can_continue {
                    return Err(self.error("continue has no enclosing loop"));
                }
                match &ctx.continue_label {
                    Some(label) => vec![RStmt::BreakLabel(label.clone())],
                    None => vec![RStmt::Continue],
                }
            }
            StmtKind::Empty => Vec::new(),
        };
        Ok(single)
    }

    fn for_loop(
        &self,
        init: Option<&Stmt>,
        cond: Option<&Expr>,
        step: Option<&Expr>,
        body: &Block,
        ctx: &Context,
    ) -> Result<Vec<RStmt>, TranslateError> {
        let mut out = Vec::new();
        if let Some(init) = init {
            out.extend(self.stmt(init, ctx)?);
        }
        let condition = match cond {
            Some(cond) => self.condition(cond)?,
            None => RExpr::Bool(true),
        };
        if block_has_continue(body) {
            // `continue` must still run the step, so the body is a labeled
            // block that `continue` leaves and the step runs after it. A
            // `break` inside that block cannot leave the loop unlabeled, so
            // the loop carries a label of its own.
            let body_label = self.label("for_body");
            let loop_label = self.label("for_loop");
            let body_ctx = ctx.loop_body(Some(body_label.clone()), Some(loop_label.clone()));
            let mut inner = vec![RStmt::If {
                cond: RExpr::Unary {
                    op: "!",
                    expr: Box::new(condition),
                },
                then_body: vec![RStmt::BreakLabel(loop_label.clone())],
                else_body: None,
            }];
            inner.push(RStmt::Block {
                label: Some(body_label),
                body: self.nested(body, &body_ctx)?,
            });
            if let Some(step) = step {
                inner.push(self.expr_statement(step)?);
            }
            out.push(RStmt::Loop {
                label: Some(loop_label),
                body: inner,
            });
        } else {
            let body_ctx = ctx.loop_body(None, None);
            let mut body_stmts = self.nested(body, &body_ctx)?;
            if let Some(step) = step {
                body_stmts.push(self.expr_statement(step)?);
            }
            out.push(RStmt::While {
                cond: condition,
                body: body_stmts,
            });
        }
        Ok(out)
    }

    fn do_while(
        &self,
        body: &Block,
        cond: &Expr,
        ctx: &Context,
    ) -> Result<Vec<RStmt>, TranslateError> {
        let condition = self.condition(cond)?;
        let mut inner = Vec::new();
        let mut loop_label = None;
        if block_has_continue(body) {
            let body_label = self.label("do_body");
            let label = self.label("do_loop");
            let body_ctx = ctx.loop_body(Some(body_label.clone()), Some(label.clone()));
            inner.push(RStmt::Block {
                label: Some(body_label),
                body: self.nested(body, &body_ctx)?,
            });
            loop_label = Some(label);
        } else {
            let body_ctx = ctx.loop_body(None, None);
            inner.extend(self.nested(body, &body_ctx)?);
        }
        let finish = RStmt::If {
            cond: RExpr::Unary {
                op: "!",
                expr: Box::new(condition),
            },
            then_body: vec![match &loop_label {
                Some(label) => RStmt::BreakLabel(label.clone()),
                None => RStmt::Break,
            }],
            else_body: None,
        };
        inner.push(finish);
        Ok(vec![RStmt::Loop {
            label: loop_label,
            body: inner,
        }])
    }

    fn switch(
        &self,
        scrutinee: &Expr,
        cases: &[Case],
        ctx: &Context,
    ) -> Result<RStmt, TranslateError> {
        let scrutinee = self.value(scrutinee, scrutinee.ty)?;
        let arm_ctx = ctx.switch_arm();
        let mut arms: Vec<MatchArm> = Vec::new();
        let mut pending: Vec<Pattern> = Vec::new();
        let mut pending_default = false;
        let mut has_default = false;

        for case in cases {
            match case.label {
                Some(label) => pending.push(Pattern::Int(label)),
                None => pending_default = true,
            }
            if case.falls_through {
                if case.body.stmts.is_empty() {
                    // An empty case just adds another label to the next arm.
                    continue;
                }
                return Err(self.error(
                    "switch fallthrough with statements is outside the M1 subset (document 06 section 10.2)",
                ));
            }

            let mut stmts: &[Stmt] = &case.body.stmts;
            if let Some(Stmt {
                kind: StmtKind::Break,
                ..
            }) = stmts.last()
            {
                stmts = &stmts[..stmts.len() - 1];
            }
            let body = self.nested_stmts(stmts, &arm_ctx)?;
            let patterns = if pending_default {
                has_default = true;
                vec![Pattern::Default]
            } else {
                std::mem::take(&mut pending)
            };
            arms.push(MatchArm { patterns, body });
            pending_default = false;
        }

        if pending_default && !has_default {
            arms.push(MatchArm {
                patterns: vec![Pattern::Default],
                body: Vec::new(),
            });
            has_default = true;
        }
        if !pending.is_empty() {
            return Err(self.error("a switch case has no body"));
        }
        if !has_default {
            arms.push(MatchArm {
                patterns: vec![Pattern::Default],
                body: Vec::new(),
            });
        }
        // `_` matches everything, so a `default` that is not last in C would
        // make every later case dead in Rust. Each arm's body is complete
        // (M1 refuses fallthrough with statements), so moving the `default`
        // arm to the end keeps C's meaning.
        if let Some(index) = arms
            .iter()
            .position(|arm| arm.patterns.contains(&Pattern::Default))
        {
            if index + 1 != arms.len() {
                let default_arm = arms.remove(index);
                arms.push(default_arm);
            }
        }
        Ok(RStmt::Match { scrutinee, arms })
    }

    fn decl(&self, name: &str, ty: TypeId, init: Option<&Expr>) -> Result<RStmt, TranslateError> {
        check_ident(name).map_err(|message| self.error(message))?;
        if let Some(init) = init {
            if let Some(pointee) = self.heap_allocation(ty, init)? {
                // `malloc` of one object is that object's owner: the Rust
                // binding is a `Box`, allocated where C's allocation happened
                // and released where `free` appears.
                self.heap.borrow_mut().insert(name.to_string());
                let element = self.rust_type(pointee)?;
                let value =
                    zero_value(self.program, pointee).map_err(|message| self.error(message))?;
                return Ok(RStmt::Let {
                    name: name.to_string(),
                    mutable: self.written.contains(name),
                    ty: format!("Box<{element}>"),
                    init: Some(RExpr::Call {
                        callee: Box::new(RExpr::Path("Box::new".to_string())),
                        args: vec![value],
                    }),
                });
            }
        }
        if self.is_mutable_pointer(ty) {
            if let Some(init) = init {
                self.track_borrow(init)?;
            }
        }
        let rust_ty = self.rust_type(ty)?;
        let init = match init {
            Some(init) => Some(self.reborrow(self.value(init, ty)?, ty)),
            None => match self.program.types.canonical(ty) {
                Some(Type::Array { .. }) | Some(Type::Record { .. }) => {
                    // C leaves these indeterminate. Zeroing keeps the generated
                    // Rust total; definite-assignment analysis reports reads
                    // that depend on it.
                    Some(zero_value(self.program, ty).map_err(|message| self.error(message))?)
                }
                _ => None,
            },
        };
        Ok(RStmt::Let {
            name: name.to_string(),
            mutable: self.assigned.contains(name),
            ty: rust_ty,
            init,
        })
    }

    /// `T *p = malloc(sizeof(T))`: the one heap allocation this step lowers.
    ///
    /// The exporter folds `sizeof(T)` to its byte count, so the request is
    /// checked against the pointee's layout. A request for more than one object
    /// is a heap array, which needs the extent model; `calloc`, `realloc` and a
    /// size that is not a constant are outside the step and named as such.
    fn heap_allocation(&self, ty: TypeId, init: &Expr) -> Result<Option<TypeId>, TranslateError> {
        let inner = unwrap_casts(init);
        let ExprKind::Call {
            callee: Callee::Unresolved(name),
            args,
        } = &inner.kind
        else {
            return Ok(None);
        };
        if name != "malloc" && name != "calloc" && name != "realloc" && name != "free" {
            return Ok(None);
        }
        if name != "malloc" {
            return Err(self.error(format!(
                "{name} needs the M2 heap model; only `malloc` of one object is translated"
            )));
        }
        let Some(Type::Pointer { pointee, .. }) = self.program.types.canonical(ty) else {
            return Err(self.error(
                "a malloc result needs a pointer initialization, `T *p = malloc(sizeof(T))`",
            ));
        };
        let (Some(size), Some(layout)) = (int_literal(&args[0]), type_size(self.program, *pointee))
        else {
            return Err(self.error(
                "a malloc whose size is not the pointee's `sizeof` needs the M2 extent model",
            ));
        };
        if size < 0 || size as u64 != layout {
            return Err(self.error(format!(
                "malloc of {size} bytes is not one {layout}-byte object; a heap array needs the M2 extent model"
            )));
        }
        Ok(Some(*pointee))
    }

    /// `free(p)` on a heap local: the Rust owner is dropped exactly where C
    /// released it, and the name is dead afterwards.
    fn free_statement(&self, args: &[Expr]) -> Result<RStmt, TranslateError> {
        let argument = unwrap_casts(&args[0]);
        let ExprKind::Local(name) = &argument.kind else {
            return Err(self
                .error("freeing a pointer that is not a heap local needs the M2 ownership model"));
        };
        if !self.heap.borrow().contains(name) {
            return Err(self.error(format!(
                "freeing {name}, which is not a heap allocation, needs the M2 ownership model"
            )));
        }
        if !self.freed.borrow_mut().insert(name.clone()) {
            return Err(self.error(format!(
                "{name} is freed twice; double free is UB-004, which the M2 ownership model rejects"
            )));
        }
        Ok(RStmt::Expr(RExpr::Call {
            callee: Box::new(RExpr::Path("drop".to_string())),
            args: vec![RExpr::Path(name.clone())],
        }))
    }

    fn expr_statement(&self, expr: &Expr) -> Result<RStmt, TranslateError> {
        if let ExprKind::Call {
            callee: Callee::Unresolved(name),
            args,
        } = &expr.kind
        {
            if name == "free" {
                return self.free_statement(args);
            }
        }
        if let ExprKind::Cast { to, expr, .. } = &expr.kind {
            if matches!(self.program.types.get(*to), Some(Type::Void)) {
                // `(void)x;` evaluates `x` and drops the value.
                return Ok(RStmt::Discard(self.expr(expr)?));
            }
        }
        match &expr.kind {
            ExprKind::Assign { op, lhs, rhs } => self.assign_statement(op, lhs, rhs),
            ExprKind::Unary {
                op,
                operand,
                postfix: _,
            } if op == "++" || op == "--" => {
                if let Some(name) = root_local(operand) {
                    if self.borrowed.borrow().contains(name) {
                        return Err(self.error(format!(
                            "{name} is updated while a mutable pointer borrows it; the M2 ownership model is needed"
                        )));
                    }
                }
                let target = self.expr(operand)?;
                let step = if op == "++" {
                    "wrapping_add"
                } else {
                    "wrapping_sub"
                };
                if is_unsigned(self.program, operand.ty) {
                    Ok(RStmt::Assign {
                        target: self.expr(operand)?,
                        op: "=",
                        value: RExpr::Method {
                            receiver: Box::new(target),
                            method: step.to_string(),
                            args: vec![RExpr::int(1)],
                        },
                    })
                } else {
                    Ok(RStmt::Assign {
                        target,
                        op: if op == "++" { "+=" } else { "-=" },
                        value: RExpr::int(1),
                    })
                }
            }
            _ => Ok(RStmt::Expr(self.expr(expr)?)),
        }
    }

    fn assign_statement(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Result<RStmt, TranslateError> {
        if let Some(name) = root_local(lhs) {
            if self.borrowed.borrow().contains(name) {
                return Err(self.error(format!(
                    "{name} is assigned while a mutable pointer borrows it; the M2 ownership model is needed"
                )));
            }
        }
        if self.is_mutable_pointer(lhs.ty) && op == "=" {
            self.track_borrow(rhs)?;
        }
        if let Some(name) = root_local(lhs) {
            if let Some(plan) = self.slice_by_length(name) {
                return Err(self.error(format!(
                    "{name} is the length of slice {}; assigning it needs the M2 extent facts",
                    plan.pointer
                )));
            }
        }
        if op == "<<=" || op == ">>=" {
            // The same shift the binary form lowers, so an out-of-range count
            // keeps its UB-007 panic instead of wrapping silently.
            let shift = self.shift(if op == "<<=" { "<<" } else { ">>" }, lhs, rhs)?;
            if let RExpr::Binary {
                op: shift_op,
                lhs: base,
                rhs: count,
            } = &shift
            {
                if *shift_op == "<<" || *shift_op == ">>" {
                    return Ok(RStmt::Assign {
                        target: (**base).clone(),
                        op: if *shift_op == "<<" { "<<=" } else { ">>=" },
                        value: (**count).clone(),
                    });
                }
            }
            return Ok(RStmt::Assign {
                target: self.expr(lhs)?,
                op: "=",
                value: shift,
            });
        }
        if op == "=" && self.is_mutable_pointer(lhs.ty) {
            // `p = q` leaves both C pointers valid, which two Rust `&mut`
            // references cannot express. A fresh borrow (`p = &x`) and a local
            // that has not taken a borrow yet are still fine; a parameter that
            // already holds one is not.
            if let Some(name) = root_local(lhs) {
                if self.params.contains(name) {
                    return Err(self.error(format!(
                        "{name} is a pointer parameter; assigning it another pointer needs the M2 ownership model"
                    )));
                }
            }
        }
        let op = match op {
            "=" => "=",
            "+=" => "+=",
            "-=" => "-=",
            "*=" => "*=",
            "/=" => "/=",
            "%=" => "%=",
            "&=" => "&=",
            "|=" => "|=",
            "^=" => "^=",
            other => {
                return Err(self.error(format!("assignment operator {other} is not supported")))
            }
        };
        let wrapping = if is_unsigned(self.program, lhs.ty) {
            match op {
                "+=" => Some("wrapping_add"),
                "-=" => Some("wrapping_sub"),
                "*=" => Some("wrapping_mul"),
                _ => None,
            }
        } else {
            None
        };
        if let Some(method) = wrapping {
            let base = self.expr(lhs)?;
            return Ok(RStmt::Assign {
                target: base.clone(),
                op: "=",
                value: RExpr::Method {
                    receiver: Box::new(base),
                    method: method.to_string(),
                    args: vec![self.value(rhs, lhs.ty)?],
                },
            });
        }
        Ok(RStmt::Assign {
            target: self.expr(lhs)?,
            op,
            value: self.reborrow(self.value(rhs, lhs.ty)?, lhs.ty),
        })
    }

    fn expr(&self, expr: &Expr) -> Result<RExpr, TranslateError> {
        match &expr.kind {
            ExprKind::IntLit(value) => Ok(self.int_literal(*value, expr.ty)),
            ExprKind::FloatLit(value) => Ok(RExpr::Float(*value)),
            ExprKind::BoolLit(value) => Ok(RExpr::Bool(*value)),
            ExprKind::CharLit(value) => Ok(self.int_literal(i64::from(*value), expr.ty)),
            ExprKind::StringLit(value) => Ok(RExpr::Bytes(value.clone().into_bytes())),
            ExprKind::Local(name) => {
                if self.freed.borrow().contains(name) {
                    return Err(self.error(format!(
                        "{name} is used after free, which is UB-003; safe Rust cannot express it"
                    )));
                }
                if let Some(plan) = self.slice_by_length(name) {
                    return Ok(RExpr::Method {
                        receiver: Box::new(RExpr::Path(plan.pointer.clone())),
                        method: "len".to_string(),
                        args: Vec::new(),
                    });
                }
                if self.slice_by_pointer(name).is_some() {
                    return Ok(RExpr::Path(name.clone()));
                }
                Ok(RExpr::Path(name.clone()))
            }
            ExprKind::Global(id) => {
                let global = self
                    .program
                    .global(id)
                    .ok_or_else(|| self.error(format!("global {id} does not exist")))?;
                if !global.is_const {
                    return Err(self.error(format!(
                        "mutable global {} needs the T1 ownership model",
                        global.name
                    )));
                }
                Ok(RExpr::Path(global.name.clone()))
            }
            ExprKind::EnumConst { value, .. } => Ok(self.int_literal(*value, expr.ty)),
            ExprKind::Unary { op, operand, .. } => match op.as_str() {
                "-" if is_unsigned(self.program, operand.ty) => Ok(RExpr::Method {
                    receiver: Box::new(self.typed(self.value(operand, operand.ty)?, operand.ty)),
                    method: "wrapping_neg".to_string(),
                    args: Vec::new(),
                }),
                // A negated literal keeps its own type: without it, a cast of
                // the result would infer the target into the literal and reject
                // the negation (`(-1) as u32` is an error, `-1i32 as u32` is not).
                "-" => Ok(RExpr::Unary {
                    op: "-",
                    expr: Box::new(self.typed(self.value(operand, operand.ty)?, operand.ty)),
                }),
                "~" => Ok(RExpr::Unary {
                    op: "!",
                    expr: Box::new(self.typed(self.value(operand, operand.ty)?, operand.ty)),
                }),
                "+" => self.value(operand, operand.ty),
                // A pointer to one object is a reference, so a dereference is
                // a dereference and an address-of is a borrow.
                "*" => {
                    // A slice parameter is `&[T]`: `*p` would be an unsized
                    // place. The C that says `*p` treats `p` as one object, so
                    // the two readings disagree and the extent facts have to
                    // decide.
                    if let ExprKind::Local(name) = &unwrap_casts(operand).kind {
                        if self.slice_by_pointer(name).is_some() {
                            return Err(self.error(format!(
                                "{name} is a slice parameter, so `*{name}` reads it as one object; the M2 extent facts are needed"
                            )));
                        }
                    }
                    Ok(RExpr::Unary {
                        op: "*",
                        expr: Box::new(self.value(operand, operand.ty)?),
                    })
                }
                "&" => {
                    let mutable = matches!(
                        self.program.types.canonical(expr.ty),
                        Some(Type::Pointer {
                            is_const: false,
                            ..
                        })
                    );
                    Ok(RExpr::Unary {
                        op: if mutable { "&mut" } else { "&" },
                        expr: Box::new(self.expr(operand)?),
                    })
                }
                "!" => Ok(RExpr::Unary {
                    op: "!",
                    expr: Box::new(self.condition(operand)?),
                }),
                "++" | "--" => Err(self.error(format!("{op} is only translated as a statement"))),
                other => Err(self.error(format!("unary operator {other} is not supported"))),
            },
            ExprKind::Binary { op, lhs, rhs } => self.binary(op, lhs, rhs),
            ExprKind::Assign { .. } => {
                Err(self.error("an assignment used as a value is not supported"))
            }
            ExprKind::Index { base, index } => Ok(RExpr::Index {
                base: Box::new(self.index_base(base)?),
                index: Box::new(self.index_value(index)?),
            }),
            ExprKind::Member { base, field, arrow } => {
                // `p->f` is `p.f` through the reference: Rust's field access
                // dereferences the reference the parameter already is.
                if *arrow {
                    self.check_arrow(base)?;
                }
                Ok(RExpr::Field {
                    base: Box::new(self.expr(base)?),
                    field: field.clone(),
                })
            }
            ExprKind::Cond {
                cond,
                then_branch,
                else_branch,
            } => Ok(RExpr::If {
                cond: Box::new(self.condition(cond)?),
                then_branch: Box::new(self.value(then_branch, expr.ty)?),
                else_branch: Box::new(self.value(else_branch, expr.ty)?),
            }),
            ExprKind::InitList(_) => self.aggregate(expr, expr.ty),
            ExprKind::Call { callee, args } => {
                let (name, parameters, group) =
                    match callee {
                        Callee::Direct(id) => {
                            let function = self.program.function(id).ok_or_else(|| {
                                self.error(format!("call target {id} does not exist"))
                            })?;
                            let params = &function.signature.params;
                            (
                                function.name.clone(),
                                params.iter().map(|param| param.ty).collect::<Vec<_>>(),
                                slice_group(self.program, params),
                            )
                        }
                        Callee::Indirect(_) => {
                            return Err(self.error("indirect calls are not supported"))
                        }
                        Callee::Unresolved(name) => return Err(self.error(if name == "malloc" {
                            "malloc is translated only in a declaration, `T *p = malloc(sizeof(T))`"
                                .to_string()
                        } else {
                            format!("call to unresolved function {name}")
                        })),
                    };
                let mut lowered = Vec::with_capacity(args.len());
                let mut mutable_roots = BTreeSet::new();
                for (index, arg) in args.iter().enumerate() {
                    if group.as_ref().is_some_and(|group| group.length == index) {
                        // The callee takes the slice itself; its length is the
                        // slice's `len()` in Rust, not an argument.
                        continue;
                    }
                    let expected = parameters.get(index).copied().unwrap_or(arg.ty);
                    // A heap pointer is an owner (`Box`), and lending it to a
                    // callee would move or reborrow it with a lifetime the
                    // model does not carry yet.
                    if let Some(root) = root_local(unwrap_casts(arg)) {
                        if self.heap.borrow().contains(root) {
                            return Err(self.error(format!(
                                "{root} is a heap pointer passed to a call, which needs the M2 ownership model"
                            )));
                        }
                    }
                    // C lets one object reach a call twice, once per pointer
                    // parameter, and the callee may write through either. Rust
                    // refuses the second mutable borrow, so the call is
                    // refused rather than emitted as code that does not build.
                    if matches!(
                        self.program.types.canonical(expected),
                        Some(Type::Pointer {
                            is_const: false,
                            ..
                        })
                    ) {
                        if let Some(root) = mutable_root(arg) {
                            if !mutable_roots.insert(root.clone()) {
                                return Err(self.error(format!(
                                    "{root} is passed to two mutable parameters, which C allows to alias; the M2 ownership model is needed"
                                )));
                            }
                        }
                    }
                    if let Some(group) =
                        group.as_ref().filter(|group| group.contains_pointer(index))
                    {
                        // The callee's slice is exactly its length argument: a
                        // call may pass an array longer than the count, and C
                        // reads only the first `n` elements.
                        lowered.push(self.slice_reference(arg, expected, &args[group.length])?);
                        continue;
                    }
                    if let Some(decayed) = self.decayed_reference(arg, expected)? {
                        lowered.push(decayed);
                        continue;
                    }
                    let value = self.value(arg, expected)?;
                    lowered.push(self.reborrow(value, expected));
                }
                Ok(RExpr::Call {
                    callee: Box::new(RExpr::Path(name)),
                    args: lowered,
                })
            }
            ExprKind::Cast { to, expr, .. } => self.cast(*to, expr),
            // Parentheses are re-derived by the printer from precedence, so
            // the source grouping node adds nothing here.
            ExprKind::Paren(expr) => self.expr(expr),
            ExprKind::Null | ExprKind::Unsupported(_) => Err(self.error(format!(
                "expression {:?} is outside the M1 translation subset",
                expr.kind
            ))),
        }
    }

    fn aggregate(&self, expr: &Expr, ty: TypeId) -> Result<RExpr, TranslateError> {
        let ExprKind::InitList(elems) = &expr.kind else {
            return Err(self.error("expected an initializer list"));
        };
        // A typedef of a record or array initializes like the type it names.
        match self.program.types.canonical(ty) {
            Some(Type::Record { name }) => {
                let record = self
                    .program
                    .record(name)
                    .ok_or_else(|| self.error(format!("record {name} is not defined")))?;
                let mut fields = Vec::with_capacity(record.fields.len());
                for (index, field) in record.fields.iter().enumerate() {
                    let value = elems.get(index).ok_or_else(|| {
                        self.error(format!("record {name} is missing field {}", field.name))
                    })?;
                    fields.push((field.name.clone(), self.value(value, field.ty)?));
                }
                Ok(RExpr::StructLit {
                    path: name.clone(),
                    fields,
                })
            }
            Some(Type::Array { elem, .. }) => {
                let mut values = Vec::with_capacity(elems.len());
                for elem_expr in elems {
                    values.push(self.value(elem_expr, *elem)?);
                }
                Ok(RExpr::ArrayLit(values))
            }
            _ => Err(self.error("an initializer list needs a record or array type")),
        }
    }

    fn binary(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Result<RExpr, TranslateError> {
        if self.is_pointer(lhs.ty) || self.is_pointer(rhs.ty) {
            // A C pointer comparison compares addresses, and pointer
            // arithmetic is bounded differently; both need the M2 ownership
            // and extent facts rather than a Rust operator.
            return Err(self.error(format!(
                "operator {op} on a pointer needs the M2 ownership model"
            )));
        }
        match op {
            "&&" | "||" => Ok(RExpr::Binary {
                op: if op == "&&" { "&&" } else { "||" },
                lhs: Box::new(self.condition(lhs)?),
                rhs: Box::new(self.condition(rhs)?),
            }),
            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                if let Some(empty) = self.len_vs_zero(op, lhs, rhs) {
                    return Ok(empty);
                }
                Ok(RExpr::Binary {
                    op: match op {
                        "==" => "==",
                        "!=" => "!=",
                        "<" => "<",
                        "<=" => "<=",
                        ">" => ">",
                        _ => ">=",
                    },
                    lhs: Box::new(self.value(lhs, lhs.ty)?),
                    rhs: Box::new(self.value(rhs, rhs.ty)?),
                })
            }
            "<<" | ">>" => self.shift(op, lhs, rhs),
            "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" => {
                let lhs_expr = self.value(lhs, lhs.ty)?;
                let rhs_expr = self.value(rhs, rhs.ty)?;
                if matches!(op, "+" | "-" | "*") && is_unsigned(self.program, lhs.ty) {
                    let method = match op {
                        "+" => "wrapping_add",
                        "-" => "wrapping_sub",
                        _ => "wrapping_mul",
                    };
                    return Ok(RExpr::Method {
                        receiver: Box::new(self.typed(lhs_expr, lhs.ty)),
                        method: method.to_string(),
                        args: vec![rhs_expr],
                    });
                }
                Ok(RExpr::Binary {
                    op: match op {
                        "+" => "+",
                        "-" => "-",
                        "*" => "*",
                        "/" => "/",
                        "%" => "%",
                        "&" => "&",
                        "|" => "|",
                        _ => "^",
                    },
                    lhs: Box::new(lhs_expr),
                    rhs: Box::new(rhs_expr),
                })
            }
            other => Err(self.error(format!("binary operator {other} is not supported"))),
        }
    }

    fn shift(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Result<RExpr, TranslateError> {
        let lhs_expr = self.value(lhs, lhs.ty)?;
        let rhs_expr = self.value(rhs, rhs.ty)?;
        let width = self.int_width(lhs.ty)?;
        let literal = int_literal(rhs);
        if let Some(count) = literal {
            if count >= 0 && (count as u64) < width {
                return Ok(RExpr::Binary {
                    op: if op == "<<" { "<<" } else { ">>" },
                    lhs: Box::new(lhs_expr),
                    rhs: Box::new(rhs_expr),
                });
            }
        }
        let method = if op == "<<" {
            "checked_shl"
        } else {
            "checked_shr"
        };
        // A literal count already fits `u32`; spelling it with the suffix
        // avoids a cast clippy would reject as unnecessary.
        let count = match literal {
            Some(count) if count >= 0 => RExpr::typed_int(count, "u32"),
            _ => RExpr::Cast {
                expr: Box::new(rhs_expr),
                ty: "u32".to_string(),
            },
        };
        let checked = RExpr::Method {
            receiver: Box::new(self.typed(lhs_expr, lhs.ty)),
            method: method.to_string(),
            args: vec![count],
        };
        Ok(RExpr::Method {
            receiver: Box::new(checked),
            method: "expect".to_string(),
            args: vec![RExpr::Str("shift count out of range (UB-007)".to_string())],
        })
    }

    fn condition(&self, expr: &Expr) -> Result<RExpr, TranslateError> {
        if self.is_pointer(expr.ty) {
            return Err(self.error("a pointer used as a condition needs the M2 ownership model"));
        }
        if let ExprKind::Cast {
            to, expr: inner, ..
        } = &expr.kind
        {
            if is_bool(self.program, *to) {
                return self.condition(inner);
            }
        }
        match &expr.kind {
            ExprKind::Binary { op, lhs, rhs }
                if matches!(
                    op.as_str(),
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
                ) =>
            {
                self.binary(op, lhs, rhs)
            }
            ExprKind::Paren(inner) => self.condition(inner),
            ExprKind::Unary { op, operand, .. } if op == "!" => Ok(RExpr::Unary {
                op: "!",
                expr: Box::new(self.condition(operand)?),
            }),
            ExprKind::BoolLit(value) => Ok(RExpr::Bool(*value)),
            ExprKind::IntLit(value) => Ok(RExpr::Bool(*value != 0)),
            _ if is_bool(self.program, expr.ty) => self.expr(expr),
            _ => Ok(RExpr::Binary {
                op: "!=",
                lhs: Box::new(self.expr(expr)?),
                rhs: Box::new(RExpr::int(0)),
            }),
        }
    }

    /// Translate `expr` in a position that needs `expected`, inserting the
    /// `as` cast C relies on when a comparison result is used as an integer.
    fn value(&self, expr: &Expr, expected: TypeId) -> Result<RExpr, TranslateError> {
        let rendered = self.expr(expr)?;
        if self.is_boolean_expression(expr) && !is_bool(self.program, expected) {
            let ty = self.rust_type(expected)?;
            return Ok(RExpr::Cast {
                expr: Box::new(rendered),
                ty,
            });
        }
        Ok(rendered)
    }

    /// Whether the expression renders as a Rust `bool`, which can differ from
    /// its C type: comparisons have type `int` in C but produce `bool` here.
    fn is_boolean_expression(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::BoolLit(_) => true,
            ExprKind::Binary { op, .. } => matches!(
                op.as_str(),
                "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
            ),
            ExprKind::Unary { op, .. } => op == "!",
            ExprKind::Cast { to, .. } => is_bool(self.program, *to),
            ExprKind::Paren(inner) => self.is_boolean_expression(inner),
            ExprKind::Cond {
                then_branch,
                else_branch,
                ..
            } => self.is_boolean_expression(then_branch) && self.is_boolean_expression(else_branch),
            _ => is_bool(self.program, expr.ty),
        }
    }

    /// An integer literal, spelled with its Rust type when Rust could not infer
    /// the C type from context: a value outside `i32` (Rust's default) would
    /// either not compile or change value.
    fn int_literal(&self, value: i64, ty: TypeId) -> RExpr {
        let out_of_range = value > i64::from(i32::MAX) || value < i64::from(i32::MIN);
        // An unsigned value stored as a negative bit pattern (a 64-bit constant
        // above `i64::MAX`) needs its type as well, so it prints unsigned.
        let negative_unsigned = value < 0 && is_unsigned(self.program, ty);
        match self.rust_type(ty) {
            Ok(rust) if out_of_range || negative_unsigned => RExpr::typed_int(value, rust),
            _ => RExpr::int(value),
        }
    }

    /// An expression that Rust cannot type on its own: the receiver of a
    /// method call (E0689) or the operand of a unary operator, where the
    /// surrounding type would otherwise be inferred into the literal.
    fn typed(&self, expr: RExpr, ty: TypeId) -> RExpr {
        match (expr, self.rust_type(ty)) {
            (
                RExpr::Int {
                    value,
                    suffix: None,
                },
                Ok(rust),
            ) => RExpr::typed_int(value, rust),
            (expr, _) => expr,
        }
    }

    fn cast(&self, to: TypeId, expr: &Expr) -> Result<RExpr, TranslateError> {
        if is_bool(self.program, to) {
            return self.condition(expr);
        }
        if same_type(self.program, to, expr.ty) {
            if self.is_boolean_expression(expr) && !is_bool(self.program, to) {
                let target = self.rust_type(to)?;
                return Ok(RExpr::Cast {
                    expr: Box::new(self.expr(expr)?),
                    ty: target,
                });
            }
            return self.expr(expr);
        }
        if let Some(Type::Pointer { pointee, is_const }) = self.program.types.canonical(to) {
            // `malloc` only lowers in the declaration that owns the object; a
            // cast is where every other position is caught.
            if let ExprKind::Call {
                callee: Callee::Unresolved(name),
                ..
            } = &unwrap_casts(expr).kind
            {
                if name == "malloc" {
                    return Err(self.error(
                        "malloc is translated only in a declaration, `T *p = malloc(sizeof(T))`",
                    ));
                }
            }
            // The one pointer conversion expressed here is adding const to the
            // pointee, which Rust's coercion already does at the use site.
            // Anything else changes what the pointer may reach.
            if let Some(Type::Pointer { pointee: from, .. }) = self.program.types.canonical(expr.ty)
            {
                if *is_const && same_type(self.program, *from, *pointee) {
                    return self.expr(expr);
                }
            }
            return Err(
                self.error("a pointer cast that changes the pointee needs the M2 ownership model")
            );
        }
        if self.is_pointer(expr.ty) {
            return Err(self.error("a cast from a pointer is outside the M2 pointer step"));
        }
        if let ExprKind::IntLit(value) = &expr.kind {
            // A cast of a constant is a constant: fold it, so a narrowing cast
            // truncates the value instead of leaving Rust to infer a width
            // (`(unsigned char)300` is 44, not 300).
            let bits = self.int_width(to)?;
            return Ok(self.int_literal(
                fold_integer_cast(*value, bits, !is_unsigned(self.program, to)),
                to,
            ));
        }
        if matches!(
            self.program.types.get(to),
            Some(Type::Record { .. }) | Some(Type::Array { .. })
        ) {
            return Err(self.error("C cannot cast to an aggregate type"));
        }
        let target = self.rust_type(to)?;
        Ok(RExpr::Cast {
            expr: Box::new(self.expr(expr)?),
            ty: target,
        })
    }

    /// Check that `->` reaches a record. The pointer itself is already a
    /// reference in the emitted Rust, so the field access needs no dereference.
    fn check_arrow(&self, base: &Expr) -> Result<(), TranslateError> {
        let record = match self.program.types.canonical(base.ty) {
            Some(Type::Pointer { pointee, .. }) => matches!(
                self.program.types.canonical(*pointee),
                Some(Type::Record { .. })
            ),
            _ => false,
        };
        if record {
            Ok(())
        } else {
            Err(self.error("`->` needs a pointer to a record"))
        }
    }

    /// The base of an index expression. C allows any array lvalue here: a
    /// local, a slice parameter, a field of a value, or an element of an array
    /// of arrays, which is itself an array in place.
    fn index_base(&self, base: &Expr) -> Result<RExpr, TranslateError> {
        let mut current = base;
        while let ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } = &current.kind {
            current = inner;
        }
        match &current.kind {
            ExprKind::Local(name) => {
                if self.slice_by_pointer(name).is_some() {
                    return Ok(RExpr::Path(name.clone()));
                }
                if matches!(
                    self.program.types.canonical(current.ty),
                    Some(Type::Array { .. })
                ) {
                    return Ok(RExpr::Path(name.clone()));
                }
                let mut message =
                    format!("indexing {name} is only supported for arrays and slice parameters");
                if let Some(reason) = self.unpaired_length(name) {
                    message.push_str("; ");
                    message.push_str(&reason);
                }
                Err(self.error(message))
            }
            ExprKind::Member { base, field, arrow } => {
                if *arrow {
                    self.check_arrow(base)?;
                }
                if !matches!(
                    self.program.types.canonical(current.ty),
                    Some(Type::Array { .. })
                ) {
                    return Err(self.error(format!("field {field} is not an array")));
                }
                Ok(RExpr::Field {
                    base: Box::new(self.expr(base)?),
                    field: field.clone(),
                })
            }
            ExprKind::Index { .. }
                if matches!(
                    self.program.types.canonical(current.ty),
                    Some(Type::Array { .. })
                ) =>
            {
                self.expr(current)
            }
            _ => Err(self.error("unsupported index base")),
        }
    }

    /// A value used as an index, coerced to `usize`.
    fn index_value(&self, expr: &Expr) -> Result<RExpr, TranslateError> {
        // A nonnegative integer literal already infers `usize` in index
        // position. Casting it would only add a clippy `unnecessary_cast`.
        if let ExprKind::IntLit(value) = expr.kind {
            if value >= 0 {
                return Ok(RExpr::int(value));
            }
        }
        let lowered = self.value(expr, expr.ty)?;
        if self.rust_type(expr.ty)? == "usize" {
            return Ok(lowered);
        }
        Ok(RExpr::Cast {
            expr: Box::new(lowered),
            ty: "usize".to_string(),
        })
    }

    /// Compare a slice length with zero as `is_empty()`, which clippy prefers
    /// and which states the intent directly.
    fn len_vs_zero(&self, op: &str, lhs: &Expr, rhs: &Expr) -> Option<RExpr> {
        // C's integer conversions wrap both operands in casts; the length and
        // the zero are under them.
        let lhs = unwrap_casts(lhs);
        let rhs = unwrap_casts(rhs);
        let (name, other) = match (&lhs.kind, &rhs.kind) {
            (ExprKind::Local(name), _) => (name, rhs),
            (_, ExprKind::Local(name)) => (name, lhs),
            _ => return None,
        };
        let plan = self.slice_by_length(name)?;
        let ExprKind::IntLit(0) = other.kind else {
            return None;
        };
        let empty = RExpr::Method {
            receiver: Box::new(RExpr::Path(plan.pointer.clone())),
            method: "is_empty".to_string(),
            args: Vec::new(),
        };
        match op {
            "==" => Some(empty),
            "!=" => Some(RExpr::Unary {
                op: "!",
                expr: Box::new(empty),
            }),
            _ => None,
        }
    }

    fn rust_type(&self, id: TypeId) -> Result<String, TranslateError> {
        match self.program.types.get(id) {
            // A pointer to one object is a reference. The slice pair is
            // handled before this point, so reaching here means no length
            // follows and the pointee is a single value.
            Some(Type::Pointer { pointee, is_const }) => {
                if matches!(
                    self.program.types.canonical(*pointee),
                    Some(Type::Pointer { .. })
                ) {
                    return Err(self.error("a pointer to a pointer needs the M2 ownership model"));
                }
                let element =
                    type_name(self.program, *pointee).map_err(|message| self.error(message))?;
                Ok(format!(
                    "{}{element}",
                    if *is_const { "&" } else { "&mut " }
                ))
            }
            _ => type_name(self.program, id).map_err(|message| self.error(message)),
        }
    }

    fn is_pointer(&self, id: TypeId) -> bool {
        matches!(self.program.types.canonical(id), Some(Type::Pointer { .. }))
    }

    fn is_mutable_pointer(&self, id: TypeId) -> bool {
        matches!(
            self.program.types.canonical(id),
            Some(Type::Pointer {
                is_const: false,
                ..
            })
        )
    }

    /// The Rust form of a C slice argument: the borrow of `arg`, bounded by
    /// the call's length argument.
    ///
    /// A callee taking `(const T *a, size_t n)` reads `n` elements wherever
    /// they start, so `sum(a, 2)` on a three-element array is `&a[..2]`, and
    /// `sum(&a[1], 2)` is `&a[1..][..2]`. Passing the whole array would hand
    /// the callee a longer slice than the C call did.
    fn slice_reference(
        &self,
        arg: &Expr,
        expected: TypeId,
        len: &Expr,
    ) -> Result<RExpr, TranslateError> {
        let inner = unwrap_casts(arg);
        let op = if self.is_mutable_pointer(expected) {
            "&mut"
        } else {
            "&"
        };
        let length = Box::new(self.index_value(len)?);
        if matches!(
            self.program.types.canonical(inner.ty),
            Some(Type::Array { .. })
        ) {
            return Ok(RExpr::Unary {
                op,
                expr: Box::new(RExpr::Index {
                    base: Box::new(self.expr(inner)?),
                    index: Box::new(RExpr::Range {
                        start: None,
                        end: Some(length),
                    }),
                }),
            });
        }
        // `&a[i]` is C's way of starting at element `i`; slicing the rest and
        // then the first `n` elements evaluates `i` once.
        if let ExprKind::Unary {
            op: unary_op,
            operand,
            ..
        } = &inner.kind
        {
            if unary_op == "&" {
                if let ExprKind::Index { base, index } = &unwrap_casts(operand).kind {
                    return Ok(RExpr::Unary {
                        op,
                        expr: Box::new(RExpr::Index {
                            base: Box::new(RExpr::Index {
                                base: Box::new(self.index_base(base)?),
                                index: Box::new(RExpr::Range {
                                    start: Some(Box::new(self.index_value(index)?)),
                                    end: None,
                                }),
                            }),
                            index: Box::new(RExpr::Range {
                                start: None,
                                end: Some(length),
                            }),
                        }),
                    });
                }
            }
        }
        // A pointer parameter is already a slice; it still has to be
        // narrowed to the count this call passes.
        let slice = self.value(arg, expected)?;
        Ok(RExpr::Unary {
            op,
            expr: Box::new(RExpr::Index {
                base: Box::new(slice),
                index: Box::new(RExpr::Range {
                    start: None,
                    end: Some(length),
                }),
            }),
        })
    }

    fn decayed_reference(
        &self,
        arg: &Expr,
        expected: TypeId,
    ) -> Result<Option<RExpr>, TranslateError> {
        if !self.is_pointer(expected) {
            return Ok(None);
        }
        let inner = unwrap_casts(arg);
        if !matches!(
            self.program.types.canonical(inner.ty),
            Some(Type::Array { .. })
        ) {
            return Ok(None);
        }
        let op = if self.is_mutable_pointer(expected) {
            "&mut"
        } else {
            "&"
        };
        Ok(Some(RExpr::Unary {
            op,
            expr: Box::new(RExpr::Index {
                base: Box::new(self.expr(inner)?),
                index: Box::new(RExpr::int(0)),
            }),
        }))
    }

    /// Copying a pointer in C does not consume it. A Rust `&mut` is moved when
    /// it is passed or assigned, so a place that already holds one is
    /// reborrowed and the holder keeps its pointer for the next use.
    /// Record that a mutable pointer local borrows a place, and refuse a
    /// second borrow of the same place.
    ///
    /// Rust allows one live `&mut` per place; C does not count. The two ways a
    /// pointer local comes to hold one are `&x` and a copy of another pointer,
    /// which lowers to `&mut *p`.
    fn track_borrow(&self, init: &Expr) -> Result<(), TranslateError> {
        let inner = unwrap_casts(init);
        if let ExprKind::Unary { op, operand, .. } = &inner.kind {
            if op == "&" {
                if let Some(root) = root_local(operand) {
                    if !self.borrowed.borrow_mut().insert(root.to_string()) {
                        return Err(self.error(format!(
                            "{root} is borrowed as a mutable pointer twice; the M2 ownership model is needed"
                        )));
                    }
                }
                return Ok(());
            }
        }
        if !matches!(
            self.program.types.canonical(inner.ty),
            Some(Type::Pointer { .. })
        ) {
            return Ok(());
        }
        if let ExprKind::Local(name) = &inner.kind {
            let key = format!("*{name}");
            if !self.borrowed.borrow_mut().insert(key) {
                return Err(self.error(format!(
                    "{name} is reborrowed as a mutable pointer twice; the M2 ownership model is needed"
                )));
            }
        }
        Ok(())
    }

    fn reborrow(&self, value: RExpr, ty: TypeId) -> RExpr {
        if self.is_mutable_pointer(ty)
            && matches!(
                value,
                RExpr::Path(_) | RExpr::Field { .. } | RExpr::Index { .. }
            )
        {
            RExpr::Unary {
                op: "&mut",
                expr: Box::new(RExpr::Unary {
                    op: "*",
                    expr: Box::new(value),
                }),
            }
        } else {
            value
        }
    }

    fn int_width(&self, id: TypeId) -> Result<u64, TranslateError> {
        match self.program.types.canonical(id) {
            Some(Type::Int { bits, .. }) => Ok(u64::from(*bits)),
            Some(Type::Char { .. }) => Ok(8),
            Some(Type::Bool) => Ok(1),
            Some(Type::Enum { name }) => {
                let item = self
                    .program
                    .enum_named(name)
                    .ok_or_else(|| self.error(format!("enum {name} is not defined")))?;
                self.int_width(item.underlying)
            }
            _ => Err(self.error("shift operands must be integers")),
        }
    }

    /// Why a pointer parameter was not paired with a length, when it has one:
    /// only the parameters before the first `size_t` form a slice group.
    fn unpaired_length(&self, name: &str) -> Option<String> {
        let function = self.program.function_named(self.function)?;
        let params = &function.signature.params;
        let index = params
            .iter()
            .position(|param| param.name.as_deref() == Some(name))?;
        if let Some(length) = params[index + 1..]
            .iter()
            .position(|param| is_size_t(self.program, param.ty))
        {
            // The pair is adjacent exactly when the next parameter is the length.
            return Some(if length == 0 {
                "a second (pointer, length) pair needs the M2 extent analysis".to_string()
            } else {
                "a length that does not immediately follow its pointer needs the M2 extent analysis"
                    .to_string()
            });
        }
        if params[..index]
            .iter()
            .any(|param| is_size_t(self.program, param.ty))
        {
            return Some("a length before its pointer needs the M2 extent analysis".to_string());
        }
        None
    }

    fn slice_by_pointer(&self, name: &str) -> Option<&SlicePlan> {
        self.slices.iter().find(|plan| plan.pointer == name)
    }

    fn slice_by_length(&self, name: &str) -> Option<&SlicePlan> {
        self.slices.iter().find(|plan| plan.length == name)
    }

    fn error(&self, message: impl Into<String>) -> TranslateError {
        TranslateError::new(self.function, message)
    }
}

/// The C value of a constant after a cast to `bits`-wide `signed`, which is
/// what a cast of a literal folds to.
fn fold_integer_cast(value: i64, bits: u64, signed: bool) -> i64 {
    let bits = bits.min(64) as u32;
    if bits == 0 {
        return value;
    }
    if bits == 64 {
        return value;
    }
    let mask = (1u64 << bits) - 1;
    let raw = (value as u64) & mask;
    if signed && raw >> (bits - 1) == 1 {
        (raw | !mask) as i64
    } else {
        raw as i64
    }
}

fn type_name(program: &Program, id: TypeId) -> Result<String, String> {
    match program.types.get(id) {
        Some(Type::Void) => Ok("()".to_string()),
        Some(Type::Bool) => Ok("bool".to_string()),
        Some(Type::Char { signed }) => Ok(if *signed { "i8" } else { "u8" }.to_string()),
        Some(Type::Int { bits, signed, .. }) => {
            Ok(format!("{}{}", if *signed { 'i' } else { 'u' }, bits))
        }
        Some(Type::Float { bits, .. }) => Ok(format!("f{bits}")),
        Some(Type::Array { elem, len }) => Ok(format!("[{}; {len}]", type_name(program, *elem)?)),
        Some(Type::Record { name }) => Ok(name.clone()),
        Some(Type::Enum { name }) => {
            let item = program
                .enum_named(name)
                .ok_or_else(|| format!("enum {name} is not defined"))?;
            type_name(program, item.underlying)
        }
        Some(Type::Named { name, canonical }) => {
            if name == "size_t" {
                Ok("usize".to_string())
            } else if name == "ssize_t" || name == "ptrdiff_t" {
                Ok("isize".to_string())
            } else {
                type_name(program, *canonical)
            }
        }
        Some(Type::Pointer { .. }) => Err(
            "a pointer in this position (a field, an array element or a return type) needs the M2 ownership model"
                .to_string(),
        ),
        Some(Type::Unknown { spelling }) => Err(format!("unknown type {spelling}")),
        None => Err(format!("missing type {id}")),
    }
}

fn zero_value(program: &Program, id: TypeId) -> Result<RExpr, String> {
    match program.types.canonical(id) {
        Some(Type::Bool) => Ok(RExpr::Bool(false)),
        Some(Type::Char { .. }) | Some(Type::Int { .. }) | Some(Type::Enum { .. }) => {
            Ok(RExpr::int(0))
        }
        Some(Type::Float { .. }) => Ok(RExpr::Float(0.0)),
        Some(Type::Array { elem, len }) => Ok(RExpr::Repeat {
            value: Box::new(zero_value(program, *elem)?),
            len: *len,
        }),
        Some(Type::Record { name }) => {
            let record = program
                .record(name)
                .ok_or_else(|| format!("record {name} is not defined"))?;
            let mut fields = Vec::with_capacity(record.fields.len());
            for field in &record.fields {
                fields.push((field.name.clone(), zero_value(program, field.ty)?));
            }
            Ok(RExpr::StructLit {
                path: name.clone(),
                fields,
            })
        }
        Some(Type::Named { canonical, .. }) => zero_value(program, *canonical),
        other => Err(format!("cannot zero-initialize {other:?}")),
    }
}

fn collect_assigned(block: &Block, names: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_stmt_assignments(stmt, names);
    }
}

fn collect_stmt_assignments(stmt: &Stmt, names: &mut BTreeSet<String>) {
    match &stmt.kind {
        StmtKind::Decl { init, .. } => {
            if let Some(init) = init {
                collect_expr_assignments(init, names);
            }
        }
        StmtKind::Expr(expr) => collect_expr_assignments(expr, names),
        StmtKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_assignments(cond, names);
            collect_assigned(then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_assigned(else_branch, names);
            }
        }
        StmtKind::While { cond, body } => {
            collect_expr_assignments(cond, names);
            collect_assigned(body, names);
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(init) = init {
                collect_stmt_assignments(init, names);
            }
            if let Some(cond) = cond {
                collect_expr_assignments(cond, names);
            }
            if let Some(step) = step {
                collect_expr_assignments(step, names);
            }
            collect_assigned(body, names);
        }
        StmtKind::DoWhile { body, cond } => {
            collect_assigned(body, names);
            collect_expr_assignments(cond, names);
        }
        StmtKind::Switch { scrutinee, cases } => {
            collect_expr_assignments(scrutinee, names);
            for case in cases {
                collect_assigned(&case.body, names);
            }
        }
        StmtKind::Return(Some(value)) => collect_expr_assignments(value, names),
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue | StmtKind::Empty => {}
    }
}

fn collect_expr_assignments(expr: &Expr, names: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Assign { lhs, rhs, .. } => {
            if let Some(name) = root_local(lhs) {
                names.insert(name.to_string());
            }
            collect_expr_assignments(lhs, names);
            collect_expr_assignments(rhs, names);
        }
        ExprKind::Unary { op, operand, .. } => {
            if op == "++" || op == "--" {
                if let Some(name) = root_local(operand) {
                    names.insert(name.to_string());
                }
            }
            collect_expr_assignments(operand, names);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_assignments(lhs, names);
            collect_expr_assignments(rhs, names);
        }
        ExprKind::Index { base, index } => {
            collect_expr_assignments(base, names);
            collect_expr_assignments(index, names);
        }
        ExprKind::Member { base, .. } => collect_expr_assignments(base, names),
        ExprKind::Cond {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_assignments(cond, names);
            collect_expr_assignments(then_branch, names);
            collect_expr_assignments(else_branch, names);
        }
        ExprKind::InitList(elems) => {
            for elem in elems {
                collect_expr_assignments(elem, names);
            }
        }
        ExprKind::Call { args, .. } => {
            for arg in args {
                collect_expr_assignments(arg, names);
            }
        }
        ExprKind::Cast { expr, .. } | ExprKind::Paren(expr) => {
            collect_expr_assignments(expr, names);
        }
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::CharLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::Null
        | ExprKind::Local(_)
        | ExprKind::Global(_)
        | ExprKind::EnumConst { .. }
        | ExprKind::Unsupported(_) => {}
    }
}

/// Locals and parameters whose address is taken as a mutable pointer: the
/// borrow is `&mut`, so the binding has to be `mut` even when nothing assigns
/// it directly.
/// The local at the root of a written place. `*p`, `p.f`, `p[i]` and the plain
/// `p` are all writes through `p`, which is what makes the binding need `mut`.
fn place_root(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Local(name) => Some(name),
        ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } => place_root(inner),
        ExprKind::Unary { op, operand, .. } if op == "*" => place_root(operand),
        ExprKind::Member { base, .. } => place_root(base),
        ExprKind::Index { base, .. } => place_root(base),
        _ => None,
    }
}

fn collect_place_writes(block: &Block, names: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_stmt_place_writes(stmt, names);
    }
}

fn collect_stmt_place_writes(stmt: &Stmt, names: &mut BTreeSet<String>) {
    match &stmt.kind {
        StmtKind::Decl { init, .. } => {
            if let Some(init) = init {
                collect_expr_place_writes(init, names);
            }
        }
        StmtKind::Expr(expr) => collect_expr_place_writes(expr, names),
        StmtKind::Return(value) => {
            if let Some(value) = value {
                collect_expr_place_writes(value, names);
            }
        }
        StmtKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_place_writes(cond, names);
            collect_place_writes(then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_place_writes(else_branch, names);
            }
        }
        StmtKind::While { cond, body } => {
            collect_expr_place_writes(cond, names);
            collect_place_writes(body, names);
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(init) = init {
                collect_stmt_place_writes(init, names);
            }
            if let Some(cond) = cond {
                collect_expr_place_writes(cond, names);
            }
            if let Some(step) = step {
                collect_expr_place_writes(step, names);
            }
            collect_place_writes(body, names);
        }
        StmtKind::DoWhile { body, cond } => {
            collect_place_writes(body, names);
            collect_expr_place_writes(cond, names);
        }
        StmtKind::Switch { scrutinee, cases } => {
            collect_expr_place_writes(scrutinee, names);
            for case in cases {
                collect_place_writes(&case.body, names);
            }
        }
        StmtKind::Break | StmtKind::Continue | StmtKind::Empty => {}
    }
}

fn collect_expr_place_writes(expr: &Expr, names: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Assign { lhs, rhs, .. } => {
            if let Some(name) = place_root(lhs) {
                names.insert(name.to_string());
            }
            collect_expr_place_writes(lhs, names);
            collect_expr_place_writes(rhs, names);
        }
        ExprKind::Unary { op, operand, .. } if op == "++" || op == "--" => {
            if let Some(name) = place_root(operand) {
                names.insert(name.to_string());
            }
            collect_expr_place_writes(operand, names);
        }
        _ => {}
    }
}

/// `sizeof` the pointee, from the target and the record layouts the exporter
/// reported. `None` when the type has no layout the frontend recorded.
fn type_size(program: &Program, id: TypeId) -> Option<u64> {
    match program.types.canonical(id)? {
        Type::Bool | Type::Char { .. } => Some(1),
        Type::Int { bits, .. } => Some(u64::from(*bits) / 8),
        Type::Float { bits, .. } => Some(u64::from(*bits) / 8),
        Type::Pointer { .. } => Some(u64::from(program.target.pointer_bits) / 8),
        Type::Array { elem, len } => Some(type_size(program, *elem)? * len),
        Type::Record { name } => program
            .record(name)
            .map(|record| record.size)
            .filter(|size| *size > 0),
        Type::Enum { name } => {
            let item = program.enum_named(name)?;
            type_size(program, item.underlying)
        }
        Type::Named { canonical, .. } => type_size(program, *canonical),
        Type::Void | Type::Unknown { .. } => None,
    }
}

fn collect_mutable_borrows(program: &Program, block: &Block, names: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_stmt_borrows(program, stmt, names);
    }
}

fn collect_stmt_borrows(program: &Program, stmt: &Stmt, names: &mut BTreeSet<String>) {
    match &stmt.kind {
        StmtKind::Decl { init, .. } => {
            if let Some(init) = init {
                collect_expr_borrows(program, init, names);
            }
        }
        StmtKind::Expr(expr) => collect_expr_borrows(program, expr, names),
        StmtKind::Return(Some(expr)) => collect_expr_borrows(program, expr, names),
        StmtKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_borrows(program, cond, names);
            collect_mutable_borrows(program, then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_mutable_borrows(program, else_branch, names);
            }
        }
        StmtKind::While { cond, body } => {
            collect_expr_borrows(program, cond, names);
            collect_mutable_borrows(program, body, names);
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(init) = init {
                collect_stmt_borrows(program, init, names);
            }
            if let Some(cond) = cond {
                collect_expr_borrows(program, cond, names);
            }
            if let Some(step) = step {
                collect_expr_borrows(program, step, names);
            }
            collect_mutable_borrows(program, body, names);
        }
        StmtKind::DoWhile { body, cond } => {
            collect_mutable_borrows(program, body, names);
            collect_expr_borrows(program, cond, names);
        }
        StmtKind::Switch { scrutinee, cases } => {
            collect_expr_borrows(program, scrutinee, names);
            for case in cases {
                collect_mutable_borrows(program, &case.body, names);
            }
        }
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue | StmtKind::Empty => {}
    }
}

fn collect_expr_borrows(program: &Program, expr: &Expr, names: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Unary { op, operand, .. } => {
            if op == "&"
                && matches!(
                    program.types.canonical(expr.ty),
                    Some(Type::Pointer {
                        is_const: false,
                        ..
                    })
                )
            {
                if let Some(name) = root_local(operand) {
                    names.insert(name.to_string());
                }
            }
            collect_expr_borrows(program, operand, names);
        }
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Assign { lhs, rhs, .. }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_borrows(program, lhs, names);
            collect_expr_borrows(program, rhs, names);
        }
        ExprKind::Member { base, .. } => collect_expr_borrows(program, base, names),
        ExprKind::Cond {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_borrows(program, cond, names);
            collect_expr_borrows(program, then_branch, names);
            collect_expr_borrows(program, else_branch, names);
        }
        ExprKind::InitList(elems) => {
            for elem in elems {
                collect_expr_borrows(program, elem, names);
            }
        }
        ExprKind::Call { callee, args } => {
            // An array argument becomes `&mut arr` or `&mut arr[0]`, so the
            // array's root binding needs `mut` like any other mutable borrow.
            if let Callee::Direct(id) = callee {
                if let Some(function) = program.function(id) {
                    for (index, arg) in args.iter().enumerate() {
                        let Some(param) = function.signature.params.get(index) else {
                            continue;
                        };
                        if !is_mutable_pointer_type(program, param.ty) {
                            continue;
                        }
                        let inner = unwrap_casts(arg);
                        if !matches!(program.types.canonical(inner.ty), Some(Type::Array { .. })) {
                            continue;
                        }
                        if let Some(name) = root_local(inner) {
                            names.insert(name.to_string());
                        }
                    }
                }
            }
            for arg in args {
                collect_expr_borrows(program, arg, names);
            }
        }
        ExprKind::Cast { to, expr, .. } => {
            // An address taken through `*mut` and immediately used as `*const`
            // is not a mutable borrow, even though C spells the decay cast
            // that way. Marking it would make the declaration `mut` and clippy
            // would report `unused_mut`.
            if is_const_pointer_type(program, *to) {
                collect_expr_borrows_const(program, expr, names);
            } else {
                collect_expr_borrows(program, expr, names);
            }
        }
        ExprKind::Paren(expr) => collect_expr_borrows(program, expr, names),
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::CharLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::Null
        | ExprKind::Local(_)
        | ExprKind::Global(_)
        | ExprKind::EnumConst { .. }
        | ExprKind::Unsupported(_) => {}
    }
}

/// Collect borrows under a cast to a const pointer. The immediate address-of
/// is read-only there; the operands it indexes may still take other addresses.
fn collect_expr_borrows_const(program: &Program, expr: &Expr, names: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Unary { op, operand, .. } if op == "&" => {
            collect_expr_borrows(program, operand, names);
        }
        ExprKind::Paren(inner) => collect_expr_borrows_const(program, inner, names),
        ExprKind::Cast { to, expr, .. } if is_const_pointer_type(program, *to) => {
            collect_expr_borrows_const(program, expr, names);
        }
        _ => collect_expr_borrows(program, expr, names),
    }
}

fn is_const_pointer_type(program: &Program, id: TypeId) -> bool {
    matches!(
        program.types.canonical(id),
        Some(Type::Pointer { is_const: true, .. })
    )
}

/// The expression under parentheses and casts, which is where C hides the
/// decay of an array argument.
fn unwrap_casts(expr: &Expr) -> &Expr {
    let mut current = expr;
    while let ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } = &current.kind {
        current = inner;
    }
    current
}

fn is_mutable_pointer_type(program: &Program, id: TypeId) -> bool {
    matches!(
        program.types.canonical(id),
        Some(Type::Pointer {
            is_const: false,
            ..
        })
    )
}

/// The local whose storage an assignment writes through fields and indexes.
/// The place a mutable borrow of `expr` would come from, for the aliasing
/// check at a call: a pointer local, or the object behind `&`.
fn mutable_root(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Local(name) => Some(name.clone()),
        ExprKind::Unary { op, operand, .. } if op == "&" => root_local(operand).map(str::to_string),
        _ => root_local(expr).map(str::to_string),
    }
}

fn root_local(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Local(name) => Some(name),
        ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } => root_local(inner),
        ExprKind::Member { base, .. } => root_local(base),
        ExprKind::Index { base, .. } => root_local(base),
        _ => None,
    }
}

/// Whether `name` is mentioned anywhere in the block.
fn block_mentions(block: &Block, name: &str) -> bool {
    block.stmts.iter().any(|stmt| stmt_mentions(stmt, name))
}

fn stmt_mentions(stmt: &Stmt, name: &str) -> bool {
    match &stmt.kind {
        StmtKind::Decl { init, .. } => init.as_ref().is_some_and(|expr| expr_mentions(expr, name)),
        StmtKind::Expr(expr) => expr_mentions(expr, name),
        StmtKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_mentions(cond, name)
                || block_mentions(then_branch, name)
                || else_branch
                    .as_ref()
                    .is_some_and(|block| block_mentions(block, name))
        }
        StmtKind::While { cond, body } => expr_mentions(cond, name) || block_mentions(body, name),
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            init.as_ref().is_some_and(|stmt| stmt_mentions(stmt, name))
                || cond.as_ref().is_some_and(|expr| expr_mentions(expr, name))
                || step.as_ref().is_some_and(|expr| expr_mentions(expr, name))
                || block_mentions(body, name)
        }
        StmtKind::DoWhile { body, cond } => block_mentions(body, name) || expr_mentions(cond, name),
        StmtKind::Switch { scrutinee, cases } => {
            expr_mentions(scrutinee, name)
                || cases.iter().any(|case| block_mentions(&case.body, name))
        }
        StmtKind::Return(Some(expr)) => expr_mentions(expr, name),
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue | StmtKind::Empty => false,
    }
}

fn expr_mentions(expr: &Expr, name: &str) -> bool {
    match &expr.kind {
        ExprKind::Local(local) => local == name,
        ExprKind::Member { base, .. } => expr_mentions(base, name),
        ExprKind::Cond {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_mentions(cond, name)
                || expr_mentions(then_branch, name)
                || expr_mentions(else_branch, name)
        }
        ExprKind::InitList(items) => items.iter().any(|item| expr_mentions(item, name)),
        ExprKind::Unary { operand, .. } => expr_mentions(operand, name),
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Assign { lhs, rhs, .. } => {
            expr_mentions(lhs, name) || expr_mentions(rhs, name)
        }
        ExprKind::Index { base, index } => expr_mentions(base, name) || expr_mentions(index, name),
        ExprKind::Call { args, .. } => args.iter().any(|arg| expr_mentions(arg, name)),
        ExprKind::Cast { expr, .. } | ExprKind::Paren(expr) => expr_mentions(expr, name),
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::StringLit(_)
        | ExprKind::CharLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::Null
        | ExprKind::Global(_)
        | ExprKind::EnumConst { .. }
        | ExprKind::Unsupported(_) => false,
    }
}

/// The value of an integer literal under any casts or parentheses.
fn int_literal(expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::IntLit(value) => Some(*value),
        ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } => int_literal(inner),
        _ => None,
    }
}

/// Whether control cannot reach the end of this statement.
fn statement_diverges(stmt: &Stmt) -> bool {
    match &stmt.kind {
        StmtKind::Return(_) => true,
        StmtKind::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => block_diverges(then_branch) && block_diverges(else_branch),
        StmtKind::Switch { cases, .. } => {
            cases.iter().any(|case| case.label.is_none())
                && cases
                    .iter()
                    // An empty case that falls through adds a label to the
                    // next arm; it has no body of its own to diverge.
                    .filter(|case| !(case.falls_through && case.body.stmts.is_empty()))
                    .all(|case| block_diverges(&case.body))
        }
        _ => false,
    }
}

fn block_diverges(block: &Block) -> bool {
    match block.stmts.last() {
        Some(stmt) => statement_diverges(stmt),
        None => false,
    }
}

fn block_has_continue(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_continue)
}

/// Whether the block contains a `continue` that targets its own loop, rather
/// than a loop nested inside it.
fn stmt_has_continue(stmt: &Stmt) -> bool {
    match &stmt.kind {
        StmtKind::Continue => true,
        StmtKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            block_has_continue(then_branch) || else_branch.as_ref().is_some_and(block_has_continue)
        }
        StmtKind::Switch { cases, .. } => cases.iter().any(|case| block_has_continue(&case.body)),
        // A continue inside a nested loop belongs to that loop.
        StmtKind::While { .. }
        | StmtKind::For { .. }
        | StmtKind::DoWhile { .. }
        | StmtKind::Decl { .. }
        | StmtKind::Expr(_)
        | StmtKind::Return(_)
        | StmtKind::Break
        | StmtKind::Empty => false,
    }
}

fn is_unit(program: &Program, id: TypeId) -> bool {
    matches!(program.types.canonical(id), Some(Type::Void))
}

fn is_bool(program: &Program, id: TypeId) -> bool {
    matches!(program.types.canonical(id), Some(Type::Bool))
}

fn is_unsigned(program: &Program, id: TypeId) -> bool {
    match program.types.canonical(id) {
        Some(Type::Int { signed: false, .. }) => true,
        Some(Type::Enum { name }) => program
            .enum_named(name)
            .and_then(|item| program.types.canonical(item.underlying))
            .is_some_and(|ty| matches!(ty, Type::Int { signed: false, .. })),
        _ => false,
    }
}

fn same_type(program: &Program, left: TypeId, right: TypeId) -> bool {
    program.types.canonical(left) == program.types.canonical(right)
}
