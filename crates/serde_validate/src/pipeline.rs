//! Generated `serde(with)` modules for validators and adapters.
//!
//! The user-facing macros are [`crate::declare_adapter!`],
//! [`crate::declare_pipeline!`], [`crate::declare_generic_adapter!`] and
//! [`crate::declare_generic_pipeline!`]. The `__serde_validate_*` macros are
//! implementation details.

#[doc(hidden)]
#[macro_export]
macro_rules! __serde_validate_declare_value_pipeline {
    ($module:ident, $target:ty, $short:literal, [$($stage:ty),* $(,)?]) => {
        pub mod $module {
            #[allow(unused_imports)]
            use super::*;

            pub struct Validator;

            impl $crate::Validate<$target> for Validator {
                fn validate(value: &$target) -> ::core::result::Result<(), ::std::string::String> {
                    let mut errors: ::std::vec::Vec<::std::string::String> =
                        ::std::vec::Vec::new();
                    $(
                        if let Err(error) =
                            <$stage as $crate::Validate<$target>>::validate(value)
                        {
                            if $short {
                                return Err(error);
                            }
                            errors.push(error);
                        }
                    )*
                    if errors.is_empty() {
                        Ok(())
                    } else {
                        Err(errors.join("; "))
                    }
                }
            }

            pub fn serialize<S>(
                value: &$target,
                serializer: S,
            ) -> ::core::result::Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                serde::Serialize::serialize(value, serializer)
            }

            pub fn deserialize<'de, D>(
                deserializer: D,
            ) -> ::core::result::Result<$target, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                <Validator as $crate::Adapter<$target>>::deserialize(deserializer)
            }

            pub mod option {
                #[allow(unused_imports)]
                use super::*;

                pub fn serialize<S>(
                    value: &::core::option::Option<$target>,
                    serializer: S,
                ) -> ::core::result::Result<S::Ok, S::Error>
                where
                    S: serde::Serializer,
                {
                    <$crate::OptionAdapter<Validator> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::serialize(value, serializer)
                }

                pub fn deserialize<'de, D>(
                    deserializer: D,
                ) -> ::core::result::Result<::core::option::Option<$target>, D::Error>
                where
                    D: serde::Deserializer<'de>,
                {
                    <$crate::OptionAdapter<Validator> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::deserialize(deserializer)
                }
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __serde_validate_declare_adapter_pipeline {
    ($module:ident, $target:ty, $adapter:ty, $short:literal, [$($stage:ty),* $(,)?]) => {
        pub mod $module {
            #[allow(unused_imports)]
            use super::*;

            pub struct Validator;

            impl $crate::Adapter<$target> for Validator {
                fn serialize<S>(
                    value: &$target,
                    serializer: S,
                ) -> ::core::result::Result<S::Ok, S::Error>
                where
                    S: serde::Serializer,
                {
                    <$adapter as $crate::Adapter<$target>>::serialize(
                        value, serializer,
                    )
                }

                fn deserialize<'de, D>(
                    deserializer: D,
                ) -> ::core::result::Result<$target, D::Error>
                where
                    D: serde::Deserializer<'de>,
                {
                    let value = <$adapter as $crate::Adapter<$target>>::deserialize(
                        deserializer,
                    )?;
                    let mut errors: ::std::vec::Vec<::std::string::String> =
                        ::std::vec::Vec::new();
                    $(
                        if let Err(error) =
                            <$stage as $crate::Validate<$target>>::validate(&value)
                        {
                            if $short {
                                return Err(serde::de::Error::custom(error));
                            }
                            errors.push(error);
                        }
                    )*
                    if errors.is_empty() {
                        Ok(value)
                    } else {
                        Err(serde::de::Error::custom(errors.join("; ")))
                    }
                }
            }

            pub fn serialize<S>(
                value: &$target,
                serializer: S,
            ) -> ::core::result::Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                <Validator as $crate::Adapter<$target>>::serialize(value, serializer)
            }

            pub fn deserialize<'de, D>(
                deserializer: D,
            ) -> ::core::result::Result<$target, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                <Validator as $crate::Adapter<$target>>::deserialize(deserializer)
            }

            pub mod option {
                #[allow(unused_imports)]
                use super::*;

                pub fn serialize<S>(
                    value: &::core::option::Option<$target>,
                    serializer: S,
                ) -> ::core::result::Result<S::Ok, S::Error>
                where
                    S: serde::Serializer,
                {
                    <$crate::OptionAdapter<Validator> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::serialize(value, serializer)
                }

                pub fn deserialize<'de, D>(
                    deserializer: D,
                ) -> ::core::result::Result<::core::option::Option<$target>, D::Error>
                where
                    D: serde::Deserializer<'de>,
                {
                    <$crate::OptionAdapter<Validator> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::deserialize(deserializer)
                }
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __serde_validate_declare_generic_adapter_module {
    ($module:ident, [$($generic:ident),+], $target:ty, $adapter:ty, { $($bounds:tt)* }) => {
        pub mod $module {
            #[allow(unused_imports)]
            use super::*;

            pub fn serialize<__S, $($generic),+>(
                value: &$target,
                serializer: __S,
            ) -> ::core::result::Result<__S::Ok, __S::Error>
            where
                __S: serde::Serializer,
                $($bounds)*
            {
                <$adapter as $crate::Adapter<$target>>::serialize(value, serializer)
            }

            pub fn deserialize<'de, __D, $($generic),+>(
                deserializer: __D,
            ) -> ::core::result::Result<$target, __D::Error>
            where
                __D: serde::Deserializer<'de>,
                $($bounds)*
            {
                <$adapter as $crate::Adapter<$target>>::deserialize(deserializer)
            }

            pub mod option {
                #[allow(unused_imports)]
                use super::*;

                pub fn serialize<__S, $($generic),+>(
                    value: &::core::option::Option<$target>,
                    serializer: __S,
                ) -> ::core::result::Result<__S::Ok, __S::Error>
                where
                    __S: serde::Serializer,
                    $($bounds)*
                {
                    <$crate::OptionAdapter<$adapter> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::serialize(value, serializer)
                }

                pub fn deserialize<'de, __D, $($generic),+>(
                    deserializer: __D,
                ) -> ::core::result::Result<::core::option::Option<$target>, __D::Error>
                where
                    __D: serde::Deserializer<'de>,
                    $($bounds)*
                {
                    <$crate::OptionAdapter<$adapter> as $crate::Adapter<
                        ::core::option::Option<$target>,
                    >>::deserialize(deserializer)
                }
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __serde_validate_declare_generic_value_pipeline {
    ($module:ident, [$($generic:ident),+], $target:ty, $short:literal, [$($stage:ty),* $(,)?], { $($bounds:tt)* }) => {
        pub mod $module {
            #[allow(unused_imports)]
            use super::*;

            fn validate<$($generic),+>(value: &$target) -> ::core::result::Result<(), ::std::string::String>
            where
                $($bounds)*
            {
                let mut errors: ::std::vec::Vec<::std::string::String> =
                    ::std::vec::Vec::new();
                $(
                    if let Err(error) =
                        <$stage as $crate::Validate<$target>>::validate(value)
                    {
                        if $short {
                            return Err(error);
                        }
                        errors.push(error);
                    }
                )*
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("; "))
                }
            }

            pub fn serialize<__S, $($generic),+>(
                value: &$target,
                serializer: __S,
            ) -> ::core::result::Result<__S::Ok, __S::Error>
            where
                __S: serde::Serializer,
                $($bounds)*
            {
                serde::Serialize::serialize(value, serializer)
            }

            pub fn deserialize<'de, __D, $($generic),+>(
                deserializer: __D,
            ) -> ::core::result::Result<$target, __D::Error>
            where
                __D: serde::Deserializer<'de>,
                $($bounds)*
            {
                let value =
                    <$target as serde::Deserialize<'de>>::deserialize(deserializer)?;
                validate::<$($generic),+>(&value)
                    .map_err(serde::de::Error::custom)?;
                Ok(value)
            }

            pub mod option {
                #[allow(unused_imports)]
                use super::*;

                pub fn serialize<__S, $($generic),+>(
                    value: &::core::option::Option<$target>,
                    serializer: __S,
                ) -> ::core::result::Result<__S::Ok, __S::Error>
                where
                    __S: serde::Serializer,
                    $($bounds)*
                {
                    struct __SerializeSome<'a, $($generic),+>(
                        &'a $target,
                        ::core::marker::PhantomData<($($generic),+)>,
                    );

                    impl<'a, $($generic),+> serde::Serialize
                        for __SerializeSome<'a, $($generic),+>
                    where
                        $($bounds)*
                    {
                        fn serialize<__S2>(
                            &self,
                            serializer: __S2,
                        ) -> ::core::result::Result<__S2::Ok, __S2::Error>
                        where
                            __S2: serde::Serializer,
                        {
                            super::serialize::<__S2, $($generic),+>(
                                self.0, serializer,
                            )
                        }
                    }

                    match value {
                        Some(value) => serializer.serialize_some(
                            &__SerializeSome::<$($generic),+>(
                                value,
                                ::core::marker::PhantomData,
                            ),
                        ),
                        None => serializer.serialize_none(),
                    }
                }

                pub fn deserialize<'de, __D, $($generic),+>(
                    deserializer: __D,
                ) -> ::core::result::Result<::core::option::Option<$target>, __D::Error>
                where
                    __D: serde::Deserializer<'de>,
                    $($bounds)*
                {
                    struct __Visitor<$($generic),+>(
                        ::core::marker::PhantomData<($($generic),+)>,
                    );

                    impl<'de, $($generic),+> serde::de::Visitor<'de>
                        for __Visitor<$($generic),+>
                    where
                        $($bounds)*
                    {
                        type Value = ::core::option::Option<$target>;

                        fn expecting(
                            &self,
                            f: &mut ::core::fmt::Formatter<'_>,
                        ) -> ::core::fmt::Result {
                            f.write_str("option")
                        }

                        fn visit_none<__E>(self) -> ::core::result::Result<Self::Value, __E> {
                            Ok(None)
                        }

                        fn visit_unit<__E>(self) -> ::core::result::Result<Self::Value, __E> {
                            Ok(None)
                        }

                        fn visit_some<__D2>(
                            self,
                            deserializer: __D2,
                        ) -> ::core::result::Result<Self::Value, __D2::Error>
                        where
                            __D2: serde::Deserializer<'de>,
                        {
                            super::deserialize::<__D2, $($generic),+>(deserializer)
                                .map(Some)
                        }
                    }

                    deserializer.deserialize_option(
                        __Visitor::<$($generic),+>(::core::marker::PhantomData),
                    )
                }
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __serde_validate_declare_generic_adapter_pipeline {
    ($module:ident, [$($generic:ident),+], $target:ty, $adapter:ty, $short:literal, [$($stage:ty),* $(,)?], { $($bounds:tt)* }) => {
        pub mod $module {
            #[allow(unused_imports)]
            use super::*;

            fn validate<$($generic),+>(value: &$target) -> ::core::result::Result<(), ::std::string::String>
            where
                $($bounds)*
            {
                let mut errors: ::std::vec::Vec<::std::string::String> =
                    ::std::vec::Vec::new();
                $(
                    if let Err(error) =
                        <$stage as $crate::Validate<$target>>::validate(value)
                    {
                        if $short {
                            return Err(error);
                        }
                        errors.push(error);
                    }
                )*
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("; "))
                }
            }

            pub fn serialize<__S, $($generic),+>(
                value: &$target,
                serializer: __S,
            ) -> ::core::result::Result<__S::Ok, __S::Error>
            where
                __S: serde::Serializer,
                $($bounds)*
            {
                <$adapter as $crate::Adapter<$target>>::serialize(value, serializer)
            }

            pub fn deserialize<'de, __D, $($generic),+>(
                deserializer: __D,
            ) -> ::core::result::Result<$target, __D::Error>
            where
                __D: serde::Deserializer<'de>,
                $($bounds)*
            {
                let value = <$adapter as $crate::Adapter<$target>>::deserialize(
                    deserializer,
                )?;
                validate::<$($generic),+>(&value)
                    .map_err(serde::de::Error::custom)?;
                Ok(value)
            }

            pub mod option {
                #[allow(unused_imports)]
                use super::*;

                pub fn serialize<__S, $($generic),+>(
                    value: &::core::option::Option<$target>,
                    serializer: __S,
                ) -> ::core::result::Result<__S::Ok, __S::Error>
                where
                    __S: serde::Serializer,
                    $($bounds)*
                {
                    struct __SerializeSome<'a, $($generic),+>(
                        &'a $target,
                        ::core::marker::PhantomData<($($generic),+)>,
                    );

                    impl<'a, $($generic),+> serde::Serialize
                        for __SerializeSome<'a, $($generic),+>
                    where
                        $($bounds)*
                    {
                        fn serialize<__S2>(
                            &self,
                            serializer: __S2,
                        ) -> ::core::result::Result<__S2::Ok, __S2::Error>
                        where
                            __S2: serde::Serializer,
                        {
                            super::serialize::<__S2, $($generic),+>(
                                self.0, serializer,
                            )
                        }
                    }

                    match value {
                        Some(value) => serializer.serialize_some(
                            &__SerializeSome::<$($generic),+>(
                                value,
                                ::core::marker::PhantomData,
                            ),
                        ),
                        None => serializer.serialize_none(),
                    }
                }

                pub fn deserialize<'de, __D, $($generic),+>(
                    deserializer: __D,
                ) -> ::core::result::Result<::core::option::Option<$target>, __D::Error>
                where
                    __D: serde::Deserializer<'de>,
                    $($bounds)*
                {
                    struct __Visitor<$($generic),+>(
                        ::core::marker::PhantomData<($($generic),+)>,
                    );

                    impl<'de, $($generic),+> serde::de::Visitor<'de>
                        for __Visitor<$($generic),+>
                    where
                        $($bounds)*
                    {
                        type Value = ::core::option::Option<$target>;

                        fn expecting(
                            &self,
                            f: &mut ::core::fmt::Formatter<'_>,
                        ) -> ::core::fmt::Result {
                            f.write_str("option")
                        }

                        fn visit_none<__E>(self) -> ::core::result::Result<Self::Value, __E> {
                            Ok(None)
                        }

                        fn visit_unit<__E>(self) -> ::core::result::Result<Self::Value, __E> {
                            Ok(None)
                        }

                        fn visit_some<__D2>(
                            self,
                            deserializer: __D2,
                        ) -> ::core::result::Result<Self::Value, __D2::Error>
                        where
                            __D2: serde::Deserializer<'de>,
                        {
                            super::deserialize::<__D2, $($generic),+>(deserializer)
                                .map(Some)
                        }
                    }

                    deserializer.deserialize_option(
                        __Visitor::<$($generic),+>(::core::marker::PhantomData),
                    )
                }
            }
        }
    };
}

