use serde::{Deserialize, Serialize};
use serde_validate::{Validate, declare_generic_pipeline};

struct Stage;

impl<T> Validate<T> for Stage {
    fn validate(_: &T) -> Result<(), String> {
        Ok(())
    }
}

declare_generic_pipeline!(
    module: missing_bounds,
    generics: [T],
    target: T,
    bounds: { T: Serialize },
    stages: [Stage],
);

#[derive(Deserialize, Serialize)]
struct Holder {
    #[serde(with = "missing_bounds")]
    value: String,
}

fn main() {
    let _: Holder = serde_json::from_str(r#"{"value":"x"}"#).unwrap();
}
