//! xlsx・CSV の読み書き、控えと復元。

pub mod backup;
pub mod csv;
pub mod error;
pub mod file;
pub mod text;
pub mod xlsx;

pub use error::{Error, Result, Watch};
pub use file::{Document, Kind};
