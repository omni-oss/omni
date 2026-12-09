wit_bindgen::generate!({ path: "wit", world: "wasi-guest", generate_all });
struct Fixture;
impl Guest for Fixture {
    fn probe() {
        let _ = wasi::io::streams::write(&[]);
    }
}
export!(Fixture);
