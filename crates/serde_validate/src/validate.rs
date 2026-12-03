/// The simple validation stage: check a deserialized value.
pub trait Validate<T> {
    /// Return the first validation error, or `Ok(())` when the value is valid.
    fn validate(value: &T) -> Result<(), String>;
}
