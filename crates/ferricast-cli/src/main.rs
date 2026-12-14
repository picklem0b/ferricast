//! The `ferricast` command line.
//!
//! The CLI exposes the M3 surface: `init`, `export`, `analyze`, `translate`,
//! `verify`, `gate`, `report`, `version` and `doctor`.
//!
//! `verify` runs the ladder and writes `report.json` and `report.md`; `gate`
//! evaluates a report against a profile and writes `verify/gate.json`. The two
//! are separate so a report can be re-gated under a stricter profile without
//! running anything again.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::{Args, Parser, Subcommand, ValueEnum};
use ferricast_frontend::lower;
use ferricast_ir::Program;
use ferricast_report::gate::Profile;
use ferricast_schema::{Ast, SCHEMA_NAME, SCHEMA_VERSION};
use ferricast_translate::translate;

const EXIT_OK: u8 = 0;
const EXIT_REJECT: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_INPUT: u8 = 3;
const EXIT_TOOLCHAIN: u8 = 4;
const EXIT_DETERMINISM: u8 = 6;
const EXIT_INTERNAL: u8 = 70;

#[derive(Debug, Parser)]
#[command(name = "ferricast", version, about = "Translate C and C++ to Rust")]
struct Cli {
    #[command(flatten)]
    global: Global,

    #[command(subcommand)]
    command: CommandLine,
}

#[derive(Debug, Args)]
struct Global {
    /// Location of ferricast.toml.
    #[arg(long, global = true, default_value = "ferricast.toml")]
    config: PathBuf,
    /// Location of ferricast-contracts.toml.
    #[arg(long, global = true, default_value = "ferricast-contracts.toml")]
    contracts: PathBuf,
    /// compile_commands.json to export.
    #[arg(long, global = true)]
    compdb: Option<PathBuf>,
    /// Output directory.
    #[arg(long, global = true, default_value = "ferricast-out")]
    out: PathBuf,
    /// Parallelism; never changes output.
    #[arg(long, global = true)]
    jobs: Option<usize>,
    /// Master seed.
    #[arg(long, global = true)]
    seed: Option<u64>,
    /// Restrict work to a module (repeatable).
    #[arg(long, global = true)]
    module: Vec<String>,
    /// Gate profile override.
    #[arg(long, global = true)]
    profile: Option<String>,
    /// stdout format.
    #[arg(long, global = true, value_enum, default_value = "human")]
    format: Format,
    /// Suppress progress output.
    #[arg(long, global = true)]
    quiet: bool,
    /// Increase verbosity.
    #[arg(long, short, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    /// Forbid network access; ferricast never uses it.
    #[arg(long, global = true)]
    offline: bool,
    /// Disable the optional AI layer; it is off in M0.
    #[arg(long, global = true)]
    no_ai: bool,
    /// Path to the ferricast-exporter binary.
    #[arg(long, global = true)]
    exporter: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Human,
    Json,
}

impl Global {
    /// `--quiet` suppresses human summaries, never the requested JSON.
    fn reports(&self) -> bool {
        !self.quiet || matches!(self.format, Format::Json)
    }
}

#[derive(Debug, Subcommand)]
enum CommandLine {
    /// Create ferricast.toml and ferricast-contracts.toml templates.
    Init,
    /// Run the exporter and write ferricast-ast/1 files.
    Export,
    /// Lower ferricast-ast/1 to TIR and write the TIR artifacts.
    Analyze,
    /// Translate to Rust and write the generated crate.
    Translate,
    /// Run the verification ladder against a corpus case and write the report.
    Verify {
        /// Case description in ferricast-case/1 JSON.
        #[arg(long)]
        case: PathBuf,
        /// Original C source the case describes.
        #[arg(long)]
        source: PathBuf,
        /// Skip operator mutation testing.
        #[arg(long)]
        no_mutation: bool,
        /// Maximum mutants per case.
        #[arg(long, default_value_t = 24)]
        max_mutants: usize,
        /// Minimum mutation kill rate in percent (roadmap M1 requires 95).
        #[arg(long, default_value_t = 95.0)]
        min_kill_rate: f64,
        /// V3 calls to generate (0 disables fuzzing).
        #[arg(long, default_value_t = 1_000)]
        fuzz_executions: u64,
        /// Skip V1 static hygiene.
        #[arg(long)]
        no_hygiene: bool,
        /// Skip V4 sanitizer and Miri checks.
        #[arg(long)]
        no_sanitizers: bool,
    },
    /// Translate, verify and gate in one step.
    Run {
        /// Case description in ferricast-case/1 JSON.
        #[arg(long)]
        case: PathBuf,
        /// Original C source the case describes.
        #[arg(long)]
        source: PathBuf,
        /// Skip operator mutation testing.
        #[arg(long)]
        no_mutation: bool,
        /// Maximum mutants per case.
        #[arg(long, default_value_t = 24)]
        max_mutants: usize,
        /// Minimum mutation kill rate in percent.
        #[arg(long, default_value_t = 95.0)]
        min_kill_rate: f64,
        /// V3 calls to generate (0 disables fuzzing).
        #[arg(long, default_value_t = 1_000)]
        fuzz_executions: u64,
        /// Skip V1 static hygiene.
        #[arg(long)]
        no_hygiene: bool,
        /// Skip V4 sanitizer and Miri checks.
        #[arg(long)]
        no_sanitizers: bool,
        /// Exit non-zero at or below this verdict.
        #[arg(long, default_value = "REJECT")]
        fail_on: String,
    },
    /// Explain the evidence recorded for one item.
    Explain {
        /// Item id from report.json.
        item: String,
    },
    /// Compare two reports.
    Diff {
        /// Earlier report.json.
        before: PathBuf,
        /// Later report.json.
        after: PathBuf,
    },
    /// Evaluate the safety gate on an existing report.
    Gate,
    /// Re-render report.md and report.sarif from report.json.
    Report,
    /// Print version and schema versions.
    Version,
    /// Check the toolchain and print fixes.
    Doctor,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("ferricast: {}", error.message);
            ExitCode::from(error.code)
        }
    }
}

