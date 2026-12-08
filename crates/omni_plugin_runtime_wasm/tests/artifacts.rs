#![cfg(feature = "plugin")]

use std::collections::BTreeMap;
use std::sync::Arc;

use omni_path_utils::WorkspacePath;
use omni_plugin_configurations::{CapturedArtifact, CapturedBytes};
use omni_plugin_runtime_wasm::discovery::{
    CacheKey, CompiledCache, WIT_PACKAGE_VERSION,
};
use omni_plugin_runtime_wasm::engine::{WasmEngine, WasmEngineConfig};

fn fixture() -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/rust-guest/plugin.wasm");
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "missing fixture {}: {error}; run scripts/build-plugin-fixtures.sh",
            path.display()
        )
    })
}

fn engine() -> WasmEngine {
    WasmEngine::new(WasmEngineConfig::default()).expect("engine")
}

fn cache(entries: usize, bytes: usize) -> CompiledCache {
    CompiledCache::new(engine(), entries, bytes)
}

fn canonical_cache() -> CompiledCache {
    let config = WasmEngineConfig::default();
    CompiledCache::new(
        WasmEngine::new(config.clone()).expect("engine"),
        config.pool_size as usize,
        config.max_retained_component_bytes as usize,
    )
}

/// Append a valid empty-payload custom section so the bytes (and therefore the
/// digest) differ without changing the component's imports or exports.
fn with_custom_section(bytes: &[u8], name: &str) -> Vec<u8> {
    assert!(name.len() < 128);
    let mut payload = Vec::new();
    payload.push(name.len() as u8);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(b"x");
    assert!(payload.len() < 128);
    let mut out = bytes.to_vec();
    out.push(0);
    out.push(payload.len() as u8);
    out.extend_from_slice(&payload);
    out
}

#[test]
fn two_activations_share_one_digest() {
    let cache = canonical_cache();
    let bytes = fixture();
    let first = cache.get_or_compile(&bytes).expect("first compile");
    let second = cache.get_or_compile(&bytes).expect("cached compile");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.digest(), second.digest());
    assert_eq!(cache.len(), 1);
}

#[test]
fn post_capture_mutation_is_invisible_to_the_cache_key() {
    let cache = canonical_cache();
    let source = fixture();
    let captured = CapturedArtifact::new(
        WorkspacePath::parse("plugin.omni.yaml").expect("manifest path"),
        CapturedBytes::new(b"{}".to_vec()),
        WorkspacePath::parse("dist/plugin.wasm").expect("entry path"),
        BTreeMap::from([(
            WorkspacePath::parse("dist/plugin.wasm").expect("entry path"),
            CapturedBytes::new(source.clone()),
        )]),
    )
    .expect("captured artifact");

    let key = cache.key_for(captured.load_entry().as_slice());
    assert_eq!(key, cache.key_for(&source));

    // A source edit after capture cannot change the bytes the runtime hashes.
    let mut mutated = source;
    mutated.extend_from_slice(b"not-part-of-the-capture");
    assert_ne!(cache.key_for(&mutated), key);
    assert_eq!(cache.key_for(captured.load_entry().as_slice()), key);
}

#[test]
fn cache_key_changes_for_digest_engine_fingerprint_and_wit() {
    let cache = canonical_cache();
    let source = fixture();
    let base = cache.key_for(&source);
    let edited = with_custom_section(&source, "edited");
    assert_ne!(cache.key_for(&edited), base);

    let other_fingerprint = CacheKey::new(
        base.digest.clone(),
        "other-engine",
        base.wit_version.clone(),
    );
    assert_ne!(other_fingerprint, base);

    let other_wit = CacheKey::new(
        base.digest.clone(),
        base.engine_fingerprint.clone(),
        "0.2.0",
    );
    assert_ne!(other_wit, base);
    assert_eq!(base.wit_version, WIT_PACKAGE_VERSION);

    let config = WasmEngineConfig::default();
    let mut changed = config.clone();
    changed.max_memory_bytes += 1;
    let other_engine = CompiledCache::new(
        WasmEngine::new(changed).expect("engine"),
        8,
        config.max_retained_component_bytes as usize,
    );
    assert_ne!(other_engine.key_for(&source), base);
}

#[test]
fn many_registrations_evict_within_cache_bound() {
    let source = fixture();
    let cache = cache(
        1,
        WasmEngineConfig::default().max_retained_component_bytes as usize,
    );
    let first_bytes = with_custom_section(&source, "first");
    let second_bytes = with_custom_section(&source, "second");
    let first_key = cache.key_for(&first_bytes);
    let second_key = cache.key_for(&second_bytes);

    let first = cache.get_or_compile(&first_bytes).expect("first");
    let second = cache.get_or_compile(&second_bytes).expect("second");

    assert_eq!(cache.len(), 1);
    assert!(!cache.contains(&first_key));
    assert!(cache.contains(&second_key));
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(cache.retained_bytes(), second.retained_bytes());
}

#[test]
fn invoke_after_eviction_recompiles() {
    let source = fixture();
    let cache = cache(
        1,
        WasmEngineConfig::default().max_retained_component_bytes as usize,
    );
    let first_bytes = with_custom_section(&source, "first");
    let second_bytes = with_custom_section(&source, "second");

    let first = cache.get_or_compile(&first_bytes).expect("first");
    let _second = cache.get_or_compile(&second_bytes).expect("second");
    let recompiled = cache.get_or_compile(&first_bytes).expect("recompile");

    assert!(!Arc::ptr_eq(&first, &recompiled));
    assert_eq!(first.digest(), recompiled.digest());
    assert_eq!(cache.len(), 1);
}

#[test]
fn retained_bytes_bounded_by_the_byte_cap() {
    let source = fixture();
    let bound = source.len() + 64;
    let cache = cache(2, bound);
    let first = with_custom_section(&source, "first");
    let second = with_custom_section(&source, "second");

    cache.get_or_compile(&first).expect("first");
    cache.get_or_compile(&second).expect("second");

    assert_eq!(cache.len(), 1);
    assert!(cache.retained_bytes() <= bound);
    assert_eq!(cache.retained_bytes(), second.len());
}
