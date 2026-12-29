//! `.xlsm` のマクロ（VBA）を読み、手続きごとの説明と流れ図にする（N9）。
//! 読むだけで、実行も書き換えもしない。

mod chart;
mod project;
mod source;
mod steps;
mod svg;
mod words;

pub use chart::{Chart, Edge, Node, NodeKind};
pub use project::{Error, Module, ModuleKind, Project, read};
pub use steps::{Procedure, Story};
