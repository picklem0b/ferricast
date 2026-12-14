//! Driver generation for V2 and property sweeps.
//!
//! Both drivers are produced from the same `Program` and `Case`, so parameter
//! order, record layout and integer widths cannot drift between the two sides.

use std::path::Path;

use ferricast_ir::{Function, Linkage, Program, Type, TypeId};
use serde_json::Value;

use crate::{Call, Case, Error, Sweep};

/// The C and Rust driver pair.
#[derive(Debug, Clone)]
pub struct Drivers {
    pub c: String,
    pub rust: String,
}

/// Build the call drivers for a whole case.
pub fn calls(program: &Program, case: &Case, source: &Path) -> Result<Drivers, Error> {
    let source = absolute(source);
    let mut c_body = String::new();
    let mut r_body = String::new();
    for call in &case.calls {
        call_driver(program, call, &mut c_body, &mut r_body)?;
    }
    let mut c = String::new();
    c.push_str(&format!(
        "#include \"{}\"\n#include <stdio.h>\n\nint main(void) {{\n",
        source.display()
    ));
    c.push_str(&c_body);
    c.push_str("    return 0;\n}\n");

    let mut rust = String::new();
    rust.push_str("fn main() {\n");
    rust.push_str(&r_body);
    rust.push_str("}\n");
    Ok(Drivers { c, rust })
}

/// The driver includes the C source, so the path must not depend on the
/// process working directory.
fn absolute(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn call_driver(
    program: &Program,
    call: &Call,
    c_body: &mut String,
    r_body: &mut String,
) -> Result<(), Error> {
    let function = call_target(program, call)?;
    let arguments = arguments(program, function, &call.args)?;
    let c_call = format!("{}({})", function.name, arguments.c_args.join(", "));
    let r_call = format!(
        "generated::{}({})",
        function.name,
        arguments.r_args.join(", ")
    );
    let ret = function.signature.ret;
    // A typedef of a record returns a record: the canonical type decides how
    // the value is printed, and the spelling named by the typedef is the one
    // the source can compile. Every call runs in its own block, so a pointer
    // argument's place exists before the call and can be printed after it.
    let mut c_lines = arguments.c_setup;
    let mut r_lines = arguments.r_setup;
    let mut c_values = Vec::new();
    let mut r_values = Vec::new();

    match program.types.canonical(ret) {
        Some(Type::Void) => {
            c_lines.push(c_call);
            r_lines.push(r_call);
        }
        Some(Type::Record { .. }) => {
            let mut fields = Vec::new();
            flatten_fields(program, ret, "r", &mut fields)?;
            if fields.is_empty() {
                return Err(Error::Unsupported(
                    "a record with no printable field cannot be compared".to_string(),
                ));
            }
            let spelled = c_type(program, ret);
            c_lines.push(format!("{spelled} r = {c_call}"));
            r_lines.push(format!("let r = {r_call}"));
            for (path, _) in &fields {
                c_values.push(format!("(long long)({path})"));
                r_values.push(format!("{path} as i64"));
            }
        }
        Some(Type::Bool | Type::Char { .. } | Type::Int { .. } | Type::Enum { .. }) => {
            c_lines.push(format!("long long r = (long long)({c_call})"));
            r_lines.push(format!("let r = ({r_call}) as i64"));
            c_values.push("r".to_string());
            r_values.push("r".to_string());
        }
        Some(Type::Float { .. }) => {
            return Err(Error::Unsupported(
                "floating-point differential output is not part of this milestone".to_string(),
            ))
        }
        other => {
            return Err(Error::Unsupported(format!(
                "cannot print a return value of {other:?}"
            )))
        }
    }
    c_values.extend(arguments.c_observed);
    r_values.extend(arguments.r_observed);

    let c_print = if c_values.is_empty() {
        "printf(\"void\\n\");".to_string()
    } else {
        let format = vec!["%lld"; c_values.len()].join(" ");
        format!("printf(\"{format}\\n\", {});", c_values.join(", "))
    };
    let r_print = if r_values.is_empty() {
        "println!(\"void\");".to_string()
    } else {
        let format = vec!["{}"; r_values.len()].join(" ");
        format!("println!(\"{format}\", {});", r_values.join(", "))
    };

    c_body.push_str("    {\n");
    for line in &c_lines {
        c_body.push_str("        ");
        c_body.push_str(line);
        c_body.push_str(";\n");
    }
    c_body.push_str("        ");
    c_body.push_str(&c_print);
    c_body.push_str("\n    }\n");

    r_body.push_str("    {\n");
    for line in &r_lines {
        r_body.push_str("        ");
        r_body.push_str(line);
        r_body.push_str(";\n");
    }
    r_body.push_str("        ");
    r_body.push_str(&r_print);
    r_body.push_str("\n    }\n");
    Ok(())
}

/// The function a call names, which must be a definition the linked crate
/// exports.
fn call_target<'a>(program: &'a Program, call: &Call) -> Result<&'a Function, Error> {
    let function = program
        .function_named(&call.function)
        .ok_or_else(|| Error::Case(format!("call target {} does not exist", call.function)))?;
    if function.linkage != Linkage::External {
        return Err(Error::Unsupported(format!(
            "{} is internal; the differential can only call exported functions",
            call.function
        )));
    }
    Ok(function)
}

