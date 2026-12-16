//! Macros that give every wire type the same forward-compatibility behaviour.
//!
//! * [`id_newtype!`] — an opaque string newtype (ids, tokens, names).
//! * [`open_enum!`] — a string enum whose unknown values are preserved in a fallback variant
//!   instead of failing to decode.
//! * [`open_union!`] — an internally tagged union (`{"type": "text", …}`) whose unknown tags are
//!   preserved as the raw JSON object, so they round-trip byte-for-byte in meaning.
//!
//! The JSON Schema these macros emit marks the fallback with the `x-yaac-unknown` keyword. The
//! TypeScript generator leaves such members out of the generated unions (they cannot be typed),
//! and documents that a newer peer may send them.

/// An opaque string newtype, transparent on the wire.
macro_rules! id_newtype {
    ($(#[doc = $doc:literal])* $name:ident) => {
        $(#[doc = $doc])*
        #[derive(
            Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default,
            ::serde::Serialize, ::serde::Deserialize, ::schemars::JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// Wraps a string.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }
            /// The wire string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
            /// Unwraps into the wire string.
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl ::std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
    };
}

/// A string enum that keeps values it does not know.
///
/// ```ignore
/// open_enum! {
///     /// Doc.
///     pub enum ThreadState fallback Unknown {
///         /// Doc.
///         Idle = "idle",
///     }
/// }
/// ```
///
/// The fallback variant holds the unknown wire string. `from_wire` always prefers a known
/// variant, so decoding never produces the fallback for a known string.
macro_rules! open_enum {
    (
        $(#[doc = $doc:literal])*
        pub enum $name:ident fallback $fallback:ident {
            $(
                $(#[doc = $vdoc:literal])*
                $variant:ident = $wire:literal
            ),+ $(,)?
        }
    ) => {
        $(#[doc = $doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $(
                $(#[doc = $vdoc])*
                $variant,
            )+
            /// A value this build does not know. Kept as sent, so it round-trips.
            $fallback(String),
        }

        impl $name {
            /// Every value this build knows, in declaration order.
            pub const KNOWN: &'static [$name] = &[$($name::$variant),+];

            /// The wire string.
            pub fn as_str(&self) -> &str {
                match self {
                    $($name::$variant => $wire,)+
                    $name::$fallback(other) => other.as_str(),
                }
            }

            /// Decodes a wire string. Never fails: unknown strings become the fallback variant.
            pub fn from_wire(value: &str) -> Self {
                match value {
                    $($wire => $name::$variant,)+
                    other => $name::$fallback(other.to_owned()),
                }
            }

            /// Whether this build knows the value.
            pub fn is_known(&self) -> bool {
                !matches!(self, $name::$fallback(_))
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = ::std::convert::Infallible;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self::from_wire(s))
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self::from_wire(value)
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct V;
                impl ::serde::de::Visitor<'_> for V {
                    type Value = $name;
                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str("a string")
                    }
                    fn visit_str<E: ::serde::de::Error>(self, v: &str) -> Result<$name, E> {
                        Ok($name::from_wire(v))
                    }
                }
                deserializer.deserialize_str(V)
            }
        }

        impl ::schemars::JsonSchema for $name {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }
            fn json_schema(_: &mut ::schemars::SchemaGenerator) -> ::schemars::Schema {
                let description = $crate::macros::doc_text(concat!($($doc, "\n"),*));
                let mut schema = ::schemars::json_schema!({
                    "anyOf": [
                        { "type": "string", "enum": [$($wire),+] },
                        { "type": "string", "x-yaac-unknown": true }
                    ]
                });
                if !description.is_empty() {
                    schema.insert("description".into(), description.into());
                }
                schema
            }
        }
    };
}