fn run(cli: Cli) -> Result<u8, CliError> {
    match cli.command {
        CommandLine::Init => init(&cli.global),
        CommandLine::Export => export(&cli.global),
        CommandLine::Analyze => analyze(&cli.global),
        CommandLine::Translate => translate_command(&cli.global),
        CommandLine::Verify {
            case,
            source,
            no_mutation,
            max_mutants,
            min_kill_rate,
            fuzz_executions,
            no_hygiene,
            no_sanitizers,
        } => verify_command(
            &cli.global,
            &case,
            &source,
            !no_mutation,
            max_mutants,
            min_kill_rate,
            fuzz_executions,
            !no_hygiene,
            !no_sanitizers,
        ),
        CommandLine::Run {
            case,
            source,
            no_mutation,
            max_mutants,
            min_kill_rate,
            fuzz_executions,
            no_hygiene,
            no_sanitizers,
            fail_on,
        } => run_command(
            &cli.global,
            &case,
            &source,
            !no_mutation,
            max_mutants,
            min_kill_rate,
            fuzz_executions,
            !no_hygiene,
            !no_sanitizers,
            &fail_on,
        ),
        CommandLine::Explain { item } => explain_command(&cli.global, &item),
        CommandLine::Diff { before, after } => diff_command(&cli.global, &before, &after),
        CommandLine::Gate => gate_command(&cli.global),
        CommandLine::Report => report_command(&cli.global),
        CommandLine::Version => version(&cli.global),
        CommandLine::Doctor => doctor(&cli.global),
    }
}

#[derive(Debug)]
struct CliError {
    code: u8,
    message: String,
}

