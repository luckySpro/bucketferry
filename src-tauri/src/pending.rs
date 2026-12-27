//! 没做完的删除：开始时记下来，正常结束或用户主动停止时抹掉。
//! 升级、退出、崩溃、断电都会留下记录，下次打开应用时可以继续。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingDelete {
    /// 与批量操作的 job_id 相同，继续时沿用
    pub id: String,
    pub profile: String,
    pub bucket: String,
    /// 用户选中的文件和目录，不是展开后的全部对象
    pub keys: Vec<String>,
    /// 已经删掉的个数（含之前几次），只用来显示
    pub done: u64,
    /// 开始时间，Unix 秒
    pub started_at: u64,
}

impl PendingDelete {
    pub fn new(id: String, profile: String, bucket: String, keys: Vec<String>) -> Self {
        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            id,
            profile,
            bucket,
            keys,
            done: 0,
            started_at,
        }
    }
}

pub struct PendingStore {
    path: PathBuf,
    items: Mutex<Vec<PendingDelete>>,
}

impl PendingStore {
    pub fn new(dir: &Path) -> Self {
        let path = dir.join("pending_deletes.json");
        // 读不出来就当没有：最多是不提示继续，用户重新删一次即可
        let items = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            path,
            items: Mutex::new(items),
        }
    }

    pub fn list(&self) -> Vec<PendingDelete> {
        self.items.lock().clone()
    }

    pub fn get(&self, id: &str) -> Option<PendingDelete> {
        self.items.lock().iter().find(|p| p.id == id).cloned()
    }

    pub fn add(&self, item: PendingDelete) -> Result<(), String> {
        self.change(|v| {
            v.push(item);
            true
        })
    }

    /// 记录已被抹掉时不会重新加回来。
    pub fn set_done(&self, id: &str, done: u64) -> Result<(), String> {
        self.change(|v| match v.iter_mut().find(|p| p.id == id) {
            Some(p) if p.done != done => {
                p.done = done;
                true
            }
            _ => false,
        })
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.retain(|p| p.id != id)
    }

    pub fn remove_profile(&self, profile: &str) -> Result<(), String> {
        self.retain(|p| p.profile != profile)
    }

    fn retain(&self, keep: impl Fn(&PendingDelete) -> bool) -> Result<(), String> {
        self.change(|v| {
            let n = v.len();
            v.retain(&keep);
            v.len() != n
        })
    }

    /// 有变化才写盘；写盘在锁内，避免旧内容盖掉新内容。
    fn change(&self, f: impl FnOnce(&mut Vec<PendingDelete>) -> bool) -> Result<(), String> {
        let mut g = self.items.lock();
        if !f(&mut g) {
            return Ok(());
        }
        let data = serde_json::to_vec(&*g).map_err(|e| e.to_string())?;
        crate::profiles::atomic_write(&self.path, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_restart_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let s = PendingStore::new(dir.path());
        for (id, profile) in [("a", "p1"), ("b", "p2")] {
            s.add(PendingDelete::new(
                id.into(),
                profile.into(),
                "bucket".into(),
                vec!["d/".into()],
            ))
            .unwrap();
        }
        s.set_done("a", 42).unwrap();

        let s = PendingStore::new(dir.path());
        assert_eq!(s.get("a").unwrap().done, 42);
        assert_eq!(s.get("a").unwrap().keys, ["d/"]);
        s.remove("a").unwrap();
        // 停止之后迟到的进度不能让记录复活
        s.set_done("a", 50).unwrap();
        s.remove_profile("p2").unwrap();
        assert!(PendingStore::new(dir.path()).list().is_empty());
    }

    #[test]
    fn broken_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pending_deletes.json"), b"{oops").unwrap();
        assert!(PendingStore::new(dir.path()).list().is_empty());
    }
}