/// An internally tagged union that keeps variants it does not know.
///
/// ```ignore
/// open_union! {
///     /// Doc.
///     pub enum InputPart tag "type" {
///         /// Doc.
///         Text(TextPart) = "text",
///     }
/// }
/// ```
///
/// Each known variant wraps a struct that serialises as a JSON object; the tag is added on
/// encode and ignored by the struct on decode. An unknown tag decodes into
/// `Unknown(UnknownVariant)`, which re-encodes to exactly the object received.
macro_rules! open_union {
    (
        $(#[doc = $doc:literal])*
        pub enum $name:ident tag $tag:literal {
            $(
                $(#[doc = $vdoc:literal])*
                $variant:ident($body:ty) = $wire:literal
            ),+ $(,)?
        }
    ) => {
        $(#[doc = $doc])*
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum $name {
            $(
                $(#[doc = $vdoc])*
                $variant($body),
            )+
            /// A variant this build does not know. Kept as received, so it round-trips.
            Unknown($crate::types::UnknownVariant),
        }

        impl $name {
            /// The name of the tag field on the wire.
            pub const TAG: &'static str = $tag;
            /// Every tag value this build knows.
            pub const KNOWN_TAGS: &'static [&'static str] = &[$($wire),+];

            /// The tag value of this variant.
            pub fn tag(&self) -> &str {
                match self {
                    $($name::$variant(_) => $wire,)+
                    $name::Unknown(unknown) => unknown.tag($tag),
                }
            }

            /// Whether this build knows the variant.
            pub fn is_known(&self) -> bool {
                !matches!(self, $name::Unknown(_))
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use ::serde::ser::SerializeMap as _;
                match self {
                    $(
                        $name::$variant(body) => {
                            let mut map = serializer.serialize_map(None)?;
                            map.serialize_entry($tag, $wire)?;
                            body.serialize($crate::macros::FlatTagSerializer { map: &mut map, tag: $tag })?;
                            map.end()
                        }
                    )+
                    $name::Unknown(unknown) => {
                        let mut map = serializer.serialize_map(Some(unknown.fields.len()))?;
                        for (key, value) in &unknown.fields {
                            map.serialize_entry(key, value)?;
                        }
                        map.end()
                    }
                }
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct UnionVisitor;
                impl<'de> ::serde::de::Visitor<'de> for UnionVisitor {
                    type Value = $name;

                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str(concat!("a JSON object for ", stringify!($name)))
                    }

                    fn visit_map<A: ::serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                        use ::serde::de::Error as _;
                        let Some(first_key) = map.next_key::<::std::borrow::Cow<'de, str>>()? else {
                            return Err(A::Error::missing_field($tag));
                        };
                        if first_key == $tag {
                            let tag_val = map.next_value::<::serde_json::Value>()?;
                            let ::serde_json::Value::String(tag) = tag_val else {
                                return Err(A::Error::custom(concat!(
                                    "the `", $tag, "` field of ", stringify!($name), " must be a string"
                                )));
                            };
                            match tag.as_str() {
                                $(
                                    $wire => <$body as ::serde::Deserialize>::deserialize(
                                        ::serde::de::value::MapAccessDeserializer::new(map),
                                    )
                                    .map($name::$variant),
                                )+
                                _ => {
                                    let mut fields = ::serde_json::Map::new();
                                    fields.insert($tag.to_owned(), ::serde_json::Value::String(tag));
                                    while let Some((k, v)) = map.next_entry::<String, ::serde_json::Value>()? {
                                        fields.insert(k, v);
                                    }
                                    Ok($name::Unknown($crate::types::UnknownVariant { fields }))
                                }
                            }
                        } else {
                            let first_val = map.next_value::<::serde_json::Value>()?;
                            let mut fields = ::serde_json::Map::new();
                            fields.insert(first_key.into_owned(), first_val);
                            while let Some((k, v)) = map.next_entry::<String, ::serde_json::Value>()? {
                                fields.insert(k, v);
                            }
                            let tag = match fields.get($tag) {
                                Some(::serde_json::Value::String(tag)) => tag.clone(),
                                Some(_) => return Err(A::Error::custom(concat!(
                                    "the `", $tag, "` field of ", stringify!($name), " must be a string"
                                ))),
                                None => return Err(A::Error::missing_field($tag)),
                            };
                            match tag.as_str() {
                                $(
                                    $wire => ::serde_json::from_value(::serde_json::Value::Object(fields))
                                        .map($name::$variant)
                                        .map_err(A::Error::custom),
                                )+
                                _ => Ok($name::Unknown($crate::types::UnknownVariant { fields })),
                            }
                        }
                    }
                }
                deserializer.deserialize_map(UnionVisitor)
            }
        }

        impl ::schemars::JsonSchema for $name {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }
            fn json_schema(generator: &mut ::schemars::SchemaGenerator) -> ::schemars::Schema {
                let description = $crate::macros::doc_text(concat!($($doc, "\n"),*));
                let mut members: Vec<::serde_json::Value> = Vec::new();
                $(
                    let body = generator.subschema_for::<$body>();
                    members.push(::serde_json::json!({
                        "allOf": [
                            {
                                "type": "object",
                                "properties": { $tag: { "type": "string", "const": $wire } },
                                "required": [$tag]
                            },
                            body
                        ]
                    }));
                )+
                members.push(::serde_json::json!({
                    "type": "object",
                    "properties": { $tag: { "type": "string" } },
                    "required": [$tag],
                    "x-yaac-unknown": true
                }));
                let mut schema = ::schemars::json_schema!({ "anyOf": members });
                if !description.is_empty() {
                    schema.insert("description".into(), description.into());
                }
                schema
            }
        }
    };
}

