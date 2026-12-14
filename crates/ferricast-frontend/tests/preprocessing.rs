//! Lowering keeps preprocessor structure: constants become items, include
//! guards disappear, and conditional regions become conditions on the items
//! they selected.

use ferricast_frontend::lower;
use ferricast_ir::{ConfigCondition, ExprKind as TirExprKind};
use ferricast_schema::{
    Ast, ConditionalRegion, Expr, ExprKind, Field, Function, MacroDef, Param, Record, RecordKind,
    Span, Stmt, Target, TranslationUnit, Ty, SCHEMA_NAME,
};

fn span(line: u32) -> Span {
    Span {
        file: "case.c".to_string(),
        line,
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

/// `int <name>(int value) { return value; }` at `line`.
fn identity(name: &str, line: u32) -> Function {
    Function {
        name: name.to_string(),
        linkage: "external".to_string(),
        return_type: int(),
        params: vec![Param {
            name: Some("value".to_string()),
            ty: int(),
        }],
        body: Some(Stmt::Compound {
            stmts: vec![Stmt::Return {
                span: span(line + 1),
                value: Some(Expr {
                    ty: int(),
                    kind: ExprKind::DeclRef {
                        name: "value".to_string(),
                    },
                }),
            }],
        }),
        span: span(line),
    }
}

fn macro_def(name: &str, params: Option<Vec<&str>>, body: &str, line: u32) -> MacroDef {
    MacroDef {
        name: name.to_string(),
        params: params.map(|params| params.into_iter().map(str::to_string).collect()),
        body: body.to_string(),
        span: span(line),
    }
}

fn case(defines: &[&str]) -> Ast {
    Ast {
        schema: SCHEMA_NAME.to_string(),
        target: Target {
            triple: "aarch64-unknown-linux-gnu".to_string(),
            pointer_bits: 64,
            int_bits: 32,
            long_bits: 64,
            long_long_bits: 64,
            char_signed: false,
            endian: "little".to_string(),
        },
        defines: defines.iter().map(|name| name.to_string()).collect(),
        translation_units: vec![TranslationUnit {
            file: "case.c".to_string(),
            functions: vec![identity("plain", 6), identity("gated", 10)],
            records: Vec::new(),
            enums: Vec::new(),
            globals: Vec::new(),
            macros: vec![
                macro_def("CASE_H", None, "", 1),
                macro_def("MAX", None, "100", 4),
                macro_def("SQUARE", Some(vec!["x"]), "( ( x ) * ( x ) )", 5),
            ],
            conditional_regions: vec![
                ConditionalRegion {
                    start_line: 2,
                    end_line: 14,
                    condition: "!defined(CASE_H)".to_string(),
                },
                ConditionalRegion {
                    start_line: 10,
                    end_line: 12,
                    condition: "!defined(CASE_H) && (defined(USE_FAST))".to_string(),
                },
            ],
        }],
    }
}

#[test]
fn object_macros_become_constants_and_function_macros_do_not() {
    let program = lower(&case(&["USE_FAST"])).expect("the case lowers");
    program.validate().expect("lowered TIR is valid");

    assert_eq!(program.globals.len(), 1, "only MAX is a constant");
    let constant = &program.globals[0];
    assert_eq!(constant.name, "MAX");
    assert!(constant.is_const);
    assert_eq!(program.types.render(constant.ty), "i32");
    assert_eq!(
        constant.init.as_ref().map(|init| &init.kind),
        Some(&TirExprKind::IntLit(100))
    );
    assert!(
        program.global_named("SQUARE").is_none(),
        "a function-like macro is not a constant item"
    );
}

#[test]
fn the_include_guard_is_removed_from_every_item() {
    let program = lower(&case(&["USE_FAST"])).expect("the case lowers");

    let plain = program.function_named("plain").expect("plain lowered");
    assert!(
        plain.provenance.config.is_always(),
        "a guard region does not gate an item: {}",
        plain.provenance.config
    );
    assert!(program
        .global_named("MAX")
        .expect("MAX lowered")
        .provenance
        .config
        .is_always());
}

#[test]
fn a_conditional_region_becomes_a_condition_on_the_item() {
    let program = lower(&case(&["USE_FAST"])).expect("the case lowers");
    let gated = program.function_named("gated").expect("gated lowered");

    assert_eq!(gated.provenance.config.render(), "USE_FAST");
    assert_eq!(
        gated.provenance.config.features(),
        vec!["USE_FAST".to_string()]
    );
    assert_eq!(
        gated.provenance.config.atoms()[0].kind,
        ferricast_ir::AtomKind::Feature
    );

    assert_eq!(program.features(), vec!["use_fast".to_string()]);
    assert_eq!(program.defines, vec!["USE_FAST".to_string()]);
    assert_eq!(
        program.default_features(),
        vec!["use_fast".to_string()],
        "a defined feature is on by default"
    );
}

#[test]
fn an_undefined_feature_is_off_by_default() {
    let program = lower(&case(&[])).expect("the case lowers");

    let gated = program.function_named("gated").expect("gated lowered");
    assert_eq!(gated.provenance.config.render(), "USE_FAST");
    assert_eq!(program.features(), vec!["use_fast".to_string()]);
    assert!(
        program.default_features().is_empty(),
        "the export did not define USE_FAST, so the crate must not enable it"
    );
}

#[test]
fn an_unclassified_condition_refuses_the_export() {
    let mut document = case(&[]);
    document.translation_units[0]
        .conditional_regions
        .push(ConditionalRegion {
            start_line: 8,
            end_line: 9,
            condition: "VERSION >= 3".to_string(),
        });

    let error = lower(&document).expect_err("a value atom is refused");
    assert!(
        error.to_string().contains("value atom"),
        "the error names the missing feature: {error}"
    );
    assert!(
        error.to_string().contains("conditional_regions"),
        "the error names the offending region: {error}"
    );
}

#[test]
fn a_macro_constant_does_not_shadow_a_declaration() {
    let mut document = case(&[]);
    document.translation_units[0]
        .globals
        .push(ferricast_schema::Global {
            name: "MAX".to_string(),
            ty: int(),
            init: Some(Expr {
                ty: int(),
                kind: ExprKind::IntLit { value: 1 },
            }),
            is_const: true,
            linkage: "internal".to_string(),
            span: span(3),
        });

    let program = lower(&document).expect("the case lowers");
    let max: Vec<_> = program
        .globals
        .iter()
        .filter(|global| global.name == "MAX")
        .collect();
    assert_eq!(max.len(), 1, "the declaration wins over the macro spelling");
    assert_eq!(
        max[0].init.as_ref().map(|init| init.kind.clone()),
        Some(TirExprKind::IntLit(1))
    );
}

#[test]
fn a_conditional_field_refuses_the_record() {
    let mut document = case(&[]);
    let unit = &mut document.translation_units[0];
    unit.records.push(Record {
        name: "point".to_string(),
        kind: RecordKind::Struct,
        fields: vec![
            Field {
                name: "x".to_string(),
                ty: int(),
                span: span(20),
            },
            Field {
                name: "y".to_string(),
                ty: int(),
                span: span(23),
            },
        ],
        size: 8,
        align: 4,
        span: span(19),
    });
    unit.conditional_regions.push(ConditionalRegion {
        start_line: 22,
        end_line: 24,
        condition: "defined(PADDED)".to_string(),
    });

    let error = lower(&document).expect_err("a field-level condition is refused");
    let message = error.to_string();
    assert!(message.contains("field-level condition"), "{message}");
    assert!(message.contains("point"), "{message}");
    assert!(message.contains('y'), "{message}");
}

#[test]
fn conditions_survive_a_dump_round_trip_in_text() {
    let program = lower(&case(&["USE_FAST"])).expect("the case lowers");
    let dump = program.dump();
    assert!(
        dump.contains("cfg USE_FAST [feature(USE_FAST)]"),
        "the dump keeps the condition and the atom classification:\n{dump}"
    );
    assert!(dump.contains("defines: USE_FAST"), "{dump}");

    let never = ConfigCondition::all(vec![
        ConfigCondition::Always,
        ConfigCondition::atom("A", ferricast_ir::AtomKind::Feature),
    ]);
    assert_eq!(never.render(), "A");
}
