//! Structured include/exclude glob configuration.
//!
//! A config field is one of three forms: a bare pattern, a list of patterns, or
//! an object with `include` and `exclude` lists. The bare and list forms are
//! include-only. Exclusion is expressed only through the object form's
//! `exclude`, which always wins. Match order does not matter.
//!
//! [`GlobConfig`] merges last-writer-wins. [`MergeGlobConfig`] carries
//! [`config_utils::ListConfig`]'s `append`/`prepend`/`replace`/`merge` layering
//! on each side, for the fields that layer a project's entries onto workspace
//! defaults. Both normalize to an [`omni_glob::GlobPatterns`] the consumer
//! compiles.

use merge::Merge;
use omni_config_types::{MergeSingleOrMany, SingleOrMany};
use omni_glob::GlobPatterns;

/// A bare pattern, a list of patterns, or an explicit include/exclude object.
///
/// Merges last-writer-wins, so a later layer replaces an earlier one whole.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "serde", serde(untagged))]
#[cfg_attr(feature = "schemars", schemars(untagged))]
pub enum GlobConfig<T> {
    Single(T),
    Many(Vec<T>),
    IncludeAndExclude {
        include: SingleOrMany<T>,
        exclude: SingleOrMany<T>,
    },
}

impl<T> GlobConfig<T> {
    pub fn normalize(self) -> GlobPatterns<T> {
        match self {
            Self::Single(t) => GlobPatterns {
                include: vec![t],
                exclude: Vec::new(),
            },
            Self::Many(v) => GlobPatterns {
                include: v,
                exclude: Vec::new(),
            },
            Self::IncludeAndExclude { include, exclude } => GlobPatterns {
                include: include.into_vec(),
                exclude: exclude.into_vec(),
            },
        }
    }
}

impl<T> Default for GlobConfig<T> {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl<T> Merge for GlobConfig<T> {
    fn merge(&mut self, other: Self) {
        *self = other;
    }
}

/// The layering counterpart of [`GlobConfig`]. Each side keeps
/// [`config_utils::ListConfig`]'s `append`/`prepend`/`replace`/`merge` forms so
/// a project can extend a workspace default without restating it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "serde", serde(untagged))]
#[cfg_attr(feature = "schemars", schemars(untagged))]
pub enum MergeGlobConfig<T: Merge> {
    Single(T),
    Many(MergeSingleOrMany<T>),
    /// A side that is `None` was omitted: it contributes nothing when layers
    /// merge, unlike an explicit empty list, which clears the side.
    IncludeAndExclude {
        #[cfg_attr(
            feature = "serde",
            serde(skip_serializing_if = "Option::is_none")
        )]
        include: Option<MergeSingleOrMany<T>>,
        #[cfg_attr(
            feature = "serde",
            serde(skip_serializing_if = "Option::is_none")
        )]
        exclude: Option<MergeSingleOrMany<T>>,
    },
}

type Side<T> = Option<MergeSingleOrMany<T>>;

impl<T: Merge> MergeGlobConfig<T> {
    pub fn normalize(self) -> GlobPatterns<T> {
        let (include, exclude) = self.into_sides();
        GlobPatterns {
            include: include.map(|s| s.into_vec()).unwrap_or_default(),
            exclude: exclude.map(|s| s.into_vec()).unwrap_or_default(),
        }
    }

    // Every form as an (include, exclude) pair. Single and Many omit the
    // exclude side, so a cross-variant merge is always a per-side merge.
    fn into_sides(self) -> (Side<T>, Side<T>) {
        match self {
            Self::Single(t) => (Some(MergeSingleOrMany::Single(t)), None),
            Self::Many(m) => (Some(m), None),
            Self::IncludeAndExclude { include, exclude } => (include, exclude),
        }
    }

    /// Mutable access to every pattern on both sides, for in-place resolution.
    pub fn iter_mut(&mut self) -> Box<dyn Iterator<Item = &mut T> + '_> {
        match self {
            Self::Single(t) => Box::new(std::slice::from_mut(t).iter_mut()),
            Self::Many(m) => Box::new(m.iter_mut()),
            Self::IncludeAndExclude { include, exclude } => Box::new(
                include
                    .iter_mut()
                    .flat_map(|s| s.iter_mut())
                    .chain(exclude.iter_mut().flat_map(|s| s.iter_mut())),
            ),
        }
    }
}

