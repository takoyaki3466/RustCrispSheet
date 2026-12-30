//! 作業中の控えを、いつ・どのブックについて取るか。画面の部品には依存しない。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use rust_crisp_sheet_io::backup::{Backups, Found, Slot};
use rust_crisp_sheet_io::{Document, Error, Result, Watch};

/// 変わったブックがないかを調べる間隔。
pub const INTERVAL: Duration = Duration::from_secs(10);

/// 編集のために控えを中止した回数が、これに届いたら、次は最後まで取る。
const PATIENCE: u32 = 3;

/// 閉じるときに、書きかけの控えが止まるのを待つ長さの上限。
const CLOSING: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Inner {
    slots: HashMap<u64, Slot>,
    /// 続けて中止した回数。
    cancelled: HashMap<u64, u32>,
    /// 裏で書いている数。
    writing: usize,
    /// 書いている間に閉じたブック。
    closed: HashSet<u64>,
    ended: bool,
}

/// 開いているブックの控え。裏の処理からも使う。
#[derive(Clone)]
pub struct Keeper {
    backups: Option<Backups>,
    inner: Arc<(Mutex<Inner>, Condvar)>,
}

impl Keeper {
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self { backups: folder.map(Backups::new), inner: Arc::default() }
    }

    /// 前の起動が残した控え。
    pub fn find(&self) -> Vec<Found> {
        self.backups.as_ref().and_then(|backups| backups.find().ok()).unwrap_or_default()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 復元したブックの控えを引き継ぐ。
    pub fn adopt(&self, doc_id: u64, slot: Slot) {
        self.inner().slots.insert(doc_id, slot);
    }

    /// 編集を待たせてよいか。何度も中止したブックは、最後まで取る。
    pub fn may_yield(&self, doc_id: u64) -> bool {
        self.inner().cancelled.get(&doc_id).copied().unwrap_or(0) < PATIENCE
    }

    /// 控えを取る。時間がかかるので、裏で呼ぶ。取ったら `true`。
    pub fn write(&self, doc_id: u64, document: &Document, watch: &Watch) -> Result<bool> {
        let Some(backups) = &self.backups else { return Ok(false) };
        let slot = {
            let mut inner = self.inner();
            if inner.ended || (!document.is_changed() && !inner.slots.contains_key(&doc_id)) {
                return Ok(false);
            }
            // 書いている間、ほかのブックの後始末を待たせない。
            inner.writing += 1;
            inner.slots.remove(&doc_id)
        };
        let started = slot.map_or_else(|| backups.start(), Ok);
        let (done, slot) = match started {
            Ok(mut slot) => (slot.write(document, watch), Some(slot)),
            Err(error) => (Err(error), None),
        };
        let mut inner = self.inner();
        inner.writing -= 1;
        if let Some(slot) = slot {
            if inner.ended || inner.closed.remove(&doc_id) {
                let _ = slot.discard();
            } else {
                inner.slots.insert(doc_id, slot);
            }
        }
        if matches!(done, Err(Error::Cancelled)) {
            *inner.cancelled.entry(doc_id).or_default() += 1;
        } else {
            inner.cancelled.remove(&doc_id);
        }
        self.inner.1.notify_all();
        done
    }

    /// ブックを閉じた。控えも要らない。
    pub fn close(&self, doc_id: u64) {
        let mut inner = self.inner();
        if let Some(slot) = inner.slots.remove(&doc_id) {
            let _ = slot.discard();
        } else if inner.writing > 0 {
            inner.closed.insert(doc_id);
        }
    }

    /// 正しく終わるときに、すべて消す。書きかけのものは、呼ぶ前に中止しておく。
    pub fn close_all(&self) {
        let mut inner = self.inner();
        inner.ended = true;
        for slot in std::mem::take(&mut inner.slots).into_values() {
            let _ = slot.discard();
        }
        let _ = self.inner.1.wait_timeout_while(inner, CLOSING, |inner| inner.writing > 0);
    }
}

/// 「3分前」のような、控えを取った時からの長さ。
pub fn ago(at: SystemTime) -> String {
    let minutes = SystemTime::now().duration_since(at).unwrap_or_default().as_secs() / 60;
    match minutes {
        0 => "1分以内".to_owned(),
        1..60 => format!("{minutes}分前"),
        60..1440 => format!("{}時間前", minutes / 60),
        _ => format!("{}日前", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use rust_crisp_sheet_core::{Pos, Value};

    use super::*;

    #[test]
    fn keeps_changes_until_closed_and_restores_after_a_crash() {
        let folder = std::env::temp_dir().join(format!("te-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let watch = Watch::default();
        let keeper = Keeper::new(Some(folder.clone()));
        let mut document = Document::new();
        assert!(!keeper.write(1, &document, &watch).unwrap(), "変えていないものは取らない");
        document.book.type_text(0, Pos::new(1, 1), "書きかけ").unwrap();
        assert!(keeper.write(1, &document, &watch).unwrap());
        assert!(!keeper.write(1, &document, &watch).unwrap(), "同じ内容は取り直さない");
        // 使っている間は、ほかの起動から見えない。
        let other = Keeper::new(Some(folder.clone()));
        assert!(other.find().is_empty());

        // 閉じずに終わると、残る。
        drop(keeper);
        let found = other.find();
        assert_eq!(found.len(), 1);
        for found in found {
            let (restored, slot) = found.open(&watch).unwrap();
            assert_eq!(restored.book.value(0, Pos::new(1, 1)), Value::Text("書きかけ".into()));
            assert!(restored.is_changed());
            other.adopt(7, slot);
        }
        // 閉じれば、残らない。
        other.close(7);
        assert!(Keeper::new(Some(folder.clone())).find().is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn stops_yielding_after_repeated_cancels() {
        let folder = std::env::temp_dir().join(format!("te-yield-{}", std::process::id()));
        let keeper = Keeper::new(Some(folder.clone()));
        let mut document = Document::new();
        document.book.type_text(0, Pos::new(1, 1), "1").unwrap();
        for _ in 0..PATIENCE {
            assert!(keeper.may_yield(1));
            let watch = Watch::default();
            watch.cancel();
            assert!(matches!(keeper.write(1, &document, &watch), Err(Error::Cancelled)));
        }
        assert!(!keeper.may_yield(1));
        assert!(keeper.write(1, &document, &Watch::default()).unwrap());
        assert!(keeper.may_yield(1));
        keeper.close_all();
        let _ = std::fs::remove_dir_all(&folder);
    }
}
