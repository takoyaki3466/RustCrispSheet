//! セルの値と中身。

use std::fmt;
use std::sync::Arc;

use formualizer::common::{ExcelErrorKind, LiteralValue};

use crate::date;

pub use formualizer::common::ExcelErrorKind as ErrorKind;

/// 計算した後の値。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(ErrorKind),
}

/// セルに入っているもの。数式は `=` から始まる。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Content {
    #[default]
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(ErrorKind),
    Formula(String),
    /// 計算できないため、読み込んだときの結果のまま残している数式。
    /// 今の書き方は [`crate::Book::formula`] で得る。
    Kept(Arc<Kept>),
}

/// 計算できない数式と、ファイルに残っていた結果。
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    /// 読み込んだときの数式。
    pub text: String,
    pub value: Value,
    /// 計算できない理由。
    pub reason: String,
    /// `text` を書いた時点の、構造の変更の数と、シートの番号。
    pub(crate) since: usize,
    pub(crate) home: usize,
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Empty => Ok(()),
            Value::Number(number) => write!(f, "{number}"),
            Value::Text(text) => f.write_str(text),
            Value::Bool(on) => f.write_str(if *on { "TRUE" } else { "FALSE" }),
            Value::Error(kind) => write!(f, "{kind}"),
        }
    }
}

impl From<LiteralValue> for Value {
    fn from(value: LiteralValue) -> Self {
        use chrono::{Datelike as _, Timelike as _};
        let whole = |day: chrono::NaiveDate| {
            date::serial(day.year().into(), day.month().into(), day.day().into())
                .map_or(0., |serial| serial as f64)
        };
        let part = |time: chrono::NaiveTime| f64::from(time.num_seconds_from_midnight()) / 86_400.;
        match value {
            LiteralValue::Empty | LiteralValue::Pending => Value::Empty,
            LiteralValue::Int(number) => Value::Number(number as f64),
            LiteralValue::Number(number) => Value::Number(number),
            LiteralValue::Text(text) => Value::Text(text),
            LiteralValue::Boolean(on) => Value::Bool(on),
            LiteralValue::Error(error) => Value::Error(error.kind),
            LiteralValue::Date(day) => Value::Number(whole(day)),
            LiteralValue::DateTime(at) => Value::Number(whole(at.date()) + part(at.time())),
            LiteralValue::Time(time) => Value::Number(part(time)),
            LiteralValue::Duration(length) => {
                Value::Number(length.num_milliseconds() as f64 / 86_400_000.)
            }
            LiteralValue::Array(rows) => rows
                .into_iter()
                .next()
                .and_then(|row| row.into_iter().next())
                .map_or(Value::Empty, Value::from),
        }
    }
}

impl From<&Value> for LiteralValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Empty => LiteralValue::Empty,
            Value::Number(number) => LiteralValue::Number(*number),
            Value::Text(text) => LiteralValue::Text(text.clone()),
            Value::Bool(on) => LiteralValue::Boolean(*on),
            Value::Error(kind) => LiteralValue::Error(formualizer::common::ExcelError::new(*kind)),
        }
    }
}

impl From<Value> for Content {
    fn from(value: Value) -> Self {
        match value {
            Value::Empty => Content::Empty,
            Value::Number(number) => Content::Number(number),
            Value::Text(text) => Content::Text(text),
            Value::Bool(on) => Content::Bool(on),
            Value::Error(kind) => Content::Error(kind),
        }
    }
}

impl Content {
    /// 数式でないセルの値。計算できない数式では、残してある結果。
    pub(crate) fn plain(&self) -> Value {
        match self {
            Self::Number(number) => Value::Number(*number),
            Self::Text(text) => Value::Text(text.clone()),
            Self::Bool(on) => Value::Bool(*on),
            Self::Error(kind) => Value::Error(*kind),
            Self::Kept(kept) => kept.value.clone(),
            Self::Empty | Self::Formula(_) => Value::Empty,
        }
    }

    /// 数式以外を、エンジンに渡す値にする。
    pub(crate) fn literal(&self) -> LiteralValue {
        match self {
            Content::Empty | Content::Formula(_) => LiteralValue::Empty,
            Content::Kept(kept) => (&kept.value).into(),
            Content::Number(number) => LiteralValue::Number(*number),
            Content::Text(text) => LiteralValue::Text(text.clone()),
            Content::Bool(on) => LiteralValue::Boolean(*on),
            Content::Error(kind) => {
                LiteralValue::Error(formualizer::common::ExcelError::new(*kind))
            }
        }
    }
}

/// 利用者に見せる、エラーの短い名前。
pub(crate) fn error_title(kind: ExcelErrorKind) -> &'static str {
    match kind {
        ExcelErrorKind::Div => "0で割っています",
        ExcelErrorKind::Name => "名前が見つかりません",
        ExcelErrorKind::Value => "値の種類が合いません",
        ExcelErrorKind::Ref => "参照先がなくなっています",
        ExcelErrorKind::Na => "探している値が見つかりません",
        ExcelErrorKind::Num => "数値が扱える範囲を外れています",
        ExcelErrorKind::Null => "2つの範囲に重なりがありません",
        ExcelErrorKind::Spill => "結果を広げる場所がありません",
        ExcelErrorKind::Calc => "計算の結果が空です",
        ExcelErrorKind::Circ => "数式が自分自身を参照しています",
        ExcelErrorKind::NImpl => "まだ対応していない機能です",
        ExcelErrorKind::Cancelled => "計算を中止しました",
        _ => "計算できません",
    }
}
