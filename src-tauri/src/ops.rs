//! 批量文件操作（删除/移动/复制/改存储类型/解冻），目录会先展开为全部对象，按 1000 条一批执行并回传进度。
//! 几千万个对象要跑几个小时，所以操作可以随时停止，遇到网络抖动会自动重试。

use std::collections::HashMap;
use std::time::Duration;

use kodo_client::{BatchOp, Client, ClientError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// 单个请求最多尝试的次数。
const MAX_ATTEMPTS: u32 = 5;
/// 回传给界面的错误条数上限。
const MAX_ERRORS: usize = 200;

/// 正在执行的批量操作，用来按 id 停止。
#[derive(Default)]
pub struct OpJobs(Mutex<HashMap<String, CancellationToken>>);

impl OpJobs {
    pub fn register(&self, id: &str) -> CancellationToken {
        let token = CancellationToken::new();
        self.0.lock().insert(id.to_string(), token.clone());
        token
    }

    pub fn finish(&self, id: &str) {
        self.0.lock().remove(id);
    }

    pub fn cancel(&self, id: &str) {
        if let Some(t) = self.0.lock().get(id) {
            t.cancel();
        }
    }

    pub fn cancel_all(&self) {
        self.0.lock().values().for_each(|t| t.cancel());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpKind {
    Delete,
    /// 移动到目标目录（`to_prefix` 以 `/` 结尾）或重命名单个对象（`to_key`）
    Move {
        to_prefix: Option<String>,
        to_key: Option<String>,
    },
    Copy {
        to_prefix: Option<String>,
        to_key: Option<String>,
    },
    /// 重命名单个文件或目录（目录会把其下全部对象移到新前缀）
    Rename {
        to: String,
    },
    ChangeType {
        storage_class: u8,
    },
    Restore {
        days: u32,
    },
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct OpProgress {
    pub job_id: String,
    pub total: u64,
    pub done: u64,
    pub failed: u64,
    pub listing: bool,
    pub finished: bool,
    /// 用户中途停止，`total - done - failed` 个对象没有处理
    pub cancelled: bool,
    /// 正在进行第几次重试，0 表示没有在重试
    pub retrying: u32,
    pub errors: Vec<(String, String)>,
}

impl OpProgress {
    fn push_error(&mut self, key: String, msg: String) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push((key, msg));
        }
    }
}

/// 第 `attempt` 次失败后的等待；等待期间被停止则返回 false。
async fn backoff(attempt: u32, cancel: &CancellationToken) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(Duration::from_millis(500 << (attempt - 1))) => true,
    }
}

/// 请求超时或断线时服务端可能已经执行过，只有删除重做一遍结果不变；
/// 限流表示没有执行，什么操作都可以重试。
fn can_retry(op: &OpKind, e: &ClientError) -> bool {
    matches!(e, ClientError::Throttled(_)) || (matches!(op, OpKind::Delete) && e.is_retryable())
}

/// 执行一批并把结果计入进度，可重试的失败只重试失败的那部分。
async fn run_batch(
    client: &Client,
    bucket: &str,
    op: &OpKind,
    mut ops: Vec<(&str, BatchOp)>,
    cancel: &CancellationToken,
    prog: &mut OpProgress,
    emit: &impl Fn(&OpProgress),
) {
    let mut attempt = 1;
    loop {
        let last = attempt >= MAX_ATTEMPTS;
        let reqs: Vec<BatchOp> = ops.iter().map(|(_, o)| o.clone()).collect();
        // 已发出的请求等它返回，这样停止后的计数是准的
        match client.batch(bucket, &reqs).await {
            Ok(results) => {
                let mut results = results.into_iter();
                let mut again = Vec::new();
                for (key, o) in ops {
                    let r = results
                        .next()
                        .unwrap_or_else(|| Err(ClientError::Decode("结果条数不足".into())));
                    match r {
                        Ok(()) => prog.done += 1,
                        // 要删的对象已经不在了，目的已达到（多半是上一次超时的请求删掉的）
                        Err(ClientError::NotFound) if matches!(op, OpKind::Delete) => {
                            prog.done += 1
                        }
                        Err(e) if !last && !cancel.is_cancelled() && can_retry(op, &e) => {
                            again.push((key, o))
                        }
                        Err(e) => {
                            prog.failed += 1;
                            prog.push_error(key.to_string(), e.to_string());
                        }
                    }
                }
                if again.is_empty() {
                    return;
                }
                ops = again;
            }
            Err(e) => {
                if last || cancel.is_cancelled() || !can_retry(op, &e) {
                    prog.failed += ops.len() as u64;
                    let first = ops.first().map(|(k, _)| *k).unwrap_or_default();
                    prog.push_error(format!("{first} 等 {} 个", ops.len()), e.to_string());
                    return;
                }
            }
        }
        prog.retrying = attempt;
        emit(prog);
        // 等待重试时被停止：这部分留作未处理
        if !backoff(attempt, cancel).await {
            return;
        }
        attempt += 1;
    }
}

