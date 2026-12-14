use std::sync::atomic::{AtomicU32, Ordering};

use ferricast_frontend::lower;
use ferricast_schema::Ast;
use ferricast_translate::translate;

fn source(json: &str) -> String {
    let ast = Ast::from_json(json).expect("fixture is a valid ferricast-ast/1 document");
    let program = lower(&ast).expect("fixture lowers to TIR");
    program.validate().expect("lowered TIR is valid");
    translate(&program).expect("fixture translates").source
}

fn compile(source: &str) -> Result<(), String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir();
    let stem = format!("ferricast-translate-{}-{id}", std::process::id());
    let path = dir.join(format!("{stem}.rs"));
    let artifact = dir.join(format!("{stem}.rmeta"));
    std::fs::write(&path, source).expect("write generated Rust");
    let output = std::process::Command::new("rustc")
        .args(["--edition=2021", "--crate-type=lib", "--emit=metadata"])
        .arg("-o")
        .arg(&artifact)
        .arg(&path)
        .output()
        .expect("rustc is available");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&artifact);
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

#[test]
fn add_translates_to_a_checked_function() {
    let generated = source(include_str!("../../../tests/fixtures/ast/add.json"));
    assert_eq!(
        generated,
        "\
#![forbid(unsafe_code)]
#![allow(dead_code, non_camel_case_types, non_snake_case, unused_labels)]

/// ferricast: translated from tests/fixtures/add.c:1
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
"
    );
    compile(&generated).expect("generated Rust compiles");
}

#[test]
fn sum_collapses_the_pointer_and_length_pair() {
    let generated = source(include_str!("../../../tests/fixtures/ast/sum.json"));
    assert_eq!(
        generated,
        "\
#![forbid(unsafe_code)]
#![allow(dead_code, non_camel_case_types, non_snake_case, unused_labels)]

/// ferricast: translated from tests/fixtures/sum.c:3
pub fn sum(a: &[i32]) -> i32 {
    let mut s: i32 = 0;
    let mut i: usize = 0;
    while i < a.len() {
        s += a[i];
        i = i.wrapping_add(1);
    }
    s
}
"
    );
    compile(&generated).expect("generated Rust compiles");
}

#[test]
fn unsigned_arithmetic_wraps_explicitly() {
    let generated = source(include_str!("../../../tests/fixtures/ast/checksum.json"));
    assert!(
        generated.contains("a.wrapping_mul(31).wrapping_add(b)"),
        "{generated}"
    );
    compile(&generated).expect("generated Rust compiles");
}

#[test]
fn mutable_parameters_and_c_comparison_values_compile() {
    let generated = source(include_str!("../../../tests/fixtures/ast/integer.json"));
    assert!(
        generated.contains("pub fn count_down(mut n: i32) -> i32"),
        "{generated}"
    );
    assert!(generated.contains("(x < 3) as i32"), "{generated}");
    assert!(generated.contains("(x > 0 && y > 0) as i32"), "{generated}");
    compile(&generated).expect("generated Rust compiles");
}

#[test]
fn an_anonymous_typedef_record_keeps_its_name() {
    let generated = source(include_str!("../../../tests/fixtures/ast/typedef.json"));
    assert!(generated.contains("pub struct Pair"), "{generated}");
    assert!(
        generated.contains("pub fn sum(p: Pair) -> i32"),
        "{generated}"
    );
    assert!(
        generated.contains("pub fn make(a: i32, b: i32) -> Pair"),
        "{generated}"
    );
    compile(&generated).expect("generated Rust compiles");
}

#[test]
fn a_c_name_that_is_a_rust_keyword_is_refused() {
    let json = include_str!("../../../tests/fixtures/ast/add.json")
        .replace("\"name\":\"add\"", "\"name\":\"use\"");
    let ast = Ast::from_json(&json).expect("fixture is a valid ferricast-ast/1 document");
    let program = lower(&ast).expect("fixture lowers to TIR");
    let error = translate(&program).expect_err("a keyword name is refused");
    assert!(
        error.message.contains(
            "`use` is a Rust keyword, so a C name that collides with one needs the M2 rename pass"
        ),
        "{error:?}"
    );
}

#[test]
fn one_pointer_passed_to_two_mutable_parameters_is_refused() {
    let ast = Ast::from_json(include_str!("../../../tests/fixtures/ast/alias.json"))
        .expect("fixture is a valid ferricast-ast/1 document");
    let program = lower(&ast).expect("fixture lowers to TIR");
    let error = translate(&program).expect_err("an aliased mutable call is refused");
    assert!(
        error.message.contains(
            "p is passed to two mutable parameters, which C allows to alias; the M2 ownership model is needed"
        ),
        "{error:?}"
    );
}

#[test]
fn translation_is_deterministic() {
    let json = include_str!("../../../tests/fixtures/ast/sum.json");
    assert_eq!(source(json), source(json));
}

#[test]
fn a_conditional_item_carries_its_cfg_attribute() {
    use ferricast_ir::{
        AtomKind, ConfigCondition, ExprKind, FnSig, Function, ItemId, Linkage, NodeId, Param,
        Provenance, Span, Stmt, StmtKind, Target, Type,
    };

    let mut program = ferricast_ir::Program::new(Target::lp64("aarch64-unknown-linux-gnu"));
    program.add_file("case.c");
    let int = program.types.intern(Type::int(32, true, "int"));
    let id = ItemId::function("gated");
    let stmt = Stmt {
        id: NodeId::new(id.clone(), 0),
        kind: StmtKind::Return(Some(ferricast_ir::Expr {
            id: NodeId::new(id.clone(), 1),
            ty: int,
            category: ferricast_ir::ValueCategory::PRValue,
            kind: ExprKind::IntLit(7),
            provenance: Provenance::source(Span::new("case.c", 4, 12)),
        })),
        provenance: Provenance::source(Span::new("case.c", 4, 5)),
    };
    program.add_function(Function {
        id: id.clone(),
        name: "gated".to_string(),
        linkage: Linkage::External,
        signature: FnSig {
            params: vec![Param {
                name: Some("value".to_string()),
                ty: int,
            }],
            ret: int,
            variadic: false,
        },
        body: Some(ferricast_ir::Block { stmts: vec![stmt] }),
        provenance: Provenance::source(Span::new("case.c", 3, 5))
            .with_config(ConfigCondition::atom("USE_FAST", AtomKind::Feature)),
    });
    program.set_defines(vec!["USE_FAST".to_string()]);
    program.active_features = vec!["USE_FAST".to_string()];

    let generated = translate(&program).expect("the program translates").source;
    assert!(
        generated.contains("#[cfg(feature = \"use_fast\")]"),
        "{generated}"
    );
    assert!(
        generated.contains("pub fn gated(_value: i32) -> i32"),
        "{generated}"
    );
    compile(&generated).expect("generated Rust compiles");
    assert_eq!(program.default_features(), vec!["use_fast".to_string()]);

    // A platform atom uses the target tables instead of becoming a feature.
    let mut platform = program.clone();
    platform.functions[0].provenance.config =
        ConfigCondition::atom("__linux__", AtomKind::Platform);
    let generated = translate(&platform).expect("the program translates").source;
    assert!(
        generated.contains("#[cfg(target_os = \"linux\")]"),
        "{generated}"
    );

    // A compiler atom has no cfg spelling, so it is refused by name.
    let mut compiler = program.clone();
    compiler.functions[0].provenance.config = ConfigCondition::atom("__GNUC__", AtomKind::Compiler);
    let error = translate(&compiler).expect_err("a compiler atom is refused");
    assert!(error.message.contains("__GNUC__"), "{error:?}");
}