/// Generate a `serde(with)` module for one [`crate::Adapter`].
///
/// ```ignore
/// declare_adapter! {
///     module: strict_value,
///     target: Value,
///     adapter: StrictJsonAdapter,
/// }
/// ```
#[macro_export]
macro_rules! declare_adapter {
    (
        module: $module:ident,
        target: $target:ty,
        adapter: $adapter:ty $(,)?
    ) => {
        $crate::__serde_validate_declare_adapter_pipeline!(
            $module,
            $target,
            $adapter,
            true,
            []
        );
    };
}

/// Generate a `serde(with)` module for a value pipeline.
///
/// Omitted `short_circuits` means `true`; `false` runs every stage and joins
/// errors with `"; "`. An optional `adapter:` stage runs before the value
/// stages.
#[macro_export]
macro_rules! declare_pipeline {
    (
        module: $module:ident,
        target: $target:ty,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_value_pipeline!(
            $module, $target, true, [$($stage),*]
        );
    };
    (
        module: $module:ident,
        target: $target:ty,
        short_circuits: $short:literal,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_value_pipeline!(
            $module, $target, $short, [$($stage),*]
        );
    };
    (
        module: $module:ident,
        target: $target:ty,
        adapter: $adapter:ty,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_adapter_pipeline!(
            $module, $target, $adapter, true, [$($stage),*]
        );
    };
    (
        module: $module:ident,
        target: $target:ty,
        adapter: $adapter:ty,
        short_circuits: $short:literal,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_adapter_pipeline!(
            $module, $target, $adapter, $short, [$($stage),*]
        );
    };
}

