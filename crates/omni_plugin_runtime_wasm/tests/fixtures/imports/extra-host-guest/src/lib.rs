wit_bindgen::generate!({ path: "wit", world: "extra-host-guest", generate_all });
struct Fixture;
impl Guest for Fixture {
    fn probe() {
        let _ = omni::project_discovery::host::evil();
    }
}
export!(Fixture);