/// The body of one Miri test: the same argument setup the V2 driver uses, then
/// the translated call. Miri checks the executed call for undefined behavior;
/// V2 has already compared its value with the C original.
pub(crate) fn rust_test_call(program: &Program, call: &Call) -> Result<Vec<String>, Error> {
    let function = call_target(program, call)?;
    let arguments = arguments(program, function, &call.args)?;
    let mut lines = arguments.r_setup;
    // The Miri target adds the terminating semicolon, so every line it writes
    // is a statement without needing to know which one is the call.
    lines.push(format!(
        "let _ = generated::{}({})",
        function.name,
        arguments.r_args.join(", ")
    ));
    Ok(lines)
}

/// One call's argument lists, plus the places a pointer argument needs.
pub(crate) struct Arguments {
    c_args: Vec<String>,
    r_args: Vec<String>,
    /// Statements that declare the place a pointer argument refers to.
    c_setup: Vec<String>,
    r_setup: Vec<String>,
    /// Expressions printed after the call, for a pointee the callee may write.
    c_observed: Vec<String>,
    r_observed: Vec<String>,
}

/// Build the two sides of one call's argument list. A pointer argument gets a
/// place of its own before the call, so an output parameter can be compared
/// after it.
pub(crate) fn arguments(
    program: &Program,
    function: &Function,
    values: &[Value],
) -> Result<Arguments, Error> {
    let params = &function.signature.params;
    let group = ferricast_ir::slice::slice_group(program, params);
    let mut arguments = Arguments {
        c_args: Vec::new(),
        r_args: Vec::new(),
        c_setup: Vec::new(),
        r_setup: Vec::new(),
        c_observed: Vec::new(),
        r_observed: Vec::new(),
    };
    let mut used = 0;
    let mut slice_len: Option<usize> = None;

    for (index, param) in params.iter().enumerate() {
        if group.as_ref().is_some_and(|group| group.length == index) {
            // The C parameter list keeps the length in its own position, so
            // the derived value goes here, not at the end of the call.
            let len = slice_len.ok_or_else(|| {
                Error::Case(format!(
                    "{} has a length parameter with no slice before it",
                    function.name
                ))
            })?;
            arguments.c_args.push(len.to_string());
            continue;
        }
        let value = values.get(used).ok_or_else(|| {
            Error::Case(format!(
                "{} expects more arguments than the case supplies",
                function.name
            ))
        })?;
        used += 1;
        if group
            .as_ref()
            .is_some_and(|group| group.contains_pointer(index))
        {
            let slice = slice_argument(program, param.ty, value, index, slice_len)?;
            // The call passes one length for every slice: the first slice's.
            // C reads that many elements from each, so a later slice may be
            // longer (the callee sees fewer than it holds) but not shorter.
            if let Some(existing) = slice_len {
                if slice.len < existing {
                    return Err(Error::Case(format!(
                        "{} passes {existing} elements but a later slice holds {}",
                        function.name, slice.len
                    )));
                }
            } else {
                slice_len = Some(slice.len);
            }
            arguments.c_args.push(slice.c_arg);
            arguments.r_args.push(slice.r_arg);
            arguments.c_setup.extend(slice.c_setup);
            arguments.r_setup.extend(slice.r_setup);
            arguments.c_observed.extend(slice.c_observed);
            arguments.r_observed.extend(slice.r_observed);
        } else if matches!(
            program.types.canonical(param.ty),
            Some(Type::Pointer { .. })
        ) {
            let pointer = pointer_argument(program, param.ty, value, index)?;
            arguments.c_args.push(pointer.c_arg);
            arguments.r_args.push(pointer.r_arg);
            arguments.c_setup.push(pointer.c_setup);
            arguments.r_setup.push(pointer.r_setup);
            arguments.c_observed.extend(pointer.c_observed);
            arguments.r_observed.extend(pointer.r_observed);
        } else {
            let (c, rust) = value_argument(program, param.ty, value)?;
            arguments.c_args.push(c);
            arguments.r_args.push(rust);
        }
    }
    if used != values.len() {
        return Err(Error::Case(format!(
            "{} received {used} arguments but the case supplies {}",
            function.name,
            values.len()
        )));
    }
    Ok(arguments)
}