impl<T: Merge> Default for MergeGlobConfig<T> {
    fn default() -> Self {
        Self::Many(MergeSingleOrMany::empty())
    }
}

fn merge_side<T: Merge + Clone>(base: Side<T>, other: Side<T>) -> Side<T> {
    match (base, other) {
        (Some(mut b), Some(o)) => {
            b.merge(o);
            Some(b)
        }
        (b, None) => b,
        (None, o) => o,
    }
}

// A cross-variant merge (a Many under an IncludeAndExclude) folds the Many into
// the include side. Only sides present in the overlay are replayed.
impl<T: Merge + Clone> Merge for MergeGlobConfig<T> {
    fn merge(&mut self, other: Self) {
        let this =
            std::mem::replace(self, Self::Many(MergeSingleOrMany::empty()));
        let (si, se) = this.into_sides();
        let (oi, oe) = other.into_sides();
        *self = Self::IncludeAndExclude {
            include: merge_side(si, oi),
            exclude: merge_side(se, oe),
        };
    }
}

/// The layering counterpart of [`MergeGlobConfig`].
///
/// Each side keeps its presence: an omitted side contributes nothing, while an
/// explicit side carries a [`MergeSingleOrMany`] layering form. `null` at the
/// side level is rejected, so clearing a side uses `replace: []`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "serde", serde(untagged))]
#[cfg_attr(feature = "schemars", schemars(untagged))]
pub enum MergeGlobLayer<T: Merge> {
    Single(T),
    Many(MergeSingleOrMany<T>),
    IncludeAndExclude {
        #[cfg_attr(
            feature = "serde",
            serde(
                default,
                skip_serializing_if = "config_utils::Presence::is_absent"
            )
        )]
        include: config_utils::Presence<MergeSingleOrMany<T>>,
        #[cfg_attr(
            feature = "serde",
            serde(
                default,
                skip_serializing_if = "config_utils::Presence::is_absent"
            )
        )]
        exclude: config_utils::Presence<MergeSingleOrMany<T>>,
    },
}

impl<T: Merge> MergeGlobLayer<T> {
    /// The two sides as presence values: `Single` and `Many` fold into the
    /// include side and leave the exclude side absent.
    fn into_sides(
        self,
    ) -> (
        config_utils::Presence<MergeSingleOrMany<T>>,
        config_utils::Presence<MergeSingleOrMany<T>>,
    ) {
        use config_utils::Presence;
        match self {
            Self::Single(t) => (
                Presence::Value(MergeSingleOrMany::Single(t)),
                Presence::Absent,
            ),
            Self::Many(m) => (Presence::Value(m), Presence::Absent),
            Self::IncludeAndExclude { include, exclude } => (include, exclude),
        }
    }

    /// Finalize into the eager [`MergeGlobConfig`]. This is the only
    /// layer-to-eager conversion.
    pub fn into_config(self) -> MergeGlobConfig<T> {
        match self {
            Self::Single(t) => MergeGlobConfig::Single(t),
            Self::Many(m) => MergeGlobConfig::Many(m),
            Self::IncludeAndExclude { include, exclude } => {
                MergeGlobConfig::IncludeAndExclude {
                    include: include.into_value(),
                    exclude: exclude.into_value(),
                }
            }
        }
    }

    /// Normalize both sides directly, for consumers that only need patterns.
    pub fn normalize(self) -> GlobPatterns<T> {
        self.into_config().normalize()
    }

    /// Mutable access to every pattern on both sides.
    pub fn iter_mut(&mut self) -> Box<dyn Iterator<Item = &mut T> + '_> {
        match self {
            Self::Single(t) => Box::new(std::slice::from_mut(t).iter_mut()),
            Self::Many(m) => Box::new(m.iter_mut()),
            Self::IncludeAndExclude { include, exclude } => {
                let includes = match include {
                    config_utils::Presence::Absent => None,
                    config_utils::Presence::Value(side) => Some(side),
                };
                let excludes = match exclude {
                    config_utils::Presence::Absent => None,
                    config_utils::Presence::Value(side) => Some(side),
                };
                Box::new(
                    includes
                        .into_iter()
                        .flat_map(|s| s.iter_mut())
                        .chain(excludes.into_iter().flat_map(|s| s.iter_mut())),
                )
            }
        }
    }
}

