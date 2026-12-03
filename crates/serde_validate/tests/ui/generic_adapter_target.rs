use std::marker::PhantomData;

use serde::{Deserialize, Deserializer};
use serde_validate::Adapter;

struct GenericAdapter<T>(PhantomData<T>);

impl<T> Adapter<T> for GenericAdapter<T>
where
    T: for<'de> Deserialize<'de>,
{
    fn deserialize<'de, D>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
    {
        T::deserialize(deserializer)
    }
}

fn main() {}
