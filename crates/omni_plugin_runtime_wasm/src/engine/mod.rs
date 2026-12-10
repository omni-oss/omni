//! Reusable Wasmtime mechanics. This module knows nothing about discovery.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use wasmtime::{
    Config, Engine, InstanceAllocationStrategy, PoolingAllocationConfig,
    StoreLimits, StoreLimitsBuilder,
};

/// Finite runtime defaults. P15 recalibrates these; plugins cannot raise them.
#[derive(Debug, Clone)]
pub struct WasmEngineConfig {
    pub fuel_per_attempt: u64,
    pub max_memory_bytes: usize,
    pub max_component_bytes: usize,
    pub max_retained_component_bytes: u64,
    pub attempt_deadline: Duration,
    pub epoch_tick: Duration,
    pub pool_size: u32,
}

impl Default for WasmEngineConfig {
    fn default() -> Self {
        Self {
            fuel_per_attempt: 10_000_000,
            max_memory_bytes: 64 * 1024 * 1024,
            max_component_bytes: 8 * 1024 * 1024,
            max_retained_component_bytes: 64 * 1024 * 1024,
            attempt_deadline: Duration::from_secs(1),
            epoch_tick: Duration::from_millis(10),
            pool_size: 64,
        }
    }
}

impl WasmEngineConfig {
    /// Deterministic config bytes for the compiled-cache key.
    pub fn fingerprint(&self) -> String {
        format!(
            "fuel={};mem={};component={};retained={};deadline_ms={};tick_ms={};pool={};version={};target={}",
            self.fuel_per_attempt,
            self.max_memory_bytes,
            self.max_component_bytes,
            self.max_retained_component_bytes,
            self.attempt_deadline.as_millis(),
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
    limits: StoreLimits,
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
        wasm.consume_fuel(true);
        wasm.cranelift_nan_canonicalization(true);

        let mut pooling = PoolingAllocationConfig::new();
        pooling
            .total_component_instances(config.pool_size)
            .total_memories(config.pool_size)
            .total_tables(config.pool_size)
            .total_stacks(config.pool_size)
            .max_memory_size(config.max_memory_bytes);
        wasm.allocation_strategy(InstanceAllocationStrategy::Pooling(pooling));

        let engine = Engine::new(&wasm)
            .map_err(|error| RuntimeError::Engine(error.to_string()))?;
        let ticker = EpochTicker::start(engine.clone(), config.epoch_tick)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(config.max_memory_bytes)
            .instances(8)
            .trap_on_grow_failure(true)
            .build();
        Ok(Self {
            inner: Arc::new(EngineInner {
                engine,
                config,
                _ticker: ticker,
                limits,
            }),
        })
    }

    pub fn config(&self) -> &WasmEngineConfig {
        &self.inner.config
    }

    pub fn engine(&self) -> &Engine {
        &self.inner.engine
    }

    pub fn limits(&self) -> &StoreLimits {
        &self.inner.limits
    }

    pub fn store_limits(&self) -> StoreLimits {
        self.inner.limits.clone()
    }

    pub fn epoch_deadline(&self, deadline: Duration) -> u64 {
        // Wasmtime adds this relative budget to the engine's current epoch.
        let ticks = deadline
            .as_millis()
            .div_ceil(self.inner.config.epoch_tick.as_millis().max(1));
        ticks as u64 + 1
    }

    pub fn compile(
        &self,
        bytes: &[u8],
    ) -> Result<wasmtime::component::Component, RuntimeError> {
        if bytes.len() > self.inner.config.max_component_bytes {
            return Err(RuntimeError::ComponentTooLarge {
                configured: self.inner.config.max_component_bytes,
                observed: bytes.len(),
            });
        }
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
    epoch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EpochTicker {
    fn start(engine: Engine, interval: Duration) -> Result<Self, RuntimeError> {
        let epoch = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_epoch = Arc::clone(&epoch);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("omni-wasm-epoch".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(interval);
                    thread_epoch.fetch_add(1, Ordering::Relaxed);
                    engine.increment_epoch();
                }
            })
            .map_err(|error| RuntimeError::Engine(error.to_string()))?;
        Ok(Self {
            epoch,
            stop,
            handle: Some(handle),
        })
    }

    #[allow(dead_code)]
    fn current(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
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
    #[error("component is {observed} bytes, above the {configured}-byte limit")]
    ComponentTooLarge { configured: usize, observed: usize },
    #[error("guest fuel exhausted")]
    FuelExhausted,
    #[error("guest deadline exceeded")]
    Deadline,
    #[error("guest memory limit exceeded")]
    MemoryExhausted,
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
                wasmtime::Trap::OutOfFuel => Self::FuelExhausted,
                wasmtime::Trap::Interrupt => Self::Deadline,
                other => Self::Trap(other.to_string()),
            };
        }
        let text = error.to_string();
        if text.contains("fuel") {
            Self::FuelExhausted
        } else if text.contains("interrupt") {
            Self::Deadline
        } else if text.contains("memory") {
            Self::MemoryExhausted
        } else {
            Self::Trap(text)
        }
    }
}
