//! セルの値と中身。

use std::fmt;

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
    /// 数式以外を、エンジンに渡す値にする。
    pub(crate) fn literal(&self) -> LiteralValue {
        match self {
            Content::Empty | Content::Formula(_) => LiteralValue::Empty,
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
