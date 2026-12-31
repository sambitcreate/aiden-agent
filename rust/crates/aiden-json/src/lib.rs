//! JSON exactly as Aiden's TypeScript reads and writes it (master plan 4.3).
//!
//! - [`Value`] is JavaScript's JSON model: numbers are `f64`, objects keep JavaScript's own key
//!   order ([`Object`]: array-index keys ascending first, then insertion order), and strings are
//!   [`JsString`], which keeps lone UTF-16 surrogates that `JSON.parse` accepts.
//! - [`parse`] is `JSON.parse`: strict grammar, duplicate keys keep the first position and the
//!   last value, `\uD800`-style lone surrogate escapes are kept.
//! - [`to_string`] / [`to_string_pretty`] are byte-identical to `JSON.stringify(v)` and
//!   `JSON.stringify(v, null, 2)`: ECMAScript number formatting (`ryu-js`), `-0` as `0`,
//!   non-finite numbers as `null`, lowercase `\u00XX` escapes and `\udXXX` for lone surrogates.
//! - [`js_to_fixed`], [`js_round`] and [`js_number_to_string`] are `Number.prototype.toFixed`,
//!   `Math.round` and `String(n)`.
//! - [`bounded`] ports `main/services/bounded-json.ts`; [`guards`] ports `main/shared/guards.ts`.
//! - [`schema`] writes the JSON Schema pieces TypeBox gives main's tool declarations.
//! - [`from_value`] / [`to_value`] convert between [`Value`] and serde types without losing lone
//!   surrogates in [`JsString`] fields (also through `#[serde(flatten)]`).

#![forbid(unsafe_code)]

pub mod bounded;
pub mod guards;
mod number;
mod object;
mod parse;
pub mod schema;
mod serde_impl;
mod string;
mod stringify;
mod value;

pub use number::{js_number_to_string, js_round, js_to_fixed};
pub use object::Object;
pub use parse::{ParseError, parse, parse_bytes, parse_bytes_keeping, parse_with_max_depth};
pub use serde_impl::{Error, from_value, from_value_ref, to_value};
pub use string::JsString;
pub use stringify::{to_string, to_string_indent, to_string_pretty};
pub use value::Value;

/// Build a [`Value`] with `serde_json::json!` syntax (keys and values converted through
/// [`Value::from`]).
#[macro_export]
macro_rules! json {
    ($($tt:tt)+) => {
        $crate::Value::from($crate::__private::serde_json::json!($($tt)+))
    };
}

#[doc(hidden)]
pub mod __private {
    pub use serde_json;
}
