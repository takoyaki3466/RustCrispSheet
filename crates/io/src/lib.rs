//! xlsx・CSV の読み書き、控えと復元。

pub mod backup;
pub mod csv;
pub mod diff;
pub mod error;
pub mod file;
pub mod journal;
mod lines;
pub mod merge;
pub mod presence;
pub mod side;
pub mod text;
pub mod versions;
pub mod xlsx;

pub use error::{Error, Result, Watch};
pub use file::{Document, Kind};