/// Serialises an `open_union!` variant's body fields directly into an already-started
/// outer map (after the union tag has been written), avoiding an intermediate `serde_json::Value`.
pub(crate) struct FlatTagSerializer<'a, M> {
    pub(crate) map: &'a mut M,
    pub(crate) tag: &'static str,
}

pub(crate) struct FlatTagStruct<'a, M> {
    map: &'a mut M,
    tag: &'static str,
}

pub(crate) struct FlatTagMap<'a, M> {
    map: &'a mut M,
    tag: &'static str,
    skip_value: bool,
}

struct IsTagKey(&'static str);

#[derive(Debug)]
struct TagMatch;

impl std::fmt::Display for TagMatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tag match probe")
    }
}

impl std::error::Error for TagMatch {}

impl serde::ser::Error for TagMatch {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Self
    }
}

impl serde::Serializer for IsTagKey {
    type Ok = bool;
    type Error = TagMatch;
    type SerializeSeq = serde::ser::Impossible<bool, TagMatch>;
    type SerializeTuple = serde::ser::Impossible<bool, TagMatch>;
    type SerializeTupleStruct = serde::ser::Impossible<bool, TagMatch>;
    type SerializeTupleVariant = serde::ser::Impossible<bool, TagMatch>;
    type SerializeMap = serde::ser::Impossible<bool, TagMatch>;
    type SerializeStruct = serde::ser::Impossible<bool, TagMatch>;
    type SerializeStructVariant = serde::ser::Impossible<bool, TagMatch>;

    fn serialize_str(self, v: &str) -> Result<bool, TagMatch> { Ok(v == self.0) }
    fn serialize_bool(self, _: bool) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_i8(self, _: i8) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_i16(self, _: i16) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_i32(self, _: i32) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_i64(self, _: i64) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_u8(self, _: u8) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_u16(self, _: u16) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_u32(self, _: u32) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_u64(self, _: u64) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_f32(self, _: f32) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_f64(self, _: f64) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_char(self, _: char) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_bytes(self, _: &[u8]) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_none(self) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_some<T: ?Sized + serde::Serialize>(self, v: &T) -> Result<bool, TagMatch> { v.serialize(self) }
    fn serialize_unit(self) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_unit_struct(self, _: &'static str) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_unit_variant(self, _: &'static str, _: u32, v: &'static str) -> Result<bool, TagMatch> { Ok(v == self.0) }
    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(self, _: &'static str, v: &T) -> Result<bool, TagMatch> { v.serialize(self) }
    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(self, _: &'static str, _: u32, _: &'static str, _: &T) -> Result<bool, TagMatch> { Ok(false) }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, TagMatch> { Err(TagMatch) }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, TagMatch> { Err(TagMatch) }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeTupleStruct, TagMatch> { Err(TagMatch) }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeTupleVariant, TagMatch> { Err(TagMatch) }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, TagMatch> { Err(TagMatch) }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, TagMatch> { Err(TagMatch) }
    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeStructVariant, TagMatch> { Err(TagMatch) }
}

impl<M: serde::ser::SerializeMap> serde::ser::SerializeStruct for FlatTagStruct<'_, M> {
    type Ok = ();
    type Error = M::Error;

    fn serialize_field<T: ?Sized + serde::Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), M::Error> {
        if key != self.tag {
            self.map.serialize_entry(key, value)?;
        }
        Ok(())
    }

