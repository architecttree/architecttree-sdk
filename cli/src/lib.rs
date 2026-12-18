//! architecttree-gen: runs ArchitectTree code generators on your machine or
//! in CI (docs/design/code-generators.md 「CLI と CI」). A WASM generator
//! runs in wasmtime with the same sandbox as in the browser: a minimal WASI
//! (no files, no network, no environment), 30 seconds, 1 GB of memory.

use std::path::{Component, Path};
use std::time::Duration;

use wasmtime::component::{Component as WasmComponent, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

mod behavior;
pub mod packs;
pub mod remote;
pub mod testing;

mod bindings {
    wasmtime::component::bindgen!({
        path: "../wit/generator.wit",
        world: "generator",
    });
}

pub use behavior::{BehaviorRun, STEP_TIMEOUT};
use bindings::Generator;
use bindings::architecttree::generator::types as wit;

/// How long a generation may run.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// How much memory a generator may use.
pub const MAX_MEMORY: usize = 1024 * 1024 * 1024;
/// What the server allows a generation to make, here too.
pub const MAX_FILES: usize = 2000;
pub const MAX_OUTPUT_BYTES: usize = 20 * 1024 * 1024;
/// How much of the generator's stdout and stderr is kept.
pub const MAX_LOG: usize = 64 * 1024;
/// Plenty for any honest generator; the time limit usually comes first.
const FUEL: u64 = 200_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Always,
    Once,
}

#[derive(Clone, Debug)]
pub struct File {
    pub path: String,
    pub content: Vec<u8>,
    pub mode: Mode,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Diagnostic {
    /// error, warning or info.
    pub severity: String,
    pub element: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub files: Vec<File>,
    pub diagnostics: Vec<Diagnostic>,
    /// What the generator wrote to stdout and stderr.
    pub log: String,
}

impl Output {
    /// Whether no diagnostic is an error.
    pub fn ok(&self) -> bool {
        self.diagnostics.iter().all(|d| d.severity != "error")
    }
}

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Runs a generator component: `generate(model, options)`. Err: it could
/// not run, ran out of time or memory, or reported an error itself.
pub fn run_component(bytes: &[u8], model: &str, options: &str) -> Result<Output, String> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.consume_fuel(true);
    config.epoch_interruption(true);
    let engine = Engine::new(&config).map_err(|e| e.to_string())?;
    let component = WasmComponent::new(&engine, bytes)
        .map_err(|e| format!("Not a WebAssembly component: {e}"))?;
    let mut linker = Linker::<State>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| e.to_string())?;
    let log = MemoryOutputPipe::new(MAX_LOG);
    // No preopened folders, no environment, no arguments, no network.
    let wasi = WasiCtx::builder()
        .stdout(log.clone())
        .stderr(log.clone())
        .allow_tcp(false)
        .allow_udp(false)
        .allow_ip_name_lookup(false)
        .build();
    let state = State {
        wasi,
        table: ResourceTable::new(),
        limits: StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .instances(100)
            .build(),
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|state| &mut state.limits);
    store.set_fuel(FUEL).map_err(|e| e.to_string())?;
    store.set_epoch_deadline(1);
    let ticker = engine.clone();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let timer = std::thread::spawn(move || {
        if stopped.recv_timeout(TIMEOUT).is_err() {
            ticker.increment_epoch();
        }
    });
    let result = (|| {
        let generator = Generator::instantiate(&mut store, &component, &linker)
            .map_err(|e| format!("The generator cannot start: {e:#}"))?;
        generator
            .call_generate(&mut store, model, options)
            .map_err(|e| trap_message(&e))
    })();
    let _ = stop.send(());
    let _ = timer.join();
    let text = String::from_utf8_lossy(&log.contents()).into_owned();
    let generated = result?.map_err(|message| {
        if text.is_empty() {
            message
        } else {
            format!("{message}\n{text}")
        }
    })?;
    let output = Output {
        files: generated
            .files
            .into_iter()
            .map(|f| File {
                path: f.path,
                content: f.content,
                mode: match f.mode {
                    wit::FileMode::Always => Mode::Always,
                    wit::FileMode::Once => Mode::Once,
                },
            })
            .collect(),
        diagnostics: generated
            .diagnostics
            .into_iter()
            .map(|d| Diagnostic {
                severity: match d.severity {
                    wit::Severity::Error => "error",
                    wit::Severity::Warning => "warning",
                    wit::Severity::Info => "info",
                }
                .to_string(),
                element: d.element,
                message: d.message,
            })
            .collect(),
        log: text,
    };
    check_output(&output)?;
    Ok(output)
}

/// Calls the component's `describe`: its definition as JSON.
pub fn describe(bytes: &[u8]) -> Result<String, String> {
    let output = std::cell::RefCell::new(String::new());
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).map_err(|e| e.to_string())?;
    let component = WasmComponent::new(&engine, bytes).map_err(|e| e.to_string())?;
    let mut linker = Linker::<State>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| e.to_string())?;
    let state = State {
        wasi: WasiCtx::builder().build(),
        table: ResourceTable::new(),
        limits: StoreLimitsBuilder::new().memory_size(MAX_MEMORY).build(),
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|state| &mut state.limits);
    let generator =
        Generator::instantiate(&mut store, &component, &linker).map_err(|e| e.to_string())?;
    *output.borrow_mut() = generator
        .call_describe(&mut store)
        .map_err(|e| trap_message(&e))?;
    Ok(output.into_inner())
}

