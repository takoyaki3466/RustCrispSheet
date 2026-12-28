//! ブック・計算・履歴。画面と入出力には依存しない。

pub mod address;
pub mod book;
pub mod date;
pub mod explain;
pub mod functions;
mod history;
pub mod input;
pub mod value;

pub use address::{Axis, Pos};
pub use book::{Book, Cell, EditError};
pub use input::ColumnKind;
pub use value::{Content, ErrorKind, Value};