fn target_key(
    key: &str,
    base: &str,
    to_prefix: &Option<String>,
    to_key: &Option<String>,
) -> String {
    if let Some(k) = to_key {
        return k.clone();
    }
    let rel = key.strip_prefix(base).unwrap_or(key);
    format!("{}{rel}", to_prefix.clone().unwrap_or_default())
}

pub async fn run(
    emit: impl Fn(&OpProgress),
    client: Client,
    bucket: String,
    keys: Vec<String>,
    op: OpKind,
    job_id: String,
    cancel: CancellationToken,
) {
    let mut prog = OpProgress {
        job_id,
        listing: true,
        ..Default::default()
    };
    emit(&prog);
    // 展开目录
    let mut items: Vec<(String, String)> = Vec::new(); // (key, base)
    'expand: for k in &keys {
        // 重命名目录时以目录自身为基准，子对象整体平移到新前缀
        let base = if matches!(op, OpKind::Rename { .. }) && k.ends_with('/') {
            k.clone()
        } else {
            kodo_core::path::download_base_prefix(k)
        };
        if k.ends_with('/') {
            let mut marker: Option<String> = None;
            let mut attempt = 1;
            loop {
                let page = tokio::select! {
                    _ = cancel.cancelled() => break 'expand,
                    r = client.list(&bucket, k, false, marker.as_deref(), 1000) => r,
                };
                match page {
                    Ok(page) => {
                        attempt = 1;
                        prog.retrying = 0;
                        for o in page.objects {
                            items.push((o.key, base.clone()));
                        }
                        prog.total = items.len() as u64;
                        emit(&prog);
                        match page.next_marker {
                            Some(m) => marker = Some(m),
                            None => break,
                        }
                    }
                    Err(e) if attempt < MAX_ATTEMPTS && e.is_retryable() => {
                        prog.retrying = attempt;
                        emit(&prog);
                        if !backoff(attempt, &cancel).await {
                            break 'expand;
                        }
                        attempt += 1;
                    }
                    Err(e) => {
                        prog.push_error(k.clone(), e.to_string());
                        break;
                    }
                }
            }
            // 目录占位对象本身
            if !items.iter().any(|(x, _)| x == k) {
                if let Ok(_o) = client.stat(&bucket, k).await {
                    items.push((k.clone(), base.clone()));
                }
            }
        } else {
            items.push((k.clone(), base));
        }
    }
    prog.listing = false;
    prog.retrying = 0;
    prog.total = items.len() as u64;
    emit(&prog);
    for chunk in items.chunks(1000) {
        if cancel.is_cancelled() {
            break;
        }
        let ops: Vec<(&str, BatchOp)> = chunk
            .iter()
            .map(|(k, base)| {
                let o = match &op {
                    OpKind::Delete => BatchOp::Delete { key: k.clone() },
                    OpKind::Move { to_prefix, to_key } => BatchOp::Move {
                        from: k.clone(),
                        to: target_key(k, base, to_prefix, to_key),
                    },
                    OpKind::Copy { to_prefix, to_key } => BatchOp::Copy {
                        from: k.clone(),
                        to: target_key(k, base, to_prefix, to_key),
                    },
                    OpKind::Rename { to } => {
                        let dest = if base == k && k.ends_with('/') {
                            // 目录占位对象本身
                            to.clone()
                        } else if to.ends_with('/') {
                            target_key(k, base, &Some(to.clone()), &None)
                        } else {
                            to.clone()
                        };
                        BatchOp::Move {
                            from: k.clone(),
                            to: dest,
                        }
                    }
                    OpKind::ChangeType { storage_class } => BatchOp::ChangeType {
                        key: k.clone(),
                        storage_class: *storage_class,
                    },
                    OpKind::Restore { days } => BatchOp::Restore {
                        key: k.clone(),
                        days: *days,
                    },
                };
                (k.as_str(), o)
            })
            .collect();
        run_batch(&client, &bucket, &op, ops, &cancel, &mut prog, &emit).await;
        prog.retrying = 0;
        emit(&prog);
    }
    // 最后一批刚好处理完才点停止的，不算中途停止
    prog.cancelled =
        cancel.is_cancelled() && (items.is_empty() || prog.done + prog.failed < prog.total);
    prog.finished = true;
    emit(&prog);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kodo_client::{ClientConfig, Credentials};
    use kodo_mock::MockServer;
    use std::sync::atomic::Ordering;

    async fn setup(n: usize) -> (MockServer, Client) {
        let m = MockServer::start("ak", "sk").await.unwrap();
        m.state
            .generate("b", (0..n).map(|i| (format!("d/{i:05}"), 1)));
        let cfg = ClientConfig {
            uc_url: m.base_url.clone(),
            ..Default::default()
        };
        let c = Client::new(cfg, Credentials::new("ak", "sk")).unwrap();
        (m, c)
    }

    async fn go(
        c: Client,
        op: OpKind,
        cancel: CancellationToken,
        on: impl Fn(&OpProgress),
    ) -> OpProgress {
        let last = Mutex::new(OpProgress::default());
        let emit = |p: &OpProgress| {
            on(p);
            *last.lock() = p.clone();
        };
        let keys = vec!["d/".to_string()];
        run(emit, c, "b".into(), keys, op, "j".into(), cancel).await;
        let p = last.lock().clone();
        assert!(p.finished);
        p
    }

    #[tokio::test]
    async fn delete_all() {
        let (m, c) = setup(2500).await;
        let p = go(c, OpKind::Delete, CancellationToken::new(), |_| {}).await;
        assert_eq!((p.total, p.done, p.failed), (2500, 2500, 0));
        assert!(!p.cancelled && p.errors.is_empty());
        assert_eq!(m.state.object_count("b"), 0);
    }

    #[tokio::test]
    async fn stop_keeps_the_rest() {
        let (m, c) = setup(3500).await;
        let cancel = CancellationToken::new();
        let t = cancel.clone();
        let p = go(c, OpKind::Delete, cancel, move |p| {
            if p.done >= 1000 {
                t.cancel();
            }
        })
        .await;
        assert!(p.cancelled);
        assert_eq!((p.total, p.done, p.failed), (3500, 1000, 0));
        assert_eq!(m.state.object_count("b"), 2500);
    }

    #[tokio::test]
    async fn stop_while_listing_deletes_nothing() {
        let (m, c) = setup(3500).await;
        let cancel = CancellationToken::new();
        let t = cancel.clone();
        let p = go(c, OpKind::Delete, cancel, move |p| {
            if p.listing && p.total >= 1000 {
                t.cancel();
            }
        })
        .await;
        assert!(p.cancelled);
        assert_eq!(p.done, 0);
        assert_eq!(m.state.object_count("b"), 3500);
    }

    /// 请求已在服务端执行、但响应丢失：重试时对象已不存在，应算成功。
    #[tokio::test]
    async fn delete_retries_lost_response() {
        let (m, c) = setup(1500).await;
        m.state.batch_lost.store(2, Ordering::SeqCst);
        let retried = std::sync::atomic::AtomicU32::new(0);
        let p = go(c, OpKind::Delete, CancellationToken::new(), |p| {
            retried.fetch_max(p.retrying, Ordering::SeqCst);
        })
        .await;
        assert_eq!(retried.load(Ordering::SeqCst), 2);
        assert_eq!(p.retrying, 0);
        assert_eq!((p.done, p.failed), (1500, 0));
        assert!(p.errors.is_empty());
        assert_eq!(m.state.object_count("b"), 0);
    }

    /// 移动不能盲目重试，结果不确定时如实报告失败。
    #[tokio::test]
    async fn move_does_not_retry_lost_response() {
        let (m, c) = setup(1500).await;
        m.state.batch_lost.store(1, Ordering::SeqCst);
        let op = OpKind::Move {
            to_prefix: Some("e/".into()),
            to_key: None,
        };
        let p = go(c, op, CancellationToken::new(), |_| {}).await;
        assert_eq!((p.done, p.failed), (500, 1000));
        assert_eq!(p.errors.len(), 1);
    }
}
