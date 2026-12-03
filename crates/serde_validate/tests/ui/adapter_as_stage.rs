use serde::{Deserialize, Deserializer};
use serde_validate::{Adapter, declare_pipeline};

struct AdapterOnly;

impl Adapter<String> for AdapterOnly {
    fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer)
    }
}

declare_pipeline!(
    module: adapter_only,
    target: String,
    adapter: AdapterOnly,
    stages: [],
);

declare_pipeline!(
    module: invalid_stage,
    target: String,
    stages: [adapter_only::Validator],
);

fn main() {}
