//! ブック・計算・履歴。画面と入出力には依存しない。

pub mod address;
mod arguments;
pub mod book;
pub mod date;
pub mod explain;
pub mod format;
pub mod functions;
mod history;
pub mod input;
pub mod layout;
pub mod load;
pub mod refs;
pub mod value;

pub use address::{Axis, Pos};
pub use book::{Book, Cell, EditError, Used};
pub use input::ColumnKind;
pub use layout::{Area, Layout, Structure};
pub use value::{Content, ErrorKind, Kept, Value};
