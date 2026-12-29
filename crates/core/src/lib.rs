//! ブック・計算・履歴。画面と入出力には依存しない。

pub mod address;
mod arguments;
pub mod book;
pub mod chart;
pub mod combine;
pub mod condition;
pub mod date;
pub mod explain;
pub mod extras;
pub mod filter;
pub mod find;
pub mod format;
pub mod functions;
pub mod help;
mod history;
pub mod input;
pub mod layout;
pub mod load;
pub mod merged;
pub mod refs;
pub mod sizes;
pub mod sort;
pub mod style;
pub mod suggest;
pub mod track;
pub mod transfer;
pub mod validation;
pub mod value;

pub use address::{Axis, Pos};
pub use book::{Book, Cell, EditError, Used};
pub use extras::{ChartEntry, ChartId, Frozen, MergeCellsError, SheetExtras, SortExecError};
pub use input::ColumnKind;
pub use layout::{Area, Layout, Structure};
pub use sizes::Sizes;
pub use transfer::MoveError;
pub use value::{Content, ErrorKind, Kept, Value};
