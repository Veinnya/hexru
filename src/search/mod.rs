//! Pattern search over a document snapshot.

mod pattern;
mod scan;

pub use pattern::{Pattern, PatternError, matches_in, parse};
pub use scan::{Direction, Scan, ScanEvent, start};
