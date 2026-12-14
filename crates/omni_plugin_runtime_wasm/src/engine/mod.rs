//! Reusable Wasmtime mechanics. This module knows nothing about discovery.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use wasmtime::{
    Config, Engine, InstanceAllocationStrategy, PoolingAllocationConfig,
};

/// Engine configuration for cooperative cancellation and instance pooling.
#[derive(Debug, Clone)]
pub struct WasmEngineConfig {
    pub epoch_tick: Duration,
    pub pool_size: u32,
}

impl Default for WasmEngineConfig {
    fn default() -> Self {
        Self {
            epoch_tick: Duration::from_millis(10),
            pool_size: 64,
        }
    }
}

impl WasmEngineConfig {
    /// Deterministic config bytes for the compiled-cache key.
    pub fn fingerprint(&self) -> String {
        format!(
            "tick_ms={};pool={};version={};target={}",
            self.epoch_tick.as_millis(),
            self.pool_size,
            "50.0.4",
            std::env::consts::ARCH,
        )
    }
}

struct EngineInner {
    engine: Engine,
    config: WasmEngineConfig,
    _ticker: EpochTicker,
}

/// A shared engine plus its epoch ticker.
#[derive(Clone)]
pub struct WasmEngine {
    inner: Arc<EngineInner>,
}

impl WasmEngine {
    pub fn new(config: WasmEngineConfig) -> Result<Self, RuntimeError> {
        let mut wasm = Config::new();
        wasm.wasm_component_model(true);
        wasm.wasm_component_model_async(true);
        wasm.epoch_interruption(true);
        wasm.cranelift_nan_canonicalization(true);

        let mut pooling = PoolingAllocationConfig::new();
        pooling
            .total_component_instances(config.pool_size)
            .total_memories(config.pool_size)
            .total_tables(config.pool_size)
            .total_stacks(config.pool_size);
        wasm.allocation_strategy(InstanceAllocationStrategy::Pooling(pooling));

        let engine = Engine::new(&wasm)
            .map_err(|error| RuntimeError::Engine(error.to_string()))?;
        let ticker = EpochTicker::start(engine.clone(), config.epoch_tick)?;
        Ok(Self {
            inner: Arc::new(EngineInner {
                engine,
                config,
                _ticker: ticker,
            }),
        })
    }

    pub fn config(&self) -> &WasmEngineConfig {
        &self.inner.config
    }

    pub fn engine(&self) -> &Engine {
        &self.inner.engine
    }

    pub fn compile(
        &self,
        bytes: &[u8],
    ) -> Result<wasmtime::component::Component, RuntimeError> {
        wasmtime::component::Component::new(&self.inner.engine, bytes)
            .map_err(|error| RuntimeError::classify(&error))
    }
}

impl std::fmt::Debug for WasmEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmEngine")
            .field("config", &self.inner.config)
            .finish()
    }
}

struct EpochTicker {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EpochTicker {
    fn start(engine: Engine, interval: Duration) -> Result<Self, RuntimeError> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("omni-wasm-epoch".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(interval);
                    engine.increment_epoch();
                }
            })
            .map_err(|error| RuntimeError::Engine(error.to_string()))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("engine initialization failed: {0}")]
    Engine(String),
    #[error("guest cancelled")]
    Cancelled,
    #[error("guest trapped: {0}")]
    Trap(String),
    #[error("invalid component import: {0}")]
    InvalidImport(String),
}

impl RuntimeError {
    pub fn classify(error: &wasmtime::Error) -> Self {
        if let Some(trap) = error.downcast_ref::<wasmtime::Trap>() {
            return match trap {
                wasmtime::Trap::Interrupt => Self::Cancelled,
                other => Self::Trap(other.to_string()),
            };
        }
        let full = format!("{error:#}");
        if full.contains("interrupt") || full.contains("cancel") {
            Self::Cancelled
        } else {
            Self::Trap(error.to_string())
        }
    }
}