    fn end(self) -> Result<(), M::Error> {
        Ok(())
    }
}

impl<M: serde::ser::SerializeMap> serde::ser::SerializeMap for FlatTagMap<'_, M> {
    type Ok = ();
    type Error = M::Error;

    fn serialize_key<T: ?Sized + serde::Serialize>(&mut self, key: &T) -> Result<(), M::Error> {
        self.skip_value = key.serialize(IsTagKey(self.tag)).unwrap_or(false);
        if !self.skip_value {
            self.map.serialize_key(key)?;
        }
        Ok(())
    }

    fn serialize_value<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), M::Error> {
        if !self.skip_value {
            self.map.serialize_value(value)?;
        }
        Ok(())
    }

    fn serialize_entry<K: ?Sized + serde::Serialize, V: ?Sized + serde::Serialize>(&mut self, key: &K, value: &V) -> Result<(), M::Error> {
        if !key.serialize(IsTagKey(self.tag)).unwrap_or(false) {
            self.map.serialize_entry(key, value)?;
        }
        Ok(())
    }

    fn end(self) -> Result<(), M::Error> {
        Ok(())
    }
}

impl<'a, M: serde::ser::SerializeMap> serde::Serializer for FlatTagSerializer<'a, M> {
    type Ok = ();
    type Error = M::Error;
    type SerializeSeq = serde::ser::Impossible<(), M::Error>;
    type SerializeTuple = serde::ser::Impossible<(), M::Error>;
    type SerializeTupleStruct = serde::ser::Impossible<(), M::Error>;
    type SerializeTupleVariant = serde::ser::Impossible<(), M::Error>;
    type SerializeMap = FlatTagMap<'a, M>;
    type SerializeStruct = FlatTagStruct<'a, M>;
    type SerializeStructVariant = serde::ser::Impossible<(), M::Error>;

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct, M::Error> {
        Ok(FlatTagStruct { map: self.map, tag: self.tag })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, M::Error> {
        Ok(FlatTagMap { map: self.map, tag: self.tag, skip_value: false })
    }

    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(self, _name: &'static str, value: &T) -> Result<(), M::Error> {
        value.serialize(self)
    }

    fn serialize_bool(self, _: bool) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_i8(self, _: i8) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_i16(self, _: i16) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_i32(self, _: i32) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_i64(self, _: i64) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_u8(self, _: u8) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_u16(self, _: u16) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_u32(self, _: u32) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_u64(self, _: u64) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_f32(self, _: f32) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_f64(self, _: f64) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_char(self, _: char) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_str(self, _: &str) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_none(self) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_some<T: ?Sized + serde::Serialize>(self, _: &T) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_unit(self) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(self, _: &'static str, _: u32, _: &'static str, _: &T) -> Result<(), M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeTupleStruct, M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeTupleVariant, M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeStructVariant, M::Error> { Err(serde::ser::Error::custom("open_union variant must serialise as a JSON object")) }
}

/// Turns concatenated `#[doc]` lines into description text, the way rustdoc would.
pub(crate) fn doc_text(raw: &str) -> String {
    raw.lines()
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

pub(crate) use {id_newtype, open_enum, open_union};
