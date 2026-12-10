wit_bindgen::generate!({ path: "wit", world: "unknown-guest", generate_all });
struct Fixture;
impl Guest for Fixture {
    fn probe() {
        let _ = omni::project_discovery::unknown::poke();
    }
}
export!(Fixture);
