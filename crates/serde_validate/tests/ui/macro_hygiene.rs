// A local trait named `Validate` must not capture the macro-generated impl.
trait Validate {
    fn local(&self) {}
}

struct LocalValidator;

impl Validate for LocalValidator {}

impl serde_validate::Validate<String> for LocalValidator {
    fn validate(value: &String) -> Result<(), String> {
        if value.is_empty() {
            Err("empty".to_owned())
        } else {
            Ok(())
        }
    }
}

serde_validate::declare_pipeline!(
    module: local_pipeline,
    target: String,
    stages: [LocalValidator],
);

#[derive(serde::Deserialize, serde::Serialize)]
struct Holder {
    #[serde(with = "local_pipeline")]
    value: String,
}

fn main() {
    let value: Holder =
        serde_json::from_str(r#"{"value":"ok"}"#).unwrap();
    assert_eq!(value.value, "ok");
    assert!(serde_json::from_str::<Holder>(r#"{"value":""}"#).is_err());
}
