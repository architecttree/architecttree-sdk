//! Trying a behavior on your machine (docs/design/live-simulation.md 20i):
//! the same sandbox as the browser gives it during a simulation, a minimal
//! WASI and at most [`STEP_TIMEOUT`] for each call.

use std::time::Duration;

use wasmtime::component::{Component as WasmComponent, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimitsBuilder};
use wasmtime_wasi::WasiCtx;
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;

use crate::{MAX_LOG, MAX_MEMORY, State};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../wit/behavior.wit",
        world: "behavior",
    });
}

/// How long `init` and each `step` may take.
pub const STEP_TIMEOUT: Duration = Duration::from_millis(100);

/// A behavior's instance: one part's state between steps.
pub struct BehaviorRun {
    engine: Engine,
    store: Store<State>,
    behavior: bindings::Behavior,
    log: MemoryOutputPipe,
}

impl BehaviorRun {
    /// Instantiates the component and calls `init(params)`.
    pub fn start(bytes: &[u8], params: &str) -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        let engine = Engine::new(&config).map_err(|e| e.to_string())?;
        let component = WasmComponent::new(&engine, bytes)
            .map_err(|e| format!("Not a WebAssembly component: {e}"))?;
        let mut linker = Linker::<State>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| e.to_string())?;
        let log = MemoryOutputPipe::new(MAX_LOG);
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
        store.set_epoch_deadline(1);
        let behavior = bindings::Behavior::instantiate(&mut store, &component, &linker)
            .map_err(|e| format!("The behavior cannot start: {e:#}"))?;
        let mut run = BehaviorRun {
            engine,
            store,
            behavior,
            log,
        };
        run.timed(|behavior, store| behavior.call_init(store, params))?;
        Ok(run)
    }

    /// Calls `step(t, inputs)`: what to send, as JSON.
    pub fn step(&mut self, t: f64, inputs: &str) -> Result<String, String> {
        self.timed(|behavior, store| behavior.call_step(store, t, inputs))
    }

    /// What the behavior wrote to stdout and stderr.
    pub fn log(&self) -> String {
        String::from_utf8_lossy(&self.log.contents()).into_owned()
    }

    fn timed<T>(
        &mut self,
        call: impl FnOnce(&bindings::Behavior, &mut Store<State>) -> wasmtime::Result<Result<T, String>>,
    ) -> Result<T, String> {
        self.store.set_epoch_deadline(1);
        let ticker = self.engine.clone();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let timer = std::thread::spawn(move || {
            if stopped.recv_timeout(STEP_TIMEOUT).is_err() {
                ticker.increment_epoch();
            }
        });
        let result = call(&self.behavior, &mut self.store);
        let _ = stop.send(());
        let _ = timer.join();
        match result {
            Ok(answer) => answer,
            Err(e) => Err(match e.downcast_ref::<wasmtime::Trap>() {
                Some(wasmtime::Trap::Interrupt) => format!(
                    "The behavior took longer than {} ms.",
                    STEP_TIMEOUT.as_millis()
                ),
                _ => format!("The behavior failed: {e:#}"),
            }),
        }
    }
}
