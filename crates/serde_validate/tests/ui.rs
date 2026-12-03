#[test]
fn ui() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/macro_hygiene.rs");
    t.compile_fail("tests/ui/generic_adapter_target.rs");
    t.compile_fail("tests/ui/stage_only_generic.rs");
    t.compile_fail("tests/ui/adapter_as_stage.rs");
    t.compile_fail("tests/ui/missing_target_bounds.rs");
}
