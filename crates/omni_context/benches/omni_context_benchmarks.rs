use std::hint::black_box;
use std::path::Path;

use criterion::{BenchmarkId, criterion_group, criterion_main};
use omni_context::Context;
use omni_test_utils::presets;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

async fn load_projects(ws_dir: &Path) {
    let ctx = Context::new(
        RealSys,
        "development",
        ws_dir,
        false,
        "workspace.omni.yaml",
        Some(vec![".env".into()]),
        &TracingConfig::default(),
    )
    .expect("can't create context");

    ctx.into_loaded().await.expect("can't load projects");
}

fn load_projects_benchmarks(c: &mut criterion::Criterion) {
    let rt = tokio::runtime::Runtime::new().expect("Can't create runtime");
    let mut group = c.benchmark_group("load_projects");

    for preset in [&presets::JS_SMALL, &presets::JS_MEDIUM, &presets::JS_LARGE]
    {
        let dir = tempfile::tempdir().expect("Can't create temp dir");

        presets::generate(dir.path(), preset).expect("Can't generate projects");

        group.bench_with_input(
            BenchmarkId::new("load_projects", preset.workspace_name.as_str()),
            dir.path(),
            |b, ws_dir| {
                b.to_async(&rt).iter(|| load_projects(black_box(ws_dir)))
            },
        );
    }
}

fn add_builtin_plugin(dir: &Path, name: &str) {
    let config = dir.join("workspace.omni.yaml");
    let mut text = std::fs::read_to_string(&config).expect("workspace config");
    text.push_str(&format!(
        "\nplugins:\n  - source: builtin\n    name: \"{name}\"\n"
    ));
    std::fs::write(config, text).expect("workspace config");
}

async fn load_entries(ws_dir: &Path) {
    let ctx = Context::new(
        RealSys,
        "development",
        ws_dir,
        false,
        "workspace.omni.yaml",
        Some(vec![".env".into()]),
        &TracingConfig::default(),
    )
    .expect("can't create context");
    ctx.load_project_config_entries()
        .await
        .expect("can't load project entries");
}

fn add_js_manifests(dir: &Path) {
    let packages = dir.join("packages");
    for entry in std::fs::read_dir(packages).expect("packages dir") {
        let entry = entry.expect("package entry");
        if entry.path().is_dir() {
            std::fs::write(entry.path().join("package.json"), "{}")
                .expect("package.json");
        }
    }
}

fn discovery_benchmarks(c: &mut criterion::Criterion) {
    let rt = tokio::runtime::Runtime::new().expect("Can't create runtime");
    let mut group = c.benchmark_group("discovery");
    for (case, plugin) in [
        ("no_plugins", None),
        ("unmatched_markers", Some("@omni/rust")),
        ("matched_markers", Some("@omni/javascript")),
    ] {
        let dir = tempfile::tempdir().expect("Can't create temp dir");
        presets::generate(dir.path(), &presets::JS_MEDIUM)
            .expect("Can't generate projects");
        if let Some(plugin) = plugin {
            add_builtin_plugin(dir.path(), plugin);
            if plugin == "@omni/javascript" {
                add_js_manifests(dir.path());
            }
        }
        group.bench_with_input(
            BenchmarkId::from_parameter(case),
            dir.path(),
            |b, ws_dir| {
                b.to_async(&rt).iter(|| load_entries(black_box(ws_dir)))
            },
        );
    }
}

fn criterion_config() -> criterion::Criterion {
    criterion::Criterion::default()
}

criterion_group!(
    name = load_projects_benches;
    config = criterion_config();
    targets = load_projects_benchmarks, discovery_benchmarks
);

criterion_main!(load_projects_benches);