impl CliError {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn usage(message: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, message)
    }

    fn input(message: impl Into<String>) -> Self {
        Self::new(EXIT_INPUT, message)
    }

    fn toolchain(message: impl Into<String>) -> Self {
        Self::new(EXIT_TOOLCHAIN, message)
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(EXIT_INTERNAL, message)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

fn init(global: &Global) -> Result<u8, CliError> {
    let config_path = &global.config;
    let contracts_path = &global.contracts;
    if config_path.exists() {
        return Err(CliError::usage(format!(
            "{} already exists; remove it first",
            config_path.display()
        )));
    }
    if contracts_path.exists() {
        return Err(CliError::usage(format!(
            "{} already exists; remove it first",
            contracts_path.display()
        )));
    }

    let project = project_name();
    let compdb = detect_compdb();
    let config = format!(
        "\
schema = 1

[project]
name = \"{project}\"
root = \".\"
mode = \"library\"
language_level = \"L0\"
target = \"native\"

[inputs]
compile_commands = \"{compdb}\"

[translation]
max_tier = 0
int_overflow = \"panic\"
ub_policy = \"report\"

[output]
dir = \"{out}\"
rust_edition = \"2021\"
",
        out = global.out.display()
    );
    let contracts = "\
schema = 1

# Contracts record facts the analysis cannot derive.
# Add [[function]] entries as described in docs/guides/cli-and-configuration.md.
";
    std::fs::write(config_path, config).map_err(|error| {
        CliError::input(format!("cannot write {}: {error}", config_path.display()))
    })?;
    std::fs::write(contracts_path, contracts).map_err(|error| {
        CliError::input(format!(
            "cannot write {}: {error}",
            contracts_path.display()
        ))
    })?;

    if global.reports() {
        match global.format {
            Format::Human => {
                println!("created {}", config_path.display());
                println!("created {}", contracts_path.display());
                println!("compile database: {compdb}");
            }
            Format::Json => {
                println!(
                    "{{\"created\":[\"{}\",\"{}\"],\"compile_commands\":\"{}\"}}",
                    config_path.display(),
                    contracts_path.display(),
                    compdb
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn project_name() -> String {
    std::env::current_dir()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .map(|name| {
            let mut name = name
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
                .collect::<String>();
            if name.is_empty() || name.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
                name.insert_str(0, "project_");
            }
            name
        })
        .unwrap_or_else(|| "project".to_string())
}

fn detect_compdb() -> String {
    for candidate in [
        "compile_commands.json",
        "build/compile_commands.json",
        "cmake-build-debug/compile_commands.json",
        "cmake-build-release/compile_commands.json",
    ] {
        if Path::new(candidate).is_file() {
            return candidate.to_string();
        }
    }
    "build/compile_commands.json".to_string()
}

fn export(global: &Global) -> Result<u8, CliError> {
    let compdb = global
        .compdb
        .clone()
        .or_else(|| config_compile_commands(&global.config))
        .unwrap_or_else(|| PathBuf::from("compile_commands.json"));
    if !compdb.is_file() {
        return Err(CliError::input(format!(
            "compile database {} does not exist",
            compdb.display()
        )));
    }
    let exporter = find_exporter(global).ok_or_else(|| {
        CliError::toolchain(
            "ferricast-exporter was not found; build exporter/ or pass --exporter <path>",
        )
    })?;

    let output = Command::new(&exporter)
        .arg("--compdb")
        .arg(&compdb)
        .output()
        .map_err(|error| {
            CliError::toolchain(format!("cannot run {}: {error}", exporter.display()))
        })?;
    if !output.status.success() {
        return Err(CliError::input(format!(
            "ferricast-exporter failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let json = String::from_utf8(output.stdout)
        .map_err(|error| CliError::input(format!("exporter output is not UTF-8: {error}")))?;
    let ast = Ast::from_json(&json)
        .map_err(|error| CliError::input(format!("exporter output is invalid: {error}")))?;

    let ast_dir = global.out.join("ast");
    std::fs::create_dir_all(&ast_dir).map_err(|error| {
        CliError::input(format!("cannot create {}: {error}", ast_dir.display()))
    })?;
    let units = ast.translation_units.len();
    let defines = ast.defines.clone();
    for unit in ast.translation_units {
        let name = stable_name(&unit.file);
        let document = Ast {
            schema: SCHEMA_NAME.to_string(),
            target: ast.target.clone(),
            translation_units: vec![unit],
            defines: defines.clone(),
        };
        let path = ast_dir.join(format!("{name}.tast"));
        let text = document
            .to_json_pretty()
            .map_err(|error| CliError::internal(error.to_string()))?;
        std::fs::write(&path, text).map_err(|error| {
            CliError::input(format!("cannot write {}: {error}", path.display()))
        })?;
    }
    if global.reports() {
        match global.format {
            Format::Human => {
                println!(
                    "exported {units} translation unit(s) to {}",
                    ast_dir.display()
                )
            }
            Format::Json => println!(
                "{{\"units\":{units},\"directory\":\"{}\"}}",
                ast_dir.display()
            ),
        }
    }
    Ok(EXIT_OK)
}

fn find_exporter(global: &Global) -> Option<PathBuf> {
    if let Some(path) = &global.exporter {
        return path.is_file().then_some(path.clone());
    }
    if let Some(path) = std::env::var_os("FERRICAST_EXPORTER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = sibling_exporter() {
        return Some(path);
    }
    which("ferricast-exporter")
}

fn sibling_exporter() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join("ferricast-exporter"),
        dir.join("../ferricast-exporter"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

fn analyze(global: &Global) -> Result<u8, CliError> {
    let (program, files) = load_program(global)?;
    write_tir(global, &program)?;
    let analysis = ferricast_analysis::analyze(&program);
    let findings = analysis.findings.len();
    write_findings(global, &analysis)?;
    let functions = program
        .functions
        .iter()
        .filter(|f| f.body.is_some())
        .count();
    if global.reports() {
        match global.format {
            Format::Human => {
                println!(
                    "analyzed {functions} function(s) from {files} translation unit(s); {findings} finding(s); wrote {}",
                    global.out.join("tir/program.tir").display()
                );
                for finding in &analysis.findings {
                    println!(
                        "  {} {}:{}:{} {}",
                        finding.rule, finding.file, finding.line, finding.column, finding.message
                    );
                }
            }
            Format::Json => println!(
                "{{\"functions\":{functions},\"translation_units\":{files},\"findings\":{findings},\"tir\":\"{}\"}}",
                global.out.join("tir/program.tir").display()
            ),
        }
    }
    Ok(EXIT_OK)
}

fn write_findings(
    global: &Global,
    analysis: &ferricast_analysis::Analysis,
) -> Result<(), CliError> {
    let text = analysis
        .findings_json()
        .map_err(|error| CliError::internal(error.to_string()))?;
    let path = global.out.join("findings.json");
    std::fs::write(&path, text)
        .map_err(|error| CliError::input(format!("cannot write {}: {error}", path.display())))?;
    Ok(())
}

/// The `[features]` section of the generated manifest.
///
/// Every feature atom an item is selected by becomes a Cargo feature. The
/// features the export defined are the default set, because the translated
/// items were compiled under exactly that configuration; the rest are declared
/// so the crate can be built for another one.
fn features_section(program: &ferricast_ir::Program) -> String {
    let features = program.features();
    if features.is_empty() {
        return String::new();
    }
    let defaults = program.default_features();
    let mut section = String::from("[features]\n");
    let listed = defaults
        .iter()
        .map(|feature| format!("\"{feature}\""))
        .collect::<Vec<_>>()
        .join(", ");
    section.push_str(&format!("default = [{listed}]\n"));
    for feature in features {
        section.push_str(&format!("{feature} = []\n"));
    }
    section
}

fn translate_command(global: &Global) -> Result<u8, CliError> {
    let (program, files) = load_program(global)?;
    write_tir(global, &program)?;
    let translation = translate(&program)
        .map_err(|error| CliError::input(format!("translation failed: {error}")))?;

    let crate_dir = global.out.join("rust");
    let src_dir = crate_dir.join("src");
    std::fs::create_dir_all(&src_dir).map_err(|error| {
        CliError::input(format!("cannot create {}: {error}", src_dir.display()))
    })?;
    let package =
        read_project_name(&global.config).unwrap_or_else(|| "ferricast-generated".to_string());
    let mut manifest = format!(
        "\
[package]
name = \"{package}\"
version = \"0.1.0\"
edition = \"2021\"

[lib]
path = \"src/lib.rs\"

[profile.release]
overflow-checks = true

[workspace]\n"
    );
    let features = features_section(&program);
    if !features.is_empty() {
        manifest.push('\n');
        manifest.push_str(&features);
    }
    std::fs::write(crate_dir.join("Cargo.toml"), manifest).map_err(|error| {
        CliError::input(format!(
            "cannot write {}: {error}",
            crate_dir.join("Cargo.toml").display()
        ))
    })?;
    let lib = src_dir.join("lib.rs");
    std::fs::write(&lib, &translation.source)
        .map_err(|error| CliError::input(format!("cannot write {}: {error}", lib.display())))?;

    let functions = program
        .functions
        .iter()
        .filter(|f| f.body.is_some())
        .count();
    if global.reports() {
        match global.format {
            Format::Human => println!(
                "translated {functions} function(s) from {files} translation unit(s) to {}",
                crate_dir.display()
            ),
            Format::Json => println!(
                "{{\"functions\":{functions},\"translation_units\":{files},\"crate\":\"{}\"}}",
                crate_dir.display()
            ),
        }
    }
    Ok(EXIT_OK)
}

#[allow(clippy::too_many_arguments)]
fn verify_command(
    global: &Global,
    case_path: &Path,
    source: &Path,
    mutation: bool,
    max_mutants: usize,
    min_kill_rate: f64,
    fuzz_executions: u64,
    hygiene: bool,
    sanitizers: bool,
) -> Result<u8, CliError> {
    let (program, _) = load_program(global)?;
    let case = ferricast_verify::Case::load(case_path)
        .map_err(|error| CliError::input(error.to_string()))?;
    let crate_dir = global.out.join("rust");
    if !crate_dir.join("src/lib.rs").is_file() {
        return Err(CliError::input(format!(
            "{} has no generated crate; run ferricast translate first",
            crate_dir.display()
        )));
    }
    let mut options = ferricast_verify::Options::new(global.out.join("verify"));
    options.mutation = mutation;
    options.max_mutants = max_mutants;
    options.hygiene = hygiene;
    options.fuzz_executions = fuzz_executions;
    options.sanitizers = sanitizers;
    options.features = program.default_features();
    options.defines = program.defines.clone();
    if let Some(cc) = std::env::var_os("FERRICAST_CC") {
        options.cc = PathBuf::from(cc);
    }
    if let Some(rustc) = std::env::var_os("FERRICAST_RUSTC") {
        options.rustc = PathBuf::from(rustc);
    }
    if let Some(cargo) = std::env::var_os("FERRICAST_CARGO") {
        options.cargo = PathBuf::from(cargo);
    }
    let report = ferricast_verify::verify(&program, &crate_dir, source, &case, &options)
        .map_err(|error| CliError::input(error.to_string()))?;

    let profile_name = global
        .profile
        .clone()
        .or_else(|| config_profile(&global.config))
        .unwrap_or_else(|| "audit".to_string());
    let profile = profile_name.parse::<Profile>().map_err(CliError::usage)?;

    // GATE-005 compares the crate that was compiled with a second, fresh
    // translation from the same TIR. The report itself is rendered after this
    // point and is deterministic by construction.
    let lib = crate_dir.join("src/lib.rs");
    let on_disk = std::fs::read_to_string(&lib)
        .map_err(|error| CliError::input(format!("cannot read {}: {error}", lib.display())))?;
    let fresh = translate(&program)
        .map_err(|error| CliError::input(format!("translation failed: {error}")))?;
    let determinism = ferricast_report::Determinism {
        checked: true,
        output_hash: Some(ferricast_report::hash_bytes(on_disk.as_bytes())),
        runs: 2,
        identical: fresh.source == on_disk,
    };

    let mut toolchains = std::collections::BTreeMap::new();
    if let Some(version) = command_version(&options.rustc, "--version") {
        toolchains.insert("rustc".to_string(), version);
    }
    if let Some(version) = command_version(&options.cc, "--version") {
        toolchains.insert("clang".to_string(), version);
    }

    let rust_file = lib
        .strip_prefix(&global.out)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| lib.display().to_string());
    let report_input = ferricast_orchestrator::ReportInput {
        program: &program,
        case: &case,
        verification: &report,
        crate_dir: &crate_dir,
        source,
        translated: &on_disk,
        rust_file: &rust_file,
        profile,
        tool_version: env!("CARGO_PKG_VERSION"),
        rule_set: ferricast_analysis::RULE_SET,
        toolchains,
        config: Some(&global.config),
        determinism: Some(determinism),
        ub_policy: "report",
        jobs: global.jobs.unwrap_or_else(default_jobs),
        started_at: ferricast_report::now_iso8601(),
    };
    let artifact = ferricast_orchestrator::build_report(&report_input);
    artifact.validate().map_err(|errors| {
        CliError::internal(format!("report validation failed: {}", errors.join("; ")))
    })?;
    let report_dir = global.out.join("report");
    std::fs::create_dir_all(&report_dir).map_err(|error| {
        CliError::input(format!("cannot create {}: {error}", report_dir.display()))
    })?;
    let json_path = report_dir.join("report.json");
    let mut json = serde_json::to_string_pretty(&artifact)
        .map_err(|error| CliError::internal(error.to_string()))?;
    json.push('\n');
    std::fs::write(&json_path, json).map_err(|error| {
        CliError::input(format!("cannot write {}: {error}", json_path.display()))
    })?;
    write_rendered_report(&artifact, &report_dir)?;

    if global.reports() {
        match global.format {
            Format::Human => {
                println!(
                    "verify {}: V0 {}, V2 {}/{}, {} sweep(s)",
                    report.case,
                    if report.compiled { "pass" } else { "fail" },
                    report.calls_passed,
                    report.calls_total,
                    report.sweeps.len()
                );
                println!(
                    "report: {} ({}, profile {})",
                    json_path.display(),
                    artifact.verdict.as_str(),
                    artifact.run.profile
                );
                for sweep in &report.sweeps {
                    println!(
                        "  sweep {} ({} iterations): {}",
                        sweep.function,
                        sweep.iterations,
                        if sweep.passed { "pass" } else { "FAIL" }
                    );
                }
                if let Some(mutations) = &report.mutations {
                    println!(
                        "  mutation: {}/{} killed ({:.1}%), {} compile failures",
                        mutations.killed(),
                        mutations.generated,
                        mutations.kill_rate(),
                        mutations.killed_by_compile
                    );
                    let rungs = mutations
                        .rungs()
                        .iter()
                        .map(|(rung, count)| format!("{rung} {count}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !rungs.is_empty() {
                        println!("    killed by: {rungs}");
                    }
                    if mutations.killed_by_check > 0 {
                        println!(
                            "    {} by a checked panic or timeout",
                            mutations.killed_by_check
                        );
                    }
                }
            }
            Format::Json => {
                let mutations = report
                    .mutations
                    .as_ref()
                    .map(|m| {
                        let rungs = m
                            .rungs()
                            .iter()
                            .map(|(rung, count)| format!("\"{rung}\":{count}"))
                            .collect::<Vec<_>>()
                            .join(",");
                        format!(
                            "{{\"generated\":{},\"killed\":{},\"survived\":{},\"kill_rate\":{:.2},\"by_rung\":{{{rungs}}},\"killed_by_compile\":{},\"killed_by_check\":{}}}",
                            m.generated,
                            m.killed(),
                            m.survived.len(),
                            m.kill_rate(),
                            m.killed_by_compile,
                            m.killed_by_check
                        )
                    })
                    .unwrap_or_else(|| "null".to_string());
                println!(
                    "{{\"case\":\"{}\",\"compiled\":{},\"calls\":[{},{}],\"sweeps\":{},\"mutation\":{mutations},\"passed\":{},\"report\":\"{}\"}}",
                    report.case,
                    report.compiled,
                    report.calls_passed,
                    report.calls_total,
                    report.sweeps.len(),
                    report.passed(),
                    json_path.display()
                );
            }
        }
    }
    for failure in &report.failures {
        eprintln!("ferricast: {failure}");
    }
    if !report.passed() {
        return Ok(EXIT_REJECT);
    }
    if let Some(mutations) = &report.mutations {
        if mutations.kill_rate() < min_kill_rate {
            eprintln!(
                "ferricast: mutation kill rate {:.1}% is below the {:.1}% threshold; {} mutant(s) survived",
                mutations.kill_rate(),
                min_kill_rate,
                mutations.survived.len()
            );
            for survivor in &mutations.survived {
                eprintln!("  survived: {survivor}");
            }
            return Ok(EXIT_REJECT);
        }
    }
    Ok(EXIT_OK)
}

#[allow(clippy::too_many_arguments)]
fn run_command(
    global: &Global,
    case_path: &Path,
    source: &Path,
    mutation: bool,
    max_mutants: usize,
    min_kill_rate: f64,
    fuzz_executions: u64,
    hygiene: bool,
    sanitizers: bool,
    fail_on: &str,
) -> Result<u8, CliError> {
    let threshold = match fail_on.to_ascii_uppercase().as_str() {
        "ACCEPT" => 0,
        "ACCEPT_WITH_NOTES" => 1,
        "REJECT" => 2,
        other => {
            return Err(CliError::usage(format!(
                "unknown --fail-on verdict {other}; expected ACCEPT, ACCEPT_WITH_NOTES or REJECT"
            )))
        }
    };

    // `run` is the one-step workflow, so a compile database given on the same
    // command line exports first. Without one, the AST must already exist, as
    // for `translate`.
    if global.compdb.is_some() {
        let exported = export(global)?;
        if exported != EXIT_OK {
            return Ok(exported);
        }
    }
    let translated = translate_command(global)?;
    if translated != EXIT_OK {
        return Ok(translated);
    }
    let verified = verify_command(
        global,
        case_path,
        source,
        mutation,
        max_mutants,
        min_kill_rate,
        fuzz_executions,
        hygiene,
        sanitizers,
    )?;
    let gated = gate_command(global)?;
    if gated == EXIT_DETERMINISM {
        return Ok(gated);
    }

    let gate_path = global.out.join("verify/gate.json");
    let gate: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&gate_path).map_err(|error| {
            CliError::input(format!("cannot read {}: {error}", gate_path.display()))
        })?)
        .map_err(|error| CliError::input(format!("{}: {error}", gate_path.display())))?;
    let severity = match gate["verdict"].as_str().unwrap_or("REJECT") {
        "ACCEPT" => 0,
        "ACCEPT_WITH_NOTES" => 1,
        _ => 2,
    };
    if verified != EXIT_OK || severity >= threshold {
        return Ok(EXIT_REJECT);
    }
    Ok(EXIT_OK)
}

fn explain_command(global: &Global, id: &str) -> Result<u8, CliError> {
    let path = global.out.join("report/report.json");
    let artifact = load_report(&path)?;
    let Some(item) = artifact.items.iter().find(|item| item.id == id) else {
        let available = artifact
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CliError::input(format!(
            "{} has no item {id}; known items: {available}",
            path.display()
        )));
    };
    let findings: Vec<&ferricast_report::Finding> = artifact
        .findings
        .iter()
        .filter(|finding| finding.function == id)
        .collect();

    match global.format {
        Format::Human => {
            println!("item {}", item.id);
            println!("  source {}:{}", item.source.file, item.source.line);
            if let Some(rust) = &item.rust {
                println!("  generated {}", rust.path);
            }
            println!(
                "  tier {}  evidence {}  verdict {}",
                item.tier,
                item.evidence_class,
                item.verdict.as_str()
            );
            if !item.rules.is_empty() {
                println!("  rules {}", item.rules.join(", "));
            }
            for evidence in &item.evidence {
                let mut detail = format!("{} {}", evidence.rung, evidence.result);
                if let Some(executions) = evidence.executions {
                    detail.push_str(&format!(", {executions} execution(s)"));
                }
                if let Some(seed) = evidence.seed {
                    detail.push_str(&format!(", seed {seed}"));
                }
                println!("  evidence {detail}");
            }
            for assumption in &item.assumptions {
                println!(
                    "  assumption {}{}",
                    assumption.fact,
                    assumption
                        .verified_by
                        .as_ref()
                        .map(|rung| format!(" (verified by {rung})"))
                        .unwrap_or_default()
                );
            }
            for note in &item.notes {
                println!("  note {note}");
            }
            for finding in findings {
                println!(
                    "  finding {} {}:{} {}",
                    finding.rule, finding.file, finding.line, finding.message
                );
            }
        }
        Format::Json => {
            let document = serde_json::json!({ "item": item, "findings": findings });
            println!(
                "{}",
                serde_json::to_string_pretty(&document)
                    .map_err(|error| CliError::internal(error.to_string()))?
            );
        }
    }
    Ok(EXIT_OK)
}

fn diff_command(global: &Global, before: &Path, after: &Path) -> Result<u8, CliError> {
    let before = load_report(before)?;
    let after = load_report(after)?;
    let diff = ferricast_report::diff::compare(&before, &after);
    match global.format {
        Format::Human => print!("{}", diff.to_text()),
        Format::Json => print!(
            "{}",
            diff.to_json()
                .map_err(|error| CliError::internal(error.to_string()))?
        ),
    }
    Ok(EXIT_OK)
}

fn load_report(path: &Path) -> Result<ferricast_report::Report, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| CliError::input(format!("cannot read {}: {error}", path.display())))?;
    let artifact: ferricast_report::Report = serde_json::from_str(&text)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    artifact.validate().map_err(|errors| {
        CliError::input(format!(
            "{} is not a valid ferricast-report/1 document: {}",
            path.display(),
            errors.join("; ")
        ))
    })?;
    Ok(artifact)
}

fn gate_command(global: &Global) -> Result<u8, CliError> {
    let path = global.out.join("report/report.json");
    let text = std::fs::read_to_string(&path).map_err(|error| {
        CliError::input(format!(
            "cannot read {}: {error}; run ferricast verify first",
            path.display()
        ))
    })?;
    let artifact: ferricast_report::Report = serde_json::from_str(&text)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    artifact.validate().map_err(|errors| {
        CliError::input(format!(
            "{} is not a valid ferricast-report/1 document: {}",
            path.display(),
            errors.join("; ")
        ))
    })?;
    let profile_name = global
        .profile
        .clone()
        .or_else(|| config_profile(&global.config))
        .unwrap_or_else(|| "standard".to_string());
    let profile = profile_name.parse::<Profile>().map_err(CliError::usage)?;
    let lib = global.out.join("rust/src/lib.rs");
    let crate_forbids_unsafe = std::fs::read_to_string(&lib)
        .ok()
        .map(|source| source.contains("#![forbid(unsafe_code)]"));
    let gate = ferricast_report::gate::evaluate(&artifact, profile, crate_forbids_unsafe);

    let dir = global.out.join("verify");
    std::fs::create_dir_all(&dir)
        .map_err(|error| CliError::input(format!("cannot create {}: {error}", dir.display())))?;
    let gate_path = dir.join("gate.json");
    let json = gate
        .to_json()
        .map_err(|error| CliError::internal(error.to_string()))?;
    std::fs::write(&gate_path, json).map_err(|error| {
        CliError::input(format!("cannot write {}: {error}", gate_path.display()))
    })?;

    if global.reports() {
        match global.format {
            Format::Human => print!("{}", gate.to_text()),
            Format::Json => {
                let json = gate
                    .to_json()
                    .map_err(|error| CliError::internal(error.to_string()))?;
                print!("{json}");
            }
        }
        println!("gate artifact: {}", gate_path.display());
    }

    if gate.verdict == ferricast_report::Verdict::Reject {
        if gate.failures().any(|rule| rule.id == "GATE-005") {
            return Ok(EXIT_DETERMINISM);
        }
        return Ok(EXIT_REJECT);
    }
    Ok(EXIT_OK)
}

fn report_command(global: &Global) -> Result<u8, CliError> {
    let path = global.out.join("report/report.json");
    let text = std::fs::read_to_string(&path).map_err(|error| {
        CliError::input(format!(
            "cannot read {}: {error}; run ferricast verify first",
            path.display()
        ))
    })?;
    let artifact: ferricast_report::Report = serde_json::from_str(&text)
        .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    artifact.validate().map_err(|errors| {
        CliError::input(format!(
            "{} is not a valid ferricast-report/1 document: {}",
            path.display(),
            errors.join("; ")
        ))
    })?;
    let markdown = write_rendered_report(&artifact, &global.out.join("report"))?;
    if global.reports() {
        match global.format {
            Format::Human => println!("wrote {}", markdown.display()),
            Format::Json => println!("{{\"report\":\"{}\"}}", markdown.display()),
        }
    }
    Ok(EXIT_OK)
}

/// Write `report.md` and `report.sarif`, and fail if the rendered prose
/// claims more than the evidence supports.
fn write_rendered_report(
    artifact: &ferricast_report::Report,
    directory: &Path,
) -> Result<PathBuf, CliError> {
    std::fs::create_dir_all(directory).map_err(|error| {
        CliError::input(format!("cannot create {}: {error}", directory.display()))
    })?;
    let markdown = artifact.to_markdown();
    let violations = ferricast_report::claims::lint(&markdown);
    if !violations.is_empty() {
        let phrases = violations
            .iter()
            .map(|violation| violation.phrase.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CliError::internal(format!(
            "report prose overclaims the evidence: {phrases}"
        )));
    }
    let md_path = directory.join("report.md");
    std::fs::write(&md_path, markdown)
        .map_err(|error| CliError::input(format!("cannot write {}: {error}", md_path.display())))?;
    let sarif_path = directory.join("report.sarif");
    std::fs::write(&sarif_path, artifact.to_sarif()).map_err(|error| {
        CliError::input(format!("cannot write {}: {error}", sarif_path.display()))
    })?;
    Ok(md_path)
}

fn command_version(tool: &Path, arg: &str) -> Option<String> {
    let output = Command::new(tool).arg(arg).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
}

fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|jobs| jobs.get())
        .unwrap_or(1)
}

fn config_profile(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config).ok()?;
    let mut section = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line.trim_matches(['[', ']']).to_string();
            continue;
        }
        if matches!(section.as_str(), "gate" | "verification") {
            if let Some(value) = line.strip_prefix("profile") {
                let value = value.trim().trim_start_matches('=').trim();
                if let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
    }
    None
}

fn load_program(global: &Global) -> Result<(Program, usize), CliError> {
    let ast_dir = global.out.join("ast");
    let mut paths = Vec::new();
    let entries = std::fs::read_dir(&ast_dir).map_err(|error| {
        CliError::input(format!(
            "cannot read {}: {error}; run ferricast export first",
            ast_dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| CliError::input(error.to_string()))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("tast") {
            paths.push(path);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(CliError::input(format!(
            "no ferricast-ast/1 files in {}; run ferricast export first",
            ast_dir.display()
        )));
    }

    let mut target = None;
    let mut units = Vec::new();
    let mut names = BTreeSet::new();
    let mut defines = BTreeSet::new();
    for path in &paths {
        let text = std::fs::read_to_string(path)
            .map_err(|error| CliError::input(format!("cannot read {}: {error}", path.display())))?;
        let ast = Ast::from_json(&text)
            .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
        match &target {
            Some(existing) if existing != &ast.target => {
                return Err(CliError::input(format!(
                    "{} targets a different platform than the first export",
                    path.display()
                )))
            }
            Some(_) => {}
            None => target = Some(ast.target.clone()),
        }
        defines.extend(ast.defines.iter().cloned());
        for unit in ast.translation_units {
            for function in &unit.functions {
                if !names.insert(function.name.clone()) {
                    return Err(CliError::input(format!(
                        "function {} is exported more than once",
                        function.name
                    )));
                }
            }
            units.push(unit);
        }
    }

    let merged = Ast {
        schema: SCHEMA_NAME.to_string(),
        target: target.expect("at least one export"),
        translation_units: units,
        defines: defines.into_iter().collect(),
    };
    merged
        .validate()
        .map_err(|error| CliError::input(format!("merged export is invalid: {error}")))?;
    let units = merged.translation_units.len();
    let program =
        lower(&merged).map_err(|error| CliError::input(format!("lowering failed: {error}")))?;
    program.validate().map_err(|errors| {
        let messages = errors
            .iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        CliError::input(format!("TIR validation failed: {messages}"))
    })?;
    Ok((program, units))
}

fn write_tir(global: &Global, program: &Program) -> Result<(), CliError> {
    let tir_dir = global.out.join("tir");
    std::fs::create_dir_all(&tir_dir).map_err(|error| {
        CliError::input(format!("cannot create {}: {error}", tir_dir.display()))
    })?;
    let path = tir_dir.join("program.tir");
    std::fs::write(&path, program.dump())
        .map_err(|error| CliError::input(format!("cannot write {}: {error}", path.display())))?;
    Ok(())
}

fn version(global: &Global) -> Result<u8, CliError> {
    let name = env!("CARGO_PKG_NAME");
    let version = env!("CARGO_PKG_VERSION");
    match global.format {
        Format::Human => {
            println!("ferricast {version}");
            println!("{SCHEMA_NAME} schema version {SCHEMA_VERSION}");
            println!("{} schema version {}", ferricast_ir::SCHEMA_NAME, ferricast_ir::SCHEMA_VERSION);
            println!("rule set: {}", ferricast_analysis::RULE_SET);
        }
        Format::Json => println!(
            "{{\"name\":\"{name}\",\"version\":\"{version}\",\"schemas\":{{\"ast\":\"{SCHEMA_NAME}/{SCHEMA_VERSION}\",\"tir\":\"{}/{}\"}},\"rules\":\"empty\"}}",
            ferricast_ir::SCHEMA_NAME,
            ferricast_ir::SCHEMA_VERSION
        ),
    }
    Ok(EXIT_OK)
}

fn doctor(global: &Global) -> Result<u8, CliError> {
    let mut rows = Vec::new();
    let clang = which_any(&["clang", "clang-21", "clang-20", "clang-19", "clang-18"]);
    let rustc = which("rustc");
    let cargo = which("cargo");
    let exporter = find_exporter(global);
    let z3 = which("z3");

    rows.push(("clang", clang.clone(), "install Clang 18 or newer"));
    rows.push(("rustc", rustc.clone(), "install Rust stable 1.85 or newer"));
    rows.push(("cargo", cargo.clone(), "install Rust stable 1.85 or newer"));
    rows.push((
        "ferricast-exporter",
        exporter.clone(),
        "build exporter/ and pass --exporter <path>",
    ));
    rows.push((
        "z3",
        z3.clone(),
        "optional at M0; required from M2 for ownership constraints",
    ));

    let required_missing = clang.is_none() || rustc.is_none() || cargo.is_none();
    match global.format {
        Format::Human => {
            for (name, path, fix) in &rows {
                match path {
                    Some(path) => println!("ok      {name} ({})", path.display()),
                    None => println!("missing {name}: {fix}"),
                }
            }
        }
        Format::Json => {
            let items = rows
                .iter()
                .map(|(name, path, fix)| {
                    format!(
                        "{{\"name\":\"{name}\",\"found\":{},\"path\":{},\"fix\":\"{fix}\"}}",
                        path.is_some(),
                        path.as_ref()
                            .map(|path| format!("\"{}\"", path.display()))
                            .unwrap_or_else(|| "null".to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            println!("{{\"tools\":[{items}]}}");
        }
    }
    if required_missing {
        Ok(EXIT_TOOLCHAIN)
    } else {
        Ok(EXIT_OK)
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn which_any(names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(|name| which(name))
}

fn config_compile_commands(config: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(config).ok()?;
    let mut in_inputs = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_inputs = line == "[inputs]";
            continue;
        }
        if in_inputs {
            if let Some(value) = line.strip_prefix("compile_commands") {
                let value = value.trim().trim_start_matches('=').trim();
                if let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    return Some(PathBuf::from(value));
                }
            }
        }
    }
    None
}

fn read_project_name(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config).ok()?;
    let mut in_project = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_project = line == "[project]";
            continue;
        }
        if in_project {
            if let Some(value) = line.strip_prefix("name") {
                let value = value.trim().trim_start_matches('=').trim();
                if let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
    }
    None
}

fn stable_name(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
