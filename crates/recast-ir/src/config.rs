//! Conditional compilation, as a boolean formula over configuration atoms.
//!
//! C source is a family of programs selected by the preprocessor. TIR keeps the
//! selection instead of preprocessing it away: every item carries the condition
//! under which it exists, and translation turns that condition into `#[cfg]`
//! where Rust can express it (document 05 section 6, document 06 section 13).
//!
//! The formula is deliberately small. Atoms are strings with a classification
//! that says how Rust should spell them; the connectives are `!`, `&&` and
//! `||`. Anything the parser cannot express is refused before it reaches TIR,
//! so translation never has to guess what a condition meant.

/// How a configuration atom maps to Rust (document 05 section 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomKind {
    /// A build option: `USE_FAST`, `HAVE_ZLIB`. Becomes a Cargo feature.
    Feature,
    /// A platform fact: `__linux__`, `__x86_64__`. Becomes `target_os` or
    /// `target_arch`.
    Platform,
    /// A compiler fact: `__GNUC__`, `_MSC_VER`. Fixed to the configured
    /// toolchain, so it cannot be a Rust `cfg` predicate.
    Compiler,
    /// A value compared against a bound: `VERSION >= 3`. Needs `const` items
    /// per configuration.
    Value,
}

impl AtomKind {
    /// A stable spelling used by the dump and by reports.
    pub fn as_str(self) -> &'static str {
        match self {
            AtomKind::Feature => "feature",
            AtomKind::Platform => "platform",
            AtomKind::Compiler => "compiler",
            AtomKind::Value => "value",
        }
    }
}

/// One configuration atom with the classification that decides its Rust form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigAtom {
    pub name: String,
    pub kind: AtomKind,
}

impl ConfigAtom {
    /// An atom of the given kind.
    pub fn new(name: impl Into<String>, kind: AtomKind) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }
}

/// The condition under which an item exists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConfigCondition {
    /// The item exists in every configuration.
    #[default]
    Always,
    /// The item never exists in a configuration anybody builds.
    Never,
    /// A single atom.
    Atom(ConfigAtom),
    /// The negation of a condition.
    Not(Box<ConfigCondition>),
    /// A conjunction.
    All(Vec<ConfigCondition>),
    /// A disjunction.
    Any(Vec<ConfigCondition>),
}

/// The Cargo feature a feature atom becomes: the C name in lower case, which is
/// the spelling document 06 section 13 uses for the generated manifest
/// (`use_fast = []`). Atom names stay in their C spelling everywhere else.
pub fn feature_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// The Rust `cfg` predicate a platform atom maps to (document 05 section 6.3),
/// or `None` when recast has no mapping for it yet.
///
/// The table lives here, next to the atom kinds, so classification and emission
/// cannot disagree about which names are platform facts.
pub fn platform_cfg(name: &str) -> Option<&'static str> {
    Some(match name {
        "__linux__" | "__linux" => "target_os = \"linux\"",
        "__APPLE__" => "target_os = \"macos\"",
        "_WIN32" | "_WIN64" | "__CYGWIN__" => "target_os = \"windows\"",
        "__FreeBSD__" => "target_os = \"freebsd\"",
        "__ANDROID__" => "target_os = \"android\"",
        "__unix__" => "unix",
        "__x86_64__" | "_M_X64" => "target_arch = \"x86_64\"",
        "__i386__" | "_M_IX86" => "target_arch = \"x86\"",
        "__aarch64__" | "_M_ARM64" => "target_arch = \"aarch64\"",
        "__arm__" => "target_arch = \"arm\"",
        "__wasm__" => "target_arch = \"wasm32\"",
        _ => return None,
    })
}

/// Whether a name is a compiler fact. The toolchain is fixed at translation
/// time, so such an atom cannot become a Rust `cfg` predicate.
pub fn is_compiler_atom(name: &str) -> bool {
    matches!(
        name,
        "__GNUC__"
            | "__GNUC_MINOR__"
            | "__GNUC_PATCHLEVEL__"
            | "__clang__"
            | "__clang_major__"
            | "_MSC_VER"
            | "__STDC_VERSION__"
    )
}