impl<T: Merge + Clone> Merge for MergeGlobLayer<T> {
    fn merge(&mut self, other: Self) {
        use config_utils::presence;
        let this =
            std::mem::replace(self, Self::Many(MergeSingleOrMany::empty()));
        let (mut si, mut se) = this.into_sides();
        let (oi, oe) = other.into_sides();
        presence::merge_present(&mut si, oi);
        presence::merge_present(&mut se, oe);
        *self = Self::IncludeAndExclude {
            include: si,
            exclude: se,
        };
    }
}

#[cfg(feature = "serde")]
mod de {
    use omni_config_types::{MergeSingleOrMany, SingleOrMany};
    use serde::de::DeserializeOwned;
    use serde_json::{Map, Value};

    use crate::{GlobConfig, MergeGlobConfig, MergeGlobLayer};

    fn reject_unknown_keys(obj: &Map<String, Value>) -> Result<(), String> {
        for key in obj.keys() {
            if key != "include" && key != "exclude" {
                return Err(format!(
                    "unknown field `{key}`, expected `include` or `exclude`"
                ));
            }
        }
        Ok(())
    }

    fn side<S>(
        obj: &Map<String, Value>,
        key: &str,
        empty: impl FnOnce() -> S,
    ) -> Result<S, String>
    where
        S: DeserializeOwned,
    {
        match obj.get(key) {
            Some(v) => serde_path_to_error::deserialize(v.clone())
                .map_err(|e| e.to_string()),
            None => Ok(empty()),
        }
    }

