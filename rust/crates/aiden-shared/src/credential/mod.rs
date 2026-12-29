//! The redaction of credentials in text, in two parts that do not know each other.
//!
//! [`floor`] is main's own redactor, ported literally. [`extra`] holds the rules of this app, which read the
//! same text and only add to what main hides. [`marks`] joins both.

pub(crate) mod blocks;
pub(crate) mod carried;
pub(crate) mod extra;
pub(crate) mod floor;
pub(crate) mod marks;
pub(crate) mod pairs;
pub(crate) mod value;

#[cfg(test)]
mod tests;