impl ConfigCondition {
    /// An atom condition.
    pub fn atom(name: impl Into<String>, kind: AtomKind) -> Self {
        ConfigCondition::Atom(ConfigAtom::new(name, kind))
    }

    /// A conjunction, simplified so an empty or unconditional child disappears.
    pub fn all(conditions: Vec<ConfigCondition>) -> Self {
        let mut kept = Vec::new();
        for condition in conditions {
            match condition {
                ConfigCondition::Always => {}
                ConfigCondition::Never => return ConfigCondition::Never,
                ConfigCondition::All(inner) => kept.extend(inner),
                other => kept.push(other),
            }
        }
        match kept.len() {
            0 => ConfigCondition::Always,
            1 => kept.pop().expect("one element"),
            _ => ConfigCondition::All(kept),
        }
    }

    /// A disjunction, simplified the same way as [`ConfigCondition::all`].
    pub fn any(conditions: Vec<ConfigCondition>) -> Self {
        let mut kept = Vec::new();
        for condition in conditions {
            match condition {
                ConfigCondition::Never => {}
                ConfigCondition::Always => return ConfigCondition::Always,
                ConfigCondition::Any(inner) => kept.extend(inner),
                other => kept.push(other),
            }
        }
        match kept.len() {
            0 => ConfigCondition::Never,
            1 => kept.pop().expect("one element"),
            _ => ConfigCondition::Any(kept),
        }
    }

    /// The negation, with double negation and the constants folded.
    pub fn negate(condition: ConfigCondition) -> Self {
        match condition {
            ConfigCondition::Always => ConfigCondition::Never,
            ConfigCondition::Never => ConfigCondition::Always,
            ConfigCondition::Not(inner) => *inner,
            other => ConfigCondition::Not(Box::new(other)),
        }
    }

    /// Whether the item exists in every configuration.
    pub fn is_always(&self) -> bool {
        matches!(self, ConfigCondition::Always)
    }

    /// Every atom in the formula, in first-visit order.
    pub fn atoms(&self) -> Vec<&ConfigAtom> {
        let mut found = Vec::new();
        self.collect_atoms(&mut found);
        found
    }

    fn collect_atoms<'a>(&'a self, found: &mut Vec<&'a ConfigAtom>) {
        match self {
            ConfigCondition::Always | ConfigCondition::Never => {}
            ConfigCondition::Atom(atom) => {
                if !found.iter().any(|seen| seen.name == atom.name) {
                    found.push(atom);
                }
            }
            ConfigCondition::Not(inner) => inner.collect_atoms(found),
            ConfigCondition::All(inner) | ConfigCondition::Any(inner) => {
                for condition in inner {
                    condition.collect_atoms(found);
                }
            }
        }
    }

    /// The feature atoms of the formula, sorted and deduplicated.
    pub fn features(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .atoms()
            .into_iter()
            .filter(|atom| atom.kind == AtomKind::Feature)
            .map(|atom| atom.name.clone())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The canonical text form, used by the dump.
    ///
    /// `Always` and `Never` render as `true` and `false` so the dump has one
    /// grammar; the dump only prints the condition when it is not `Always`.
    pub fn render(&self) -> String {
        match self {
            ConfigCondition::Always => "true".to_string(),
            ConfigCondition::Never => "false".to_string(),
            ConfigCondition::Atom(atom) => atom.name.clone(),
            ConfigCondition::Not(inner) => format!("!{}", inner.wrapped(3)),
            ConfigCondition::All(inner) => inner
                .iter()
                .map(|condition| condition.wrapped(2))
                .collect::<Vec<_>>()
                .join(" && "),
            ConfigCondition::Any(inner) => inner
                .iter()
                .map(|condition| condition.wrapped(1))
                .collect::<Vec<_>>()
                .join(" || "),
        }
    }

    /// Precedence: `||` = 1, `&&` = 2, everything else binds tighter.
    fn precedence(&self) -> u8 {
        match self {
            ConfigCondition::Any(_) => 1,
            ConfigCondition::All(_) => 2,
            _ => 3,
        }
    }

    fn wrapped(&self, minimum: u8) -> String {
        let text = self.render();
        if self.precedence() < minimum {
            format!("({text})")
        } else {
            text
        }
    }
}

impl std::fmt::Display for ConfigCondition {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.render())
    }
}
