//! Capability, feature, error-code and event-type vocabularies, generated from the TS module so
//! every token is the exact wire string. Each enum (de)serializes as its string; an unknown
//! string is a deserialization error, so a request DTO fails closed on a token it does not know.

mod generated {
    include!("tokens_generated.rs");
}

pub use generated::*;

macro_rules! string_token_serde {
    ($($name:ident),* $(,)?) => {$(
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                Self::parse(&value).ok_or_else(|| {
                    serde::de::Error::custom(format!(concat!("unknown ", stringify!($name), " {}"), value))
                })
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl std::str::FromStr for $name {
            type Err = crate::ProtoError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::parse(value).ok_or_else(|| {
                    crate::ProtoError::new(format!(concat!("Unknown ", stringify!($name), " {}."), value))
                })
            }
        }
    )*};
}

string_token_serde!(Capability, FeatureToken, ErrorCode, EventType);

impl EventType {
    /// `done`, `error` and `cancelled` end a stream; every other type does not.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Cancelled)
    }
}

/// Whether `key` is an `AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS` member.
pub fn is_forbidden_wire_key(key: &str) -> bool {
    FORBIDDEN_WIRE_KEYS.contains(&key)
}