struct PointerArgument {
    c_setup: String,
    r_setup: String,
    c_arg: String,
    r_arg: String,
    c_observed: Vec<String>,
    r_observed: Vec<String>,
}

/// A pointer to one scalar: the case value is the pointee's initial value. A
/// non-const pointer is an output parameter, so its value is printed after the
/// call as well.
fn pointer_argument(
    program: &Program,
    ty: TypeId,
    value: &Value,
    index: usize,
) -> Result<PointerArgument, Error> {
    let Some(Type::Pointer { pointee, is_const }) = program.types.canonical(ty) else {
        return Err(Error::Case("expected a pointer parameter".to_string()));
    };
    let c_type = c_type(program, *pointee);
    let (c_value, r_value) = value_argument(program, *pointee, value)?;
    let name = format!("a{index}");
    let mutable = !*is_const;
    if matches!(program.types.canonical(*pointee), Some(Type::Record { .. })) {
        // A record behind a pointer is a place on both sides, so a write
        // through the pointer reaches a field the driver can print afterwards.
        let mut observed = Vec::new();
        flatten_fields(program, *pointee, &name, &mut observed)?;
        let mut c_observed = Vec::new();
        let mut r_observed = Vec::new();
        for (path, ty) in observed {
            if rust_scalar(program, ty).is_none() {
                return Err(Error::Unsupported(
                    "a record field the driver cannot print is the next M2 step".to_string(),
                ));
            }
            c_observed.push(format!("(long long)({path})"));
            r_observed.push(format!("{path} as i64"));
        }
        return Ok(PointerArgument {
            c_setup: format!("{c_type} {name} = {c_value}"),
            r_setup: format!("let mut {name} = {r_value}"),
            c_arg: format!("&{name}"),
            r_arg: format!("&mut {name}"),
            c_observed: if mutable { c_observed } else { Vec::new() },
            r_observed: if mutable { r_observed } else { Vec::new() },
        });
    }
    let rust_type = rust_scalar(program, *pointee).ok_or_else(|| {
        Error::Unsupported(
            "a pointer whose pointee is not a scalar or a record is the next M2 step".to_string(),
        )
    })?;
    Ok(PointerArgument {
        c_setup: format!("{c_type} {name} = {c_value}"),
        r_setup: if mutable {
            format!("let mut {name}: {rust_type} = {r_value}")
        } else {
            format!("let {name}: {rust_type} = {r_value}")
        },
        c_arg: format!("&{name}"),
        r_arg: if mutable {
            format!("&mut {name}")
        } else {
            format!("&{name}")
        },
        c_observed: if mutable {
            vec![format!("(long long)({name})")]
        } else {
            Vec::new()
        },
        r_observed: if mutable {
            vec![format!("{name} as i64")]
        } else {
            Vec::new()
        },
    })
}

/// The Rust spelling of a scalar the driver can own and print.
fn rust_scalar(program: &Program, id: TypeId) -> Option<String> {
    match program.types.canonical(id) {
        Some(Type::Bool) => Some("bool".to_string()),
        Some(Type::Char { signed }) => Some(if *signed { "i8" } else { "u8" }.to_string()),
        Some(Type::Int { bits, signed, .. }) => {
            Some(format!("{}{}", if *signed { 'i' } else { 'u' }, bits))
        }
        Some(Type::Enum { name }) => program
            .enum_named(name)
            .and_then(|item| rust_scalar(program, item.underlying)),
        _ => None,
    }
}