fn trap_message(error: &wasmtime::Error) -> String {
    match error.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::Interrupt) => format!(
            "The generator took longer than {} seconds.",
            TIMEOUT.as_secs()
        ),
        Some(wasmtime::Trap::OutOfFuel) => "The generator ran too long.".to_string(),
        _ => format!("The generator failed: {error:#}"),
    }
}

/// A generated file's path: relative, `/`-separated, staying in the
/// output folder, and not under `.architecttree/` (where the server's zip
/// keeps its record).
pub fn check_path(path: &str) -> Result<(), String> {
    let bad = path.is_empty()
        || path.len() > 400
        || path.starts_with(".architecttree/")
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
        || path.starts_with('/')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..");
    if bad {
        return Err(format!(
            "The generator made a file with a bad path {path:?}: paths are relative, \
             /-separated and stay in the output folder."
        ));
    }
    Ok(())
}

/// The limits the server keeps too.
fn check_output(output: &Output) -> Result<(), String> {
    if output.files.len() > MAX_FILES {
        return Err(format!("The generator made more than {MAX_FILES} files."));
    }
    let total: usize = output.files.iter().map(|f| f.content.len()).sum();
    if total > MAX_OUTPUT_BYTES {
        return Err(format!(
            "The generator made more than {} MB.",
            MAX_OUTPUT_BYTES / 1024 / 1024
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for file in &output.files {
        check_path(&file.path)?;
        if !seen.insert(file.path.as_str()) {
            return Err(format!("The generator made {} twice.", file.path));
        }
    }
    Ok(())
}

/// Writes the files into `dir`: `always` files every time, `once` files
/// only when they are not there yet. Returns the paths written.
pub fn write_into(output: &Output, dir: &Path) -> Result<Vec<String>, String> {
    for file in &output.files {
        check_path(&file.path)?;
    }
    let mut written = Vec::new();
    for file in &output.files {
        let target = dir.join(&file.path);
        debug_assert!(
            target
                .strip_prefix(dir)
                .is_ok_and(|p| p.components().all(|c| matches!(c, Component::Normal(_))))
        );
        if file.mode == Mode::Once && target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&target, &file.content).map_err(|e| format!("{}: {e}", target.display()))?;
        written.push(file.path.clone());
    }
    Ok(written)
}

/// Runs a template generator (a pack as a zip) with the server's own
/// renderer (backend/generator-core): the same files as 「コードを生成」.
/// `options` are checked against the pack's and get their defaults.
pub fn run_template(
    zip: &[u8],
    model: &str,
    options: &serde_json::Value,
    generator: &str,
    version: &str,
) -> Result<Output, String> {
    use architecttree_generator_core::{pack, template};
    let pack = pack::read(zip).map_err(|e| e.join("\n"))?;
    let model: serde_json::Value = serde_json::from_str(model)
        .map_err(|e| format!("The generation model does not read: {e}"))?;
    let given = options.as_object().cloned().unwrap_or_default();
    let options = template::options(&pack.manifest.options, &given)?;
    let about = serde_json::json!({"name": generator, "version": version});
    let generated = template::generate(&pack, &model, &options, &about)?;
    let output = Output {
        files: generated
            .files
            .into_iter()
            .map(|f| File {
                path: f.path,
                content: f.content.into_bytes(),
                mode: if f.mode == "once" {
                    Mode::Once
                } else {
                    Mode::Always
                },
            })
            .collect(),
        diagnostics: generated
            .diagnostics
            .into_iter()
            .map(|d| Diagnostic {
                severity: d.severity,
                element: d.element,
                message: d.message,
            })
            .collect(),
        log: String::new(),
    };
    check_output(&output)?;
    Ok(output)
}

/// Checks that a component's `describe` agrees with its
/// architecttree-generator.toml (name, version, kind, schema, roots and
/// options): the server reads the manifest, the CLI and the browser run
/// the component.
pub fn check_describe(component: &[u8], manifest: &str) -> Result<(), String> {
    use serde_json::{Value, json};
    let described: Value = serde_json::from_str(&describe(component)?)
        .map_err(|e| format!("describe does not give JSON: {e}"))?;
    let manifest: Value =
        toml::from_str(manifest).map_err(|e| format!("architecttree-generator.toml: {e}"))?;
    let header = &manifest["generator"];
    let mut differences = Vec::new();
    for key in ["name", "version", "kind", "schema"] {
        if described[key] != header[key] {
            differences.push(format!(
                "{key}: describe says {}, the manifest {}",
                described[key], header[key]
            ));
        }
    }
    let roots = |v: &Value| v.as_array().cloned().unwrap_or_default();
    if roots(&described["roots"]) != roots(&header["roots"]) {
        differences.push(format!(
            "roots: describe says {}, the manifest {}",
            described["roots"], header["roots"]
        ));
    }
    // Options by what matters to whoever gives them; descriptions may differ.
    let options = |v: &Value| -> Vec<Value> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|o| {
                json!({
                    "name": o["name"],
                    "type": o["type"],
                    "default": o.get("default").cloned().unwrap_or(Value::Null),
                    "values": o.get("values").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
    };
    if options(&described["options"]) != options(&manifest["options"]) {
        differences.push(format!(
            "options: describe says {}, the manifest {}",
            described["options"],
            manifest.get("options").cloned().unwrap_or(json!([]))
        ));
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The component and architecttree-generator.toml disagree:\n{}",
            differences.join("\n")
        ))
    }
}
