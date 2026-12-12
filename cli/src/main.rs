//! architecttree-gen: runs ArchitectTree code generators on your machine or
//! in CI (docs/design/code-generators.md 「CLI と CI」).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use architecttree_gen::packs::{self, Local};
use architecttree_gen::remote::Server;
use architecttree_gen::{
    BehaviorRun, Output, describe, run_component, run_template, testing, write_into,
};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    version,
    about = "Run ArchitectTree code generators on your machine or in CI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generates code: with a pack (a folder or .zip with
    /// architecttree-generator.toml and templates/ or generator.wasm), a
    /// .wasm file, or a registered generator (owner/name[@version]).
    Run {
        generator: String,
        /// The generation model as a JSON file, instead of reading it from
        /// the server.
        #[arg(long)]
        model: Option<PathBuf>,
        /// The ArchitectTree server.
        #[arg(
            long,
            env = "ARCHITECTTREE_URL",
            default_value = "https://architecttree.com"
        )]
        server: String,
        /// A personal access token (read) for what is not public.
        #[arg(long, env = "ARCHITECTTREE_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// The project (owner/slug, or owner/slug@branch).
        #[arg(long)]
        project: Option<String>,
        /// The id of the element to generate from.
        #[arg(long)]
        root: Option<String>,
        /// An earlier model version.
        #[arg(long)]
        model_version: Option<i64>,
        /// An option of the generator, name=value (again for more).
        #[arg(long = "option", value_name = "NAME=VALUE")]
        options: Vec<String>,
        /// Write the files into this folder ("once" files only when they
        /// are not there). Without it the files are listed as JSON.
        #[arg(long)]
        into: Option<PathBuf>,
    },
    /// Tries a behavior (a pack folder or .zip with behavior.wasm, a bare
    /// .wasm, or a registered owner/name[@version]) the way a simulation
    /// runs it: init with the options, then one step for each line of
    /// standard input, `{"t": seconds, "inputs": {"received": [...]}}`,
    /// printing what the step sends as one JSON line.
    Step {
        behavior: String,
        /// An option of the behavior, name=value (again for more).
        #[arg(long = "option", value_name = "NAME=VALUE")]
        options: Vec<String>,
        #[arg(
            long,
            env = "ARCHITECTTREE_URL",
            default_value = "https://architecttree.com"
        )]
        server: String,
        #[arg(long, env = "ARCHITECTTREE_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
    /// Prints a component's definition (its describe).
    Describe { component: PathBuf },
    /// Tests a pack folder against the snapshots in its tests/ (each a
    /// folder with model.json, optional options.json, expected/ and
    /// diagnostics.json). For a WASM pack, also checks that describe agrees
    /// with architecttree-generator.toml.
    Test {
        pack: PathBuf,
        /// Write what the generator makes now as the snapshots.
        #[arg(long)]
        update: bool,
    },
    /// Registers a pack (a folder, without its tests/, or a .zip) as a new
    /// version of a generator of OWNER (a user or an organization).
    Publish {
        pack: PathBuf,
        /// The user or organization the generator belongs to.
        #[arg(long)]
        owner: String,
        /// For a new generator: private or public.
        #[arg(long, default_value = "private")]
        visibility: String,
        #[arg(
            long,
            env = "ARCHITECTTREE_URL",
            default_value = "https://architecttree.com"
        )]
        server: String,
        /// A personal access token that may write.
        #[arg(long, env = "ARCHITECTTREE_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("architecttree-gen: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Describe { component } => {
            let bytes =
                std::fs::read(&component).map_err(|e| format!("{}: {e}", component.display()))?;
            println!("{}", describe(&bytes)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Run {
            generator,
            model,
            server,
            token,
            project,
            root,
            model_version,
            options,
            into,
        } => {
            let server = Server::new(&server, token);
            let (local, name, version) = load(&generator, &server, project.as_deref())?;
            let model = match model {
                Some(path) => std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?,
                None => {
                    let project = project.as_deref().ok_or(
                        "Give --project (owner/slug) to read the model from the server, or --model.",
                    )?;
                    server.generation_model(project, root.as_deref(), model_version)?
                }
            };
            let output = match local {
                Local::Template {
                    zip,
                    options: declared,
                } => {
                    let options = packs::option_values(&options, &declared)?;
                    run_template(&zip, &model, &options, &name, &version)?
                }
                Local::Wasm {
                    component,
                    options: declared,
                    ..
                } => {
                    let options = packs::option_values(&options, &declared)?;
                    run_component(&component, &model, &options.to_string())?
                }
                Local::Behavior { .. } => {
                    return Err(format!(
                        "{name} is a behavior, not a generator: try it with \
                         `architecttree-gen step`."
                    ));
                }
            };
            report(&output, into.as_deref())
        }
        Command::Step {
            behavior,
            options,
            server,
            token,
        } => {
            let server = Server::new(&server, token);
            let (local, name, _) = load(&behavior, &server, None)?;
            let (component, declared) = match local {
                Local::Behavior { component, options } => (component, options),
                Local::Wasm {
                    component,
                    manifest: None,
                    ..
                } => (component, Value::Null),
                _ => return Err(format!("{name} is a generator, not a behavior.")),
            };
            let params = packs::option_values(&options, &declared)?;
            let mut run = BehaviorRun::start(&component, &params.to_string())?;
            for line in std::io::stdin().lines() {
                let line = line.map_err(|e| e.to_string())?;
                if line.trim().is_empty() {
                    continue;
                }
                let input: Value =
                    serde_json::from_str(&line).map_err(|e| format!("{line}: {e}"))?;
                let t = input["t"].as_f64().unwrap_or(0.0);
                let inputs = input.get("inputs").cloned().unwrap_or(json!({}));
                println!("{}", run.step(t, &inputs.to_string())?);
            }
            let log = run.log();
            if !log.is_empty() {
                eprint!("{log}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Test { pack, update } => {
            let results = testing::test_pack(&pack, update)?;
            let mut failed = 0;
            for result in &results {
                if result.problems.is_empty() {
                    println!("ok    {}", result.name);
                } else {
                    failed += 1;
                    println!("FAIL  {}", result.name);
                    for problem in &result.problems {
                        println!("      {problem}");
                    }
                }
            }
            if update {
                println!("updated the snapshots of {} test(s)", results.len());
            }
            Ok(if failed == 0 {
                ExitCode::SUCCESS
            } else {
                println!(
                    "{failed} of {} test(s) failed (--update takes the new output)",
                    results.len()
                );
                ExitCode::from(1)
            })
        }
        Command::Publish {
            pack,
            owner,
            visibility,
            server,
            token,
        } => {
            let zip = if pack.is_dir() {
                packs::zip_dir(&pack)?
            } else {
                std::fs::read(&pack).map_err(|e| format!("{}: {e}", pack.display()))?
            };
            let answer = Server::new(&server, token).publish(&owner, &zip, &visibility)?;
            println!(
                "registered {} {}",
                answer["full_name"].as_str().unwrap_or_default(),
                answer["latest"].as_str().unwrap_or_default()
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The generator to run, its name and version (for the template
/// generator's `generator` value).
fn load(
    generator: &str,
    server: &Server,
    project: Option<&str>,
) -> Result<(Local, String, String), String> {
    let path = Path::new(generator);
    if path.exists() {
        let local = packs::load_local(path)?;
        return Ok((local, generator.to_string(), "local".to_string()));
    }
    let (name, version) = match generator.split_once('@') {
        Some((name, version)) => (name, Some(version)),
        None => (generator, None),
    };
    if !name.contains('/') {
        return Err(format!(
            "{generator}: no such file, and not owner/name[@version]."
        ));
    }
    let release = server.release(name, version, project)?;
    let local = if release.kind == "wasm" {
        Local::Wasm {
            component: server.component(&release, project)?,
            options: release.options.clone(),
            manifest: None,
        }
    } else if release.kind == "behavior" {
        Local::Behavior {
            component: server.component(&release, project)?,
            options: release.options.clone(),
        }
    } else {
        packs::from_zip(server.pack(&release, project)?, &release.full_name)?
    };
    Ok((local, release.full_name, release.version))
}

fn report(output: &Output, into: Option<&Path>) -> Result<ExitCode, String> {
    for d in &output.diagnostics {
        let at = d
            .element
            .as_deref()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default();
        eprintln!("{}{at}: {}", d.severity, d.message);
    }
    if !output.log.is_empty() {
        eprint!("{}", output.log);
    }
    if !output.ok() {
        eprintln!("The generator reported errors: nothing was written.");
        return Ok(ExitCode::from(1));
    }
    match into {
        Some(dir) => {
            let written = write_into(output, dir)?;
            for path in &written {
                println!("wrote {path}");
            }
            let kept = output.files.len() - written.len();
            if kept > 0 {
                println!("kept {kept} file(s) of yours (mode once)");
            }
        }
        None => {
            let files: Vec<Value> = output
                .files
                .iter()
                .map(|f| {
                    json!({
                        "path": f.path,
                        "mode": if f.mode == architecttree_gen::Mode::Once { "once" } else { "always" },
                        "content": String::from_utf8_lossy(&f.content),
                    })
                })
                .collect();
            let body = json!({"files": files, "diagnostics": output.diagnostics});
            println!(
                "{}",
                serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