/// Generate a reusable generic `serde(with)` adapter module.
///
/// Every type parameter must appear in `target`; serde infers them from the
/// field type. `bounds:` must make `target` implement `Serialize` and
/// `DeserializeOwned`.
#[macro_export]
macro_rules! declare_generic_adapter {
    (
        module: $module:ident,
        generics: [$($generic:ident),+ $(,)?],
        target: $target:ty,
        adapter: $adapter:ty,
        bounds: { $($bounds:tt)* } $(,)?
    ) => {
        $crate::__serde_validate_declare_generic_adapter_module!(
            $module, [$($generic),+], $target, $adapter, { $($bounds)* }
        );
    };
}

/// Generate a reusable generic `serde(with)` value pipeline.
///
/// Every type parameter must appear in `target`; stage-only parameters are not
/// supported. `short_circuits` follows [`declare_pipeline!`].
#[macro_export]
macro_rules! declare_generic_pipeline {
    (
        module: $module:ident,
        generics: [$($generic:ident),+ $(,)?],
        target: $target:ty,
        bounds: { $($bounds:tt)* },
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_generic_value_pipeline!(
            $module,
            [$($generic),+],
            $target,
            true,
            [$($stage),*],
            { $($bounds)* }
        );
    };
    (
        module: $module:ident,
        generics: [$($generic:ident),+ $(,)?],
        target: $target:ty,
        bounds: { $($bounds:tt)* },
        short_circuits: $short:literal,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_generic_value_pipeline!(
            $module,
            [$($generic),+],
            $target,
            $short,
            [$($stage),*],
            { $($bounds)* }
        );
    };
    (
        module: $module:ident,
        generics: [$($generic:ident),+ $(,)?],
        target: $target:ty,
        adapter: $adapter:ty,
        bounds: { $($bounds:tt)* },
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_generic_adapter_pipeline!(
            $module,
            [$($generic),+],
            $target,
            $adapter,
            true,
            [$($stage),*],
            { $($bounds)* }
        );
    };
    (
        module: $module:ident,
        generics: [$($generic:ident),+ $(,)?],
        target: $target:ty,
        adapter: $adapter:ty,
        bounds: { $($bounds:tt)* },
        short_circuits: $short:literal,
        stages: [$($stage:ty),* $(,)?] $(,)?
    ) => {
        $crate::__serde_validate_declare_generic_adapter_pipeline!(
            $module,
            [$($generic),+],
            $target,
            $adapter,
            $short,
            [$($stage),*],
            { $($bounds)* }
        );
    };
}
