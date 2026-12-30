//! xlsx の読み書き。
//!
//! 元のファイルの部品をそのまま残し、変えたセルと、行・列・シートの動いた先だけを書き直す。

mod adjust;
mod blocks;
mod cells;
mod chart;
mod color;
mod figure;
mod formula;
mod note;
mod package;
mod pivot;
mod print;
mod read;
mod sheet;
mod styles;
mod write;
mod xml;

pub use package::Bytes;
pub use read::{Opened, Template, open};
pub use write::{save, save_backup};
