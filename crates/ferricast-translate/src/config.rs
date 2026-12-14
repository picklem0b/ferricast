//! Turning a TIR configuration condition into a Rust `cfg` predicate.
//!
//! The mapping is the one document 05 section 6.3 fixes: feature atoms become
//! Cargo features, platform atoms become `target_os`/`target_arch` predicates,
//! and compiler and value atoms are refused by name because Rust has no
//! predicate for them.

use ferricast_ir::{feature_name, platform_cfg, AtomKind, ConfigCondition};

/// The `cfg` predicate an item exists under, or `None` when it exists in every
/// configuration. A condition Rust cannot express is an error naming the atom.
pub fn cfg_expression(condition: &ConfigCondition) -> Result<Option<String>, String> {
    match condition {
        ConfigCondition::Always => Ok(None),
        ConfigCondition::Never => Err(
            "the item is inside a conditional region that never holds; the C build could not \
             have compiled it"
                .to_string(),
        ),
        ConfigCondition::Atom(atom) => match atom.kind {
            AtomKind::Feature => Ok(Some(format!("feature = \"{}\"", feature_name(&atom.name)))),
            AtomKind::Platform => platform_cfg(&atom.name).map_or_else(
                || {
                    Err(format!(
                        "`{}` is a platform atom ferricast has no `cfg` mapping for yet",
                        atom.name
                    ))
                },
                |predicate| Ok(Some(predicate.to_string())),
            ),
            AtomKind::Compiler => Err(format!(
                "`{}` is a compiler atom; the toolchain is fixed at translation time, so it \
                 cannot become a `cfg` predicate",
                atom.name
            )),
            AtomKind::Value => Err(format!(
                "`{}` is a value atom; a value atom needs a `const` item per configuration, \
                 which M4 does not emit yet",
                atom.name
            )),
        },
        ConfigCondition::Not(inner) => match cfg_expression(inner)? {
            Some(predicate) => Ok(Some(format!("not({predicate})"))),
            None => Err(
                "the item is inside a conditional region that never holds; the C build could \
                 not have compiled it"
                    .to_string(),
            ),
        },
        ConfigCondition::All(terms) => {
            let mut predicates = Vec::with_capacity(terms.len());
            for term in terms {
                // A term with no predicate holds in every configuration, so it
                // is no constraint on the conjunction rather than a reason to
                // drop the other conjuncts' predicates.
                if let Some(predicate) = cfg_expression(term)? {
                    predicates.push(predicate);
                }
            }
            match predicates.len() {
                0 => Ok(None),
                1 => Ok(predicates.pop()),
                _ => Ok(Some(format!("all({})", predicates.join(", ")))),
            }
        }
        ConfigCondition::Any(terms) => {
            let mut predicates = Vec::with_capacity(terms.len());
            for term in terms {
                // One unconditional branch makes the disjunction true in every
                // configuration, so the item needs no attribute at all.
                match cfg_expression(term)? {
                    Some(predicate) => predicates.push(predicate),
                    None => return Ok(None),
                }
            }
            match predicates.len() {
                0 => Err("an empty disjunction has no `cfg` spelling".to_string()),
                1 => Ok(predicates.pop()),
                _ => Ok(Some(format!("any({})", predicates.join(", ")))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cfg_expression;
    use ferricast_ir::{AtomKind, ConfigCondition};

    fn feature(name: &str) -> ConfigCondition {
        ConfigCondition::atom(name, AtomKind::Feature)
    }

    #[test]
    fn an_unconditional_item_has_no_attribute() {
        assert_eq!(cfg_expression(&ConfigCondition::Always), Ok(None));
    }

    #[test]
    fn features_become_cargo_features() {
        assert_eq!(
            cfg_expression(&feature("USE_FAST")),
            Ok(Some("feature = \"use_fast\"".to_string()))
        );
        assert_eq!(
            cfg_expression(&ConfigCondition::negate(feature("DEBUG"))),
            Ok(Some("not(feature = \"debug\")".to_string()))
        );
    }

    #[test]
    fn conjunctions_become_all_and_literals_fold() {
        let condition =
            ConfigCondition::all(vec![feature("A"), ConfigCondition::Always, feature("B")]);
        assert_eq!(
            cfg_expression(&condition),
            Ok(Some("all(feature = \"a\", feature = \"b\")".to_string()))
        );
    }

    #[test]
    fn platform_atoms_use_the_target_tables() {
        assert_eq!(
            cfg_expression(&ConfigCondition::atom("__linux__", AtomKind::Platform)),
            Ok(Some("target_os = \"linux\"".to_string()))
        );
        assert!(cfg_expression(&ConfigCondition::atom("__plan9__", AtomKind::Platform)).is_err());
    }

    #[test]
    fn an_unconditional_terms_is_no_constraint() {
        let conjunction = ConfigCondition::All(vec![
            ConfigCondition::Always,
            feature("A"),
            ConfigCondition::Always,
        ]);
        assert_eq!(
            cfg_expression(&conjunction),
            Ok(Some("feature = \"a\"".to_string())),
            "`always && A` is `A`"
        );

        let disjunction = ConfigCondition::Any(vec![feature("A"), ConfigCondition::Always]);
        assert_eq!(
            cfg_expression(&disjunction),
            Ok(None),
            "`A || always` holds everywhere"
        );
    }

    #[test]
    fn compiler_atoms_are_refused_by_name() {
        let error = cfg_expression(&ConfigCondition::atom("__GNUC__", AtomKind::Compiler))
            .expect_err("compiler atoms have no cfg spelling");
        assert!(error.contains("__GNUC__"), "{error}");
    }
}