    fn glob_config_from_object<T: DeserializeOwned>(
        value: Value,
    ) -> Result<GlobConfig<T>, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected a mapping".to_string())?;
        reject_unknown_keys(obj)?;
        Ok(GlobConfig::IncludeAndExclude {
            include: side(obj, "include", || SingleOrMany::Many(Vec::new()))?,
            exclude: side(obj, "exclude", || SingleOrMany::Many(Vec::new()))?,
        })
    }

    fn merge_glob_config_from_object<T: DeserializeOwned + merge::Merge>(
        value: Value,
    ) -> Result<MergeGlobConfig<T>, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected a mapping".to_string())?;

        // An include/exclude object is IncludeAndExclude. Any other object is a
        // ListConfig layering form (append, prepend, merge, replace), handled
        // by MergeSingleOrMany.
        if obj.contains_key("include") || obj.contains_key("exclude") {
            reject_unknown_keys(obj)?;
            Ok(MergeGlobConfig::IncludeAndExclude {
                include: side(obj, "include", || None)?,
                exclude: side(obj, "exclude", || None)?,
            })
        } else {
            serde_path_to_error::deserialize::<_, MergeSingleOrMany<T>>(value)
                .map(MergeGlobConfig::Many)
                .map_err(|e| e.to_string())
        }
    }

    impl<'de, T> serde::Deserialize<'de> for GlobConfig<T>
    where
        T: DeserializeOwned,
    {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            serde_untagged::UntaggedEnumVisitor::new()
                .string(|s| {
                    serde_json::from_value(Value::String(s.to_owned()))
                        .map(GlobConfig::Single)
                        .map_err(serde::de::Error::custom)
                })
                .seq(|s| s.deserialize().map(GlobConfig::Many))
                .map(|m| {
                    let value: Value = m.deserialize()?;
                    glob_config_from_object(value)
                        .map_err(serde::de::Error::custom)
                })
                .deserialize(deserializer)
        }
    }

    impl<'de, T> serde::Deserialize<'de> for MergeGlobConfig<T>
    where
        T: DeserializeOwned + merge::Merge,
    {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            serde_untagged::UntaggedEnumVisitor::new()
                .string(|s| {
                    serde_json::from_value(Value::String(s.to_owned()))
                        .map(MergeGlobConfig::Single)
                        .map_err(serde::de::Error::custom)
                })
                .seq(|s| {
                    s.deserialize::<Vec<T>>().map(|v| {
                        MergeGlobConfig::Many(MergeSingleOrMany::from_vec(v))
                    })
                })
                .map(|m| {
                    let value: Value = m.deserialize()?;
                    merge_glob_config_from_object(value)
                        .map_err(serde::de::Error::custom)
                })
                .deserialize(deserializer)
        }
    }

    impl<'de, T> serde::Deserialize<'de> for MergeGlobLayer<T>
    where
        T: DeserializeOwned + merge::Merge,
    {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            serde_untagged::UntaggedEnumVisitor::new()
                .string(|s| {
                    serde_json::from_value(Value::String(s.to_owned()))
                        .map(MergeGlobLayer::Single)
                        .map_err(serde::de::Error::custom)
                })
                .seq(|s| {
                    s.deserialize::<Vec<T>>().map(|v| {
                        MergeGlobLayer::Many(MergeSingleOrMany::from_vec(v))
                    })
                })
                .map(|m| {
                    let value: Value = m.deserialize()?;
                    merge_glob_layer_from_object(value)
                        .map_err(serde::de::Error::custom)
                })
                .deserialize(deserializer)
        }
    }

    fn merge_glob_layer_from_object<T>(
        value: Value,
    ) -> Result<MergeGlobLayer<T>, String>
    where
        T: DeserializeOwned + merge::Merge,
    {
        use config_utils::Presence;

        let obj = value
            .as_object()
            .ok_or_else(|| "expected a mapping".to_string())?;
        if obj.contains_key("include") || obj.contains_key("exclude") {
            reject_unknown_keys(obj)?;
            let side =
                |key: &str| -> Result<Presence<MergeSingleOrMany<T>>, String> {
                    match obj.get(key) {
                        Some(Value::Null) => Err(format!(
                            "`{key}` cannot be null; use `replace: []` to clear it"
                        )),
                        Some(v) => serde_path_to_error::deserialize(v.clone())
                            .map(Presence::Value)
                            .map_err(|e| e.to_string()),
                        None => Ok(Presence::Absent),
                    }
                };
            Ok(MergeGlobLayer::IncludeAndExclude {
                include: side("include")?,
                exclude: side("exclude")?,
            })
        } else {
            serde_path_to_error::deserialize::<_, MergeSingleOrMany<T>>(value)
                .map(MergeGlobLayer::Many)
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use config_utils::ListConfig;
    use merge::Merge;
    use omni_config_types::{MergeSingleOrMany, SingleOrMany};

    use super::*;

    #[test]
    fn glob_config_scalar_normalizes_to_include_only() {
        let cfg: GlobConfig<String> =
            serde_json::from_str(r#""src/**""#).unwrap();
        let patterns = cfg.normalize();
        assert_eq!(patterns.include, vec!["src/**".to_string()]);
        assert!(patterns.exclude.is_empty());
    }

    #[test]
    fn glob_config_list_normalizes_to_include_only() {
        let cfg: GlobConfig<String> =
            serde_json::from_str(r#"["a/**", "b/**"]"#).unwrap();
        let patterns = cfg.normalize();
        assert_eq!(
            patterns.include,
            vec!["a/**".to_string(), "b/**".to_string()]
        );
        assert!(patterns.exclude.is_empty());
    }

    #[test]
    fn glob_config_include_exclude_splits_both_sides() {
        let cfg: GlobConfig<String> = serde_json::from_str(
            r#"{"include": ["src/**"], "exclude": "src/gen/**"}"#,
        )
        .unwrap();
        assert_eq!(
            cfg,
            GlobConfig::IncludeAndExclude {
                include: SingleOrMany::Many(vec!["src/**".to_string()]),
                exclude: SingleOrMany::Single("src/gen/**".to_string()),
            }
        );
        let patterns = cfg.normalize();
        assert_eq!(patterns.include, vec!["src/**".to_string()]);
        assert_eq!(patterns.exclude, vec!["src/gen/**".to_string()]);
    }

    #[test]
    fn glob_config_missing_side_defaults_to_empty() {
        let cfg: GlobConfig<String> =
            serde_json::from_str(r#"{"exclude": ["gen/**"]}"#).unwrap();
        let patterns = cfg.normalize();
        assert!(patterns.include.is_empty());
        assert_eq!(patterns.exclude, vec!["gen/**".to_string()]);
    }

    #[test]
    fn glob_config_rejects_unknown_object_key() {
        let err = serde_json::from_str::<GlobConfig<String>>(
            r#"{"include": ["src/**"], "nope": ["x"]}"#,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("unknown field `nope`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn glob_config_merge_is_last_writer_wins() {
        let mut base = GlobConfig::Many(vec!["a/**".to_string()]);
        base.merge(GlobConfig::Single("b/**".to_string()));
        assert_eq!(base, GlobConfig::Single("b/**".to_string()));
    }

    #[test]
    fn glob_config_round_trips_include_exclude() {
        let cfg = GlobConfig::IncludeAndExclude {
            include: SingleOrMany::Many(vec!["src/**".to_string()]),
            exclude: SingleOrMany::Many(vec!["src/gen/**".to_string()]),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: GlobConfig<String> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn merge_glob_config_scalar_and_list_are_include_only() {
        let scalar: MergeGlobConfig<config_utils::Replace<String>> =
            serde_json::from_str(r#""src/**""#).unwrap();
        assert!(scalar.normalize().exclude.is_empty());

        let list: MergeGlobConfig<config_utils::Replace<String>> =
            serde_json::from_str(r#"["a/**", "b/**"]"#).unwrap();
        let patterns = list.normalize();
        assert_eq!(patterns.include.len(), 2);
        assert!(patterns.exclude.is_empty());
    }

    #[test]
    fn merge_glob_config_append_form_parses_to_many() {
        let cfg: MergeGlobConfig<config_utils::Replace<String>> =
            serde_json::from_str(r#"{"append": ["a/**"]}"#).unwrap();
        assert_eq!(
            cfg,
            MergeGlobConfig::Many(MergeSingleOrMany::List(ListConfig::append(
                vec![config_utils::Replace::new("a/**".to_string())]
            )))
        );
    }

    #[test]
    fn merge_glob_config_layers_each_side() {
        let mut base = MergeGlobConfig::IncludeAndExclude {
            include: Some(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("src/**".to_string()),
            ])),
            exclude: Some(MergeSingleOrMany::empty()),
        };
        let overlay = MergeGlobConfig::IncludeAndExclude {
            include: Some(MergeSingleOrMany::List(ListConfig::append(vec![
                config_utils::Replace::new("gen/**".to_string()),
            ]))),
            exclude: Some(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("dist/**".to_string()),
            ])),
        };

        base.merge(overlay);
        let patterns = base.normalize();
        assert_eq!(
            patterns.include,
            vec![
                config_utils::Replace::new("src/**".to_string()),
                config_utils::Replace::new("gen/**".to_string()),
            ]
        );
        assert_eq!(
            patterns.exclude,
            vec![config_utils::Replace::new("dist/**".to_string())]
        );
    }

    #[test]
    fn append_nothing_overlay_preserves_the_base_exclude() {
        // Layering a config-file-id prepend onto the include side must not
        // disturb the exclude side. The overlay's exclude appends nothing
        // (rather than an empty Value, which would replace and wipe it).
        let mut base = MergeGlobConfig::IncludeAndExclude {
            include: Some(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("src/**".to_string()),
            ])),
            exclude: Some(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("src/gen/**".to_string()),
            ])),
        };
        let overlay = MergeGlobConfig::IncludeAndExclude {
            include: Some(MergeSingleOrMany::List(ListConfig::prepend(vec![
                config_utils::Replace::new("id".to_string()),
            ]))),
            exclude: Some(MergeSingleOrMany::List(ListConfig::append(
                Vec::new(),
            ))),
        };

        base.merge(overlay);
        let patterns = base.normalize();
        assert_eq!(
            patterns.include,
            vec![
                config_utils::Replace::new("id".to_string()),
                config_utils::Replace::new("src/**".to_string()),
            ]
        );
        assert_eq!(
            patterns.exclude,
            vec![config_utils::Replace::new("src/gen/**".to_string())]
        );
    }

    #[test]
    fn merge_glob_config_folds_cross_variant_many_into_include() {
        let mut base =
            MergeGlobConfig::Many(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("src/**".to_string()),
            ]));
        let overlay = MergeGlobConfig::IncludeAndExclude {
            include: Some(MergeSingleOrMany::List(ListConfig::append(vec![
                config_utils::Replace::new("gen/**".to_string()),
            ]))),
            exclude: Some(MergeSingleOrMany::from_vec(vec![
                config_utils::Replace::new("dist/**".to_string()),
            ])),
        };

        base.merge(overlay);
        let patterns = base.normalize();
        assert_eq!(
            patterns.include,
            vec![
                config_utils::Replace::new("src/**".to_string()),
                config_utils::Replace::new("gen/**".to_string()),
            ]
        );
        assert_eq!(
            patterns.exclude,
            vec![config_utils::Replace::new("dist/**".to_string())]
        );
    }

    type G = MergeGlobConfig<config_utils::Replace<String>>;

    fn r(s: &str) -> config_utils::Replace<String> {
        config_utils::Replace::new(s.to_string())
    }

    fn layered(
        base: &str,
        overlay: &str,
    ) -> GlobPatterns<config_utils::Replace<String>> {
        let mut base: G = serde_json::from_str(base).unwrap();
        base.merge(serde_json::from_str(overlay).unwrap());
        base.normalize()
    }

    const BASE: &str = r#"{"include": ["src/**"], "exclude": ["src/gen/**"]}"#;

    #[test]
    fn include_only_child_keeps_parent_exclude() {
        let p = layered(BASE, r#"{"include": {"append": ["package.json"]}}"#);
        assert_eq!(p.include, vec![r("src/**"), r("package.json")]);
        assert_eq!(p.exclude, vec![r("src/gen/**")]);
    }

    #[test]
    fn exclude_only_child_keeps_parent_include() {
        let p = layered(BASE, r#"{"exclude": {"append": ["tmp/**"]}}"#);
        assert_eq!(p.include, vec![r("src/**")]);
        assert_eq!(p.exclude, vec![r("src/gen/**"), r("tmp/**")]);
    }

    #[test]
    fn explicit_empty_clears_only_that_side() {
        let p = layered(BASE, r#"{"exclude": []}"#);
        assert_eq!(p.include, vec![r("src/**")]);
        assert!(p.exclude.is_empty());

        let p = layered(BASE, r#"{"include": []}"#);
        assert!(p.include.is_empty());
        assert_eq!(p.exclude, vec![r("src/gen/**")]);
    }

    #[test]
    fn append_nothing_is_an_identity_operation() {
        let p = layered(BASE, r#"{"include": {"append": []}}"#);
        assert_eq!(p.include, vec![r("src/**")]);
        assert_eq!(p.exclude, vec![r("src/gen/**")]);
    }

    #[test]
    fn omitted_side_is_not_serialized() {
        let cfg: G = serde_json::from_str(r#"{"include": ["a/**"]}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&cfg).unwrap(),
            r#"{"include":["a/**"]}"#
        );
    }

    type Layer = MergeGlobLayer<config_utils::Replace<String>>;

    #[test]
    fn layer_sides_keep_presence_and_reject_null() {
        let absent: Layer =
            serde_json::from_str(r#"{"exclude": ["x"]}"#).unwrap();
        assert!(matches!(
            absent,
            MergeGlobLayer::IncludeAndExclude {
                include: config_utils::Presence::Absent,
                exclude: config_utils::Presence::Value(_)
            }
        ));
        assert!(serde_json::from_str::<Layer>(r#"{"include": null}"#).is_err());
        assert!(serde_json::from_str::<Layer>(r#"{"exclude": null}"#).is_err());
    }

    #[test]
    fn layer_bare_append_keeps_the_other_side() {
        let base: Layer = serde_json::from_str(BASE).unwrap();
        let overlay: Layer =
            serde_json::from_str(r#"{"append": ["extra/**"]}"#).unwrap();
        let mut base = base;
        base.merge(overlay);
        let patterns = base.normalize();
        assert_eq!(patterns.include.len(), 2);
        assert_eq!(patterns.exclude, vec![r("src/gen/**")]);
    }

    #[test]
    fn layer_replace_clears_only_its_side() {
        let mut base: Layer = serde_json::from_str(BASE).unwrap();
        base.merge(
            serde_json::from_str(r#"{"include": {"replace": []}}"#).unwrap(),
        );
        let patterns = base.normalize();
        assert!(patterns.include.is_empty());
        assert_eq!(patterns.exclude, vec![r("src/gen/**")]);
    }
}