struct SliceArgument {
    c_setup: Vec<String>,
    r_setup: Vec<String>,
    c_arg: String,
    r_arg: String,
    /// Printed after the call, for a slice the callee may write.
    c_observed: Vec<String>,
    r_observed: Vec<String>,
    len: usize,
}

/// One slice argument. A `const T *` slice can be a compound literal, but a
/// `T *` slice is `&mut [T]` in the generated Rust and has to be a place the
/// driver owns, so it is declared and its elements are printed after the call.
fn slice_argument(
    program: &Program,
    ty: TypeId,
    value: &Value,
    index: usize,
    limit: Option<usize>,
) -> Result<SliceArgument, Error> {
    let Some(Type::Pointer { pointee, is_const }) = program.types.get(ty) else {
        return Err(Error::Case("expected a pointer parameter".to_string()));
    };
    let element = c_element_type(program, *pointee);
    let mut slice = SliceArgument {
        c_setup: Vec::new(),
        r_setup: Vec::new(),
        c_arg: String::new(),
        r_arg: String::new(),
        c_observed: Vec::new(),
        r_observed: Vec::new(),
        len: 0,
    };
    match value {
        Value::String(text) if matches!(program.types.get(*pointee), Some(Type::Char { .. })) => {
            let signed = matches!(
                program.types.get(*pointee),
                Some(Type::Char { signed: true })
            );
            let bytes = text.as_bytes();
            if bytes.is_empty() {
                // A zero-length array is a compiler extension in C; no elements
                // is the null pointer with a count of zero, as for any slice.
                slice.c_arg = format!("({element} *)0");
                if *is_const {
                    slice.r_arg = "&[]".to_string();
                } else {
                    let name = format!("a{index}");
                    let rust_element = rust_scalar(program, *pointee).ok_or_else(|| {
                        Error::Unsupported(
                            "a slice element the driver cannot spell is the next M2 step"
                                .to_string(),
                        )
                    })?;
                    slice
                        .r_setup
                        .push(format!("let mut {name}: [{rust_element}; 0] = []"));
                    slice.r_arg = format!("&mut {name}");
                }
            } else if *is_const {
                // A byte-string literal has type `&[u8; N]`. When the target
                // has a signed `char`, the translated parameter is `&[i8]`, so
                // the elements have to be spelled out instead of relying on
                // the literal's element type.
                slice.r_arg = if signed {
                    format!("&[{}]", byte_elements(bytes, "i8"))
                } else {
                    format!("b\"{}\"", escape_bytes(bytes))
                };
                slice.c_arg = format!("\"{}\"", escape_c(text));
            } else {
                let name = format!("a{index}");
                let c_values = bytes
                    .iter()
                    .map(|byte| u32::from(*byte).to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                slice.c_setup.push(format!(
                    "{element} {name}[{}] = {{{c_values}}}",
                    bytes.len()
                ));
                slice.c_arg = name.clone();
                let rust_element = rust_scalar(program, *pointee).ok_or_else(|| {
                    Error::Unsupported(
                        "a slice element the driver cannot spell is the next M2 step".to_string(),
                    )
                })?;
                let rust_values = if signed {
                    byte_elements(bytes, "i8")
                } else {
                    bytes
                        .iter()
                        .map(|byte| format!("{byte}u8"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                slice.r_setup.push(format!(
                    "let mut {name}: [{rust_element}; {}] = [{rust_values}]",
                    bytes.len()
                ));
                slice.r_arg = format!("&mut {name}");
            }
            if !*is_const {
                observe_elements(index, bytes.len(), &mut slice);
            }
            slice.len = bytes.len();
        }
        Value::Array(items) if items.is_empty() => {
            // C with no elements may pass a null pointer; `&mut []` is not a
            // place, so the Rust side needs an empty array of its own.
            slice.c_arg = format!("({element} *)0");
            if *is_const {
                slice.r_arg = "&[]".to_string();
            } else {
                let name = format!("a{index}");
                let rust_element = rust_scalar(program, *pointee).ok_or_else(|| {
                    Error::Unsupported(
                        "a slice element the driver cannot spell is the next M2 step".to_string(),
                    )
                })?;
                slice
                    .r_setup
                    .push(format!("let mut {name}: [{rust_element}; 0] = []"));
                slice.r_arg = format!("&mut {name}");
            }
        }
        Value::Array(items) => {
            let mut numbers = Vec::with_capacity(items.len());
            for item in items {
                numbers.push(integer(item)?);
            }
            if *is_const {
                let c_values = numbers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let rust_values = numbers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                slice.c_arg = format!("({element}[]){{{c_values}}}");
                slice.r_arg = format!("&[{rust_values}]");
            } else {
                let name = format!("a{index}");
                let c_values = numbers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                slice.c_setup.push(format!(
                    "{element} {name}[{}] = {{{c_values}}}",
                    numbers.len()
                ));
                slice.c_arg = name.clone();
                let rust_element = rust_scalar(program, *pointee).ok_or_else(|| {
                    Error::Unsupported(
                        "a slice element the driver cannot spell is the next M2 step".to_string(),
                    )
                })?;
                let rust_values = numbers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                slice.r_setup.push(format!(
                    "let mut {name}: [{rust_element}; {}] = [{rust_values}]",
                    numbers.len()
                ));
                slice.r_arg = format!("&mut {name}");
            }
            if !*is_const {
                observe_elements(index, numbers.len(), &mut slice);
            }
            slice.len = numbers.len();
        }
        _ => {
            return Err(Error::Case(format!(
                "slice argument must be an array or string, found {value}"
            )))
        }
    }
    // A later slice may hold more elements than the call's length; the
    // callee still sees exactly the length, as C's count says.
    if let Some(limit) = limit.filter(|limit| *limit < slice.len) {
        let borrow = if slice.r_arg.starts_with("&mut ") {
            "&mut "
        } else {
            "&"
        };
        let place = slice
            .r_arg
            .strip_prefix("&mut ")
            .or_else(|| slice.r_arg.strip_prefix('&'))
            .unwrap_or(&slice.r_arg)
            .to_string();
        slice.r_arg = format!("{borrow}{place}[..{limit}]");
    }
    Ok(slice)
}

/// `a{index}[0]`, `a{index}[1]`, ... for a slice the callee may write.
fn observe_elements(index: usize, len: usize, slice: &mut SliceArgument) {
    for element in 0..len {
        slice
            .c_observed
            .push(format!("(long long)(a{index}[{element}])"));
        slice.r_observed.push(format!("a{index}[{element}] as i64"));
    }
}

/// `97i8, 98i8, ...` for a byte array with explicit element types.
fn byte_elements(bytes: &[u8], suffix: &str) -> String {
    bytes
        .iter()
        .map(|byte| format!("{}{suffix}", *byte as i8))
        .collect::<Vec<_>>()
        .join(", ")
}

fn value_argument(program: &Program, ty: TypeId, value: &Value) -> Result<(String, String), Error> {
    // The type as the source spells it: a typedef name for an alias, a
    // `struct`/`enum` tag otherwise. The driver includes the source, so both
    // are in scope.
    let spelled = c_type(program, ty);
    match program.types.canonical(ty) {
        Some(Type::Bool) => {
            let flag = value
                .as_bool()
                .ok_or_else(|| Error::Case(format!("expected a boolean, found {value}")))?;
            Ok((
                if flag { "1" } else { "0" }.to_string(),
                if flag { "true" } else { "false" }.to_string(),
            ))
        }
        Some(Type::Char { .. } | Type::Int { .. } | Type::Enum { .. }) => {
            let number = integer(value)?;
            Ok((number.to_string(), number.to_string()))
        }
        Some(Type::Record { name }) => {
            let object = value.as_object().ok_or_else(|| {
                Error::Case(format!("expected an object for {name}, found {value}"))
            })?;
            let record = program
                .record(name)
                .ok_or_else(|| Error::Case(format!("record {name} is not defined")))?;
            let mut c_fields = Vec::new();
            let mut r_fields = Vec::new();
            for field in &record.fields {
                let field_value = object.get(&field.name).ok_or_else(|| {
                    Error::Case(format!("record {name} is missing field {}", field.name))
                })?;
                let (c, rust) = value_argument(program, field.ty, field_value)?;
                c_fields.push(c);
                r_fields.push(format!("{}: {rust}", field.name));
            }
            Ok((
                format!("({spelled}){{{}}}", c_fields.join(", ")),
                format!("generated::{name} {{ {} }}", r_fields.join(", ")),
            ))
        }
        Some(Type::Array { elem, len }) => {
            let items = value
                .as_array()
                .ok_or_else(|| Error::Case(format!("expected an array, found {value}")))?;
            let expected = usize::try_from(*len).unwrap_or(usize::MAX);
            if items.len() != expected {
                return Err(Error::Case(format!(
                    "expected {expected} element(s), found {}",
                    items.len()
                )));
            }
            let mut c_values = Vec::with_capacity(items.len());
            let mut r_values = Vec::with_capacity(items.len());
            for item in items {
                let (c, rust) = value_argument(program, *elem, item)?;
                c_values.push(c);
                r_values.push(rust);
            }
            // An array member takes a braced initializer, not a compound
            // literal: `(struct w){{1, 2, 3}, 4}`. M1 has no array parameter
            // that would need the expression form.
            Ok((
                format!("{{{}}}", c_values.join(", ")),
                format!("[{}]", r_values.join(", ")),
            ))
        }
        Some(Type::Named { canonical, .. }) => value_argument(program, *canonical, value),
        other => Err(Error::Unsupported(format!(
            "cannot pass a value of type {other:?}"
        ))),
    }
}

fn flatten_fields(
    program: &Program,
    ty: TypeId,
    prefix: &str,
    out: &mut Vec<(String, TypeId)>,
) -> Result<(), Error> {
    match program.types.canonical(ty) {
        Some(Type::Record { name }) => {
            let record = program
                .record(name)
                .ok_or_else(|| Error::Case(format!("record {name} is not defined")))?;
            for field in &record.fields {
                flatten_fields(program, field.ty, &format!("{prefix}.{}", field.name), out)?;
            }
            Ok(())
        }
        Some(Type::Named { canonical, .. }) => flatten_fields(program, *canonical, prefix, out),
        Some(_) => {
            out.push((prefix.to_string(), ty));
            Ok(())
        }
        None => Err(Error::Case(format!("missing type {ty}"))),
    }
}

fn integer(value: &Value) -> Result<i64, Error> {
    value
        .as_i64()
        .ok_or_else(|| Error::Case(format!("expected an integer, found {value}")))
}

fn c_element_type(program: &Program, id: TypeId) -> String {
    match program.types.canonical(id) {
        Some(Type::Char { .. }) => "char".to_string(),
        Some(Type::Bool) => "_Bool".to_string(),
        // Use the source spelling (`int`, `unsigned int`, ...) so the driver
        // needs no `stdint.h` include of its own.
        Some(Type::Int { .. }) | Some(Type::Named { .. }) => c_type(program, id),
        _ => c_type(program, id),
    }
}

fn c_type(program: &Program, id: TypeId) -> String {
    match program.types.get(id) {
        Some(Type::Void) => "void".to_string(),
        Some(Type::Bool) => "_Bool".to_string(),
        Some(Type::Char { .. }) => "char".to_string(),
        Some(Type::Int { spelling, .. }) => spelling.clone(),
        Some(Type::Float { spelling, .. }) => spelling.clone(),
        Some(Type::Record { name }) => format!("struct {name}"),
        Some(Type::Enum { name }) => format!("enum {name}"),
        // A typedef name is the spelling the source uses, and the driver
        // includes the source, so `size_t`, `uint` and a record typedef are
        // all in scope. A tag needs its keyword: `struct Point`.
        Some(Type::Named { name, .. }) => name.clone(),
        Some(Type::Array { elem, len }) => format!("{}[{len}]", c_type(program, *elem)),
        _ => "long".to_string(),
    }
}

fn escape_c(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(*byte as char),
            other => out.push_str(&format!("\\x{other:02x}")),
        }
    }
    out
}

/// Build the property-sweep drivers for one function.
pub fn sweep(program: &Program, sweep: &Sweep, source: &Path) -> Result<Drivers, Error> {
    let function = program
        .function_named(&sweep.function)
        .ok_or_else(|| Error::Case(format!("sweep target {} does not exist", sweep.function)))?;
    let mut params = Vec::new();
    for param in &function.signature.params {
        let (bits, signed) = integer_shape(program, param.ty).ok_or_else(|| {
            Error::Unsupported(format!(
                "sweep parameters must be integers; {} is not",
                function.name
            ))
        })?;
        let name = param
            .name
            .clone()
            .ok_or_else(|| Error::Case("sweep parameter has no name".to_string()))?;
        params.push((name, bits, signed));
    }
    let (ret_bits, ret_signed) =
        integer_shape(program, function.signature.ret).ok_or_else(|| {
            Error::Unsupported(format!(
                "sweep return value must be an integer; {} is not",
                function.name
            ))
        })?;
    let _ = (ret_bits, ret_signed);

    let iterations = sweep.iterations;
    let seed = crate::SWEEP_SEED;

    let mut c = String::new();
    c.push_str("#include <stdint.h>\n#include <stdio.h>\n");
    // Including the implementation keeps static helpers visible too.
    c.push_str(&format!("#include \"{}\"\n", absolute(source).display()));
    c.push_str(&format!(
        "\nstatic uint64_t next(uint64_t *state) {{\n    *state = *state * 6364136223846793005ULL + 1442695040888963407ULL;\n    return *state;\n}}\n\nint main(void) {{\n    uint64_t state = {seed}ULL;\n    uint64_t hash = 1469598103934665603ULL;\n    for (uint64_t i = 0; i < {iterations}ULL; i++) {{\n"
    ));
    for (name, bits, signed) in &params {
        let c_type = if *signed {
            format!("int{bits}_t")
        } else {
            format!("uint{bits}_t")
        };
        if *signed {
            // Keep signed operands small enough that `a + b` and `a * b`
            // stay inside the type: the sweep must not exercise C UB.
            let half = if *bits >= 10 {
                512u64
            } else {
                1u64 << (*bits - 2)
            };
            let mask = half * 2 - 1;
            c.push_str(&format!(
                "        {c_type} {name} = ({c_type})(((next(&state) >> 32) & {mask}ULL) - {half});\n"
            ));
        } else {
            c.push_str(&format!(
                "        {c_type} {name} = ({c_type})(next(&state) >> 32);\n"
            ));
        }
    }
    let names = params
        .iter()
        .map(|(name, _, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    c.push_str(&format!(
        "        long long result = (long long)({}({names}));\n        hash = hash * 1099511628211ULL + (uint64_t)result;\n    }}\n    printf(\"%llu\\n\", (unsigned long long)hash);\n    return 0;\n}}\n",
        function.name
    ));

    let mut rust = String::new();
    rust.push_str("fn main() {\n");
    rust.push_str(&format!("    let mut state: u64 = {seed}u64;\n"));
    rust.push_str("    let mut hash: u64 = 1469598103934665603u64;\n");
    rust.push_str(&format!("    for _ in 0..{iterations} {{\n"));
    for (name, bits, signed) in &params {
        // Each parameter advances the generator once, matching `next(&state)`.
        rust.push_str(
            "        state = state\n            .wrapping_mul(6364136223846793005)\n            .wrapping_add(1442695040888963407);\n",
        );
        if *signed {
            let half = if *bits >= 10 {
                512i64
            } else {
                1i64 << (*bits - 2)
            };
            let mask = (half * 2 - 1) as u64;
            rust.push_str(&format!(
                "        let {name}: i{bits} = (((state >> 32) & {mask}) as i64 - {half}) as i{bits};\n"
            ));
        } else {
            rust.push_str(&format!(
                "        let {name}: u{bits} = (state >> 32) as u{bits};\n"
            ));
        }
    }
    rust.push_str(&format!(
        "        let result = generated::{}({names}) as i64;\n        hash = hash.wrapping_mul(1099511628211).wrapping_add(result as u64);\n    }}\n    println!(\"{{}}\", hash);\n}}\n",
        function.name
    ));

    Ok(Drivers { c, rust })
}

fn integer_shape(program: &Program, id: TypeId) -> Option<(u16, bool)> {
    match program.types.canonical(id) {
        Some(Type::Int { bits, signed, .. }) => Some((u16::from(*bits), *signed)),
        Some(Type::Char { signed }) => Some((8, *signed)),
        // `uint1_t` does not exist; sweeps cover integer parameters only.
        Some(Type::Bool) => None,
        Some(Type::Enum { name }) => program
            .enum_named(name)
            .and_then(|item| integer_shape(program, item.underlying)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferricast_ir::Target;

    fn pointer_to_char(program: &mut Program, signed: bool) -> TypeId {
        let character = program.types.intern(Type::Char { signed });
        program.types.intern(Type::Pointer {
            pointee: character,
            is_const: true,
        })
    }

    #[test]
    fn array_arguments_are_built_from_their_elements() {
        let mut program = Program::new(Target::lp64("x86_64-unknown-linux-gnu"));
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
            spelling: "int".to_string(),
        });
        let array = program.types.intern(Type::Array { elem: int, len: 3 });
        let (c, rust) =
            value_argument(&program, array, &serde_json::json!([1, 2, 3])).expect("array argument");
        assert_eq!(c, "{1, 2, 3}");
        assert_eq!(rust, "[1, 2, 3]");
        let wrong = value_argument(&program, array, &serde_json::json!([1, 2]));
        assert!(wrong.is_err(), "an argument must match the declared length");
    }

    #[test]
    fn string_arguments_follow_the_target_char_signedness() {
        let mut program = Program::new(Target::lp64("x86_64-unknown-linux-gnu"));

        let unsigned = pointer_to_char(&mut program, false);
        let slice = slice_argument(
            &program,
            unsigned,
            &Value::String("hi".to_string()),
            0,
            None,
        )
        .expect("unsigned string argument");
        assert_eq!(slice.c_arg, "\"hi\"");
        assert_eq!(slice.r_arg, "b\"hi\"");
        assert_eq!(slice.len, 2);
        assert!(slice.c_setup.is_empty(), "a const slice needs no place");

        let signed = pointer_to_char(&mut program, true);
        let slice = slice_argument(&program, signed, &Value::String("hi".to_string()), 0, None)
            .expect("signed string argument");
        assert_eq!(slice.r_arg, "&[104i8, 105i8]");
        assert_eq!(slice.len, 2);
    }

    #[test]
    fn a_mutable_slice_argument_gets_a_place_and_is_observed() {
        let mut program = Program::new(Target::lp64("x86_64-unknown-linux-gnu"));
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
            spelling: "int".to_string(),
        });
        let mutable = program.types.intern(Type::Pointer {
            pointee: int,
            is_const: false,
        });
        let slice = slice_argument(&program, mutable, &serde_json::json!([1, 2]), 3, None)
            .expect("mutable slice argument");
        assert_eq!(slice.c_setup, vec!["int a3[2] = {1, 2}".to_string()]);
        assert_eq!(slice.c_arg, "a3");
        assert_eq!(
            slice.r_setup,
            vec!["let mut a3: [i32; 2] = [1, 2]".to_string()]
        );
        assert_eq!(slice.r_arg, "&mut a3");
        assert_eq!(
            slice.c_observed,
            vec![
                "(long long)(a3[0])".to_string(),
                "(long long)(a3[1])".to_string()
            ]
        );
        assert_eq!(slice.r_observed, vec!["a3[0] as i64", "a3[1] as i64"]);
    }

    #[test]
    fn a_slice_longer_than_the_call_is_narrowed() {
        let mut program = Program::new(Target::lp64("x86_64-unknown-linux-gnu"));
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
            spelling: "int".to_string(),
        });
        let shared = program.types.intern(Type::Pointer {
            pointee: int,
            is_const: true,
        });
        let slice = slice_argument(
            &program,
            shared,
            &serde_json::json!([1, 2, 3, 4]),
            0,
            Some(2),
        )
        .expect("a longer slice");
        // The C call passes two elements; the array still holds four.
        assert_eq!(slice.c_arg, "(int[]){1, 2, 3, 4}");
        assert_eq!(slice.r_arg, "&[1, 2, 3, 4][..2]");
        assert_eq!(slice.len, 4);
    }
}
