use std::marker::PhantomData;

use serde::{Deserialize, Serialize};
use serde_validate::Validate;

struct Marker;

struct Stage<P>(PhantomData<P>);

impl<T, P> Validate<T> for Stage<P> {
    fn validate(_: &T) -> Result<(), String> {
        Ok(())
    }
}

serde_validate::declare_generic_pipeline!(
    module: stage_only,
    generics: [T, P],
    target: T,
    bounds: {
        T: Serialize + serde::de::DeserializeOwned,
    },
    stages: [Stage<P>],
);

#[derive(Deserialize, Serialize)]
struct Holder {
    #[serde(with = "stage_only")]
    value: String,
}

fn main() {
    let _: Holder = serde_json::from_str(r#"{"value":"x"}"#).unwrap();
}
