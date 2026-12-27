//! 批量文件操作（删除/移动/复制/改存储类型/解冻），目录会先展开为全部对象，按 1000 条一批执行并回传进度。
//! 删除不必等列完：边列边删，多批同时进行，遇到限流或超时自动降低并发。
//! 几千万个对象要跑几个小时，所以操作可以随时停止，遇到网络抖动会自动重试。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use kodo_client::{BatchOp, Client, ClientError};
use kodo_transfer::tree::{list_tree, TreeEvent};
use kodo_transfer::Aimd;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 单个请求最多尝试的次数。
const MAX_ATTEMPTS: u32 = 5;
/// 删除可以放心重试，多给几次机会等限流过去。
const MAX_DELETE_ATTEMPTS: u32 = 8;
/// 删除时已列出、还没删的批数上限（每批最多 1000 个 key），避免几千万个 key 都放进内存。
const DELETE_QUEUE: usize = 1000;
/// 并行列举的请求数。
const LIST_CONCURRENCY: usize = 16;
/// 高频进度事件的最小间隔。
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// 回传给界面的错误条数上限。
const MAX_ERRORS: usize = 200;

/// 正在执行的批量操作，用来按 id 停止。
#[derive(Default)]
pub struct OpJobs(Mutex<HashMap<String, CancellationToken>>);

impl OpJobs {
    /// 同一个 id 已经在运行时返回 None。
    pub fn register(&self, id: &str) -> Option<CancellationToken> {
        let mut jobs = self.0.lock();
        if jobs.contains_key(id) {
            return None;
        }
        let token = CancellationToken::new();
        jobs.insert(id.to_string(), token.clone());
        Some(token)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.0.lock().contains_key(id)
    }

    pub fn finish(&self, id: &str) {
        self.0.lock().remove(id);
    }

    pub fn cancel(&self, id: &str) {
        if let Some(t) = self.0.lock().get(id) {
            t.cancel();
        }
    }

    /// 停止全部操作，并等已发出的请求返回；最多等 `limit`，到时仍没停完返回 false。
    pub async fn stop_all(&self, limit: Duration) -> bool {
        let idle = async {
            loop {
                {
                    let jobs = self.0.lock();
                    if jobs.is_empty() {
                        break;
                    }
                    // 每轮都取消一遍，等待期间新开始的也会停
                    jobs.values().for_each(|t| t.cancel());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(limit, idle).await.is_ok()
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
    /// 正在列举第几个目录、共几个、目录名（只在 `listing` 时有意义）
    pub dir_index: usize,
    pub dir_total: usize,
    pub dir: String,
    pub finished: bool,
    /// 用户中途停止，`total - done - failed` 个对象没有处理
    pub cancelled: bool,
    /// 有目录没有列完，`total` 不是全部对象
    pub incomplete: bool,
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
        _ = tokio::time::sleep(Duration::from_millis((500 << (attempt - 1)).min(15_000))) => true,
    }
}

/// 删除以外的操作：请求超时或断线时服务端可能已经执行过，不能重做；
/// 限流表示没有执行，可以重试。移动和重命名除外：S3 兼容平台上是先复制再删除，
/// 限流可能发生在复制之后，重做会因为目标已存在而失败。
fn can_retry(op: &OpKind, e: &ClientError) -> bool {
    match op {
        OpKind::Move { .. } | OpKind::Rename { .. } => false,
        _ => matches!(e, ClientError::Throttled(_)),
    }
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

/// 多个批次共用的进度，按间隔合并事件。
struct Shared<F> {
    prog: Mutex<(OpProgress, Instant)>,
    emit: F,
}

impl<F: Fn(&OpProgress)> Shared<F> {
    fn update(&self, force: bool, f: impl FnOnce(&mut OpProgress)) {
        let mut g = self.prog.lock();
        f(&mut g.0);
        if force || g.1.elapsed() >= EMIT_EVERY {
            g.1 = Instant::now();
            (self.emit)(&g.0);
        }
    }
}

/// 边列边删。
async fn run_delete(
    emit: impl Fn(&OpProgress),
    client: Client,
    bucket: String,
    keys: Vec<String>,
    job_id: String,
    cancel: CancellationToken,
) {
    let (dirs, files): (Vec<String>, Vec<String>) =
        keys.into_iter().partition(|k| k.ends_with('/'));
    let sh = Shared {
        prog: Mutex::new((
            OpProgress {
                job_id,
                listing: !dirs.is_empty(),
                total: files.len() as u64,
                ..Default::default()
            },
            Instant::now(),
        )),
        emit,
    };
    sh.update(true, |_| {});
    let max = client.delete_concurrency();
    let aimd = Aimd::new(4.min(max), 1, max);
    let (tx, mut rx) = mpsc::channel::<TreeEvent>(DELETE_QUEUE);

    let list = async {
        for c in files.chunks(1000) {
            let ev = TreeEvent::Page {
                root: String::new(),
                keys: c.to_vec(),
            };
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tx.send(ev) => {}
            }
        }
        list_tree(
            &client,
            &bucket,
            &dirs,
            LIST_CONCURRENCY,
            &cancel,
            tx,
            |n| sh.update(false, |p| p.total += n as u64),
        )
        .await
    };

    let consume = async {
        use futures::stream::{FuturesUnordered, StreamExt};
        let mut running = FuturesUnordered::new();
        let mut open = true;
        loop {
            tokio::select! {
                // 停止后不再开始新的批次，只等已发出的请求返回
                _ = cancel.cancelled(), if open => open = false,
                Some(()) = running.next() => {}
                // 先拿到并发名额再取下一批，排队的批次留在通道里
                (permit, ev) = async {
                    let permit = aimd.acquire().await;
                    (permit, rx.recv().await)
                }, if open => match ev {
                    None => open = false,
                    Some(TreeEvent::Failed { root, error }) => sh.update(true, |p| {
                        p.incomplete = true;
                        p.push_error(root, error);
                    }),
                    Some(TreeEvent::Page { keys, .. }) if keys.is_empty() => {}
                    Some(TreeEvent::Page { keys, .. }) => {
                        let (sh, client, bucket, aimd, cancel) =
                            (&sh, &client, &bucket, &aimd, &cancel);
                        running.push(async move {
                            let _permit = permit;
                            delete_batch(client, bucket, keys, aimd, cancel, sh).await;
                        });
                    }
                },
                else => break,
            }
            if !open && running.is_empty() {
                break;
            }
        }
        rx.close();
    };
    let (listed, ()) = tokio::join!(
        async {
            let done = list.await;
            sh.update(true, |p| {
                p.listing = false;
                p.incomplete |= !done;
            });
            done
        },
        consume
    );
    sh.update(true, |p| {
        p.cancelled = cancel.is_cancelled() && (!listed || p.done + p.failed < p.total);
        // 兜底：没停止却有对象没处理到，绝不能显示成全部完成
        p.incomplete |= !p.cancelled && p.done + p.failed < p.total;
        p.retrying = 0;
        p.finished = true;
    });
}

async fn delete_batch<F: Fn(&OpProgress)>(
    client: &Client,
    bucket: &str,
    keys: Vec<String>,
    aimd: &Aimd,
    cancel: &CancellationToken,
    sh: &Shared<F>,
) {
    let mut ops: Vec<BatchOp> = keys
        .into_iter()
        .map(|key| BatchOp::Delete { key })
        .collect();
    let key_of = |o: &BatchOp| match o {
        BatchOp::Delete { key } => key.clone(),
        _ => String::new(),
    };
    let mut attempt = 1;
    loop {
        let last = attempt >= MAX_DELETE_ATTEMPTS || cancel.is_cancelled();
        let res = client.batch(bucket, &ops).await;
        let mut congested = false;
        match res {
            Ok(results) => {
                let mut results = results.into_iter();
                let (mut done, mut again, mut failed) = (0, Vec::new(), Vec::new());
                for o in ops {
                    let r = results
                        .next()
                        .unwrap_or_else(|| Err(ClientError::Decode("结果条数不足".into())));
                    match r {
                        // 已经不在了也算删掉（多半是上一次超时的请求删的）
                        Ok(()) | Err(ClientError::NotFound) => done += 1,
                        Err(e) => {
                            congested |= e.is_congestion();
                            if !last && e.is_retryable() {
                                again.push(o);
                            } else {
                                failed.push((key_of(&o), e.to_string()));
                            }
                        }
                    }
                }
                sh.update(false, |p| {
                    p.done += done;
                    p.failed += failed.len() as u64;
                    failed.into_iter().for_each(|(k, m)| p.push_error(k, m));
                    if again.is_empty() {
                        p.retrying = 0;
                    }
                });
                ops = again;
            }
            Err(e) => {
                congested = e.is_congestion();
                if last || !e.is_retryable() {
                    let first = ops.first().map(key_of).unwrap_or_default();
                    sh.update(true, |p| {
                        p.failed += ops.len() as u64;
                        p.push_error(format!("{first} 等 {} 个", ops.len()), e.to_string());
                    });
                    ops.clear();
                }
            }
        }
        if congested {
            aimd.on_congestion();
        } else if ops.is_empty() {
            aimd.on_success();
        }
        if ops.is_empty() {
            return;
        }
        sh.update(true, |p| p.retrying = attempt);
        // 等待重试时被停止：这部分留作未处理
        if !backoff(attempt, cancel).await {
            return;
        }
        attempt += 1;
    }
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
    if matches!(op, OpKind::Delete) {
        return run_delete(emit, client, bucket, keys, job_id, cancel).await;
    }
    let mut prog = OpProgress {
        job_id,
        listing: true,
        dir_total: keys.iter().filter(|k| k.ends_with('/')).count(),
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
            prog.dir_index += 1;
            prog.dir = k.clone();
            emit(&prog);
            let mut marker: Option<String> = None;
            let mut attempt = 1;
            loop {
                let page = tokio::select! {
                    _ = cancel.cancelled() => {
                        prog.incomplete = true;
                        break 'expand;
                    }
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
                            prog.incomplete = true;
                            break 'expand;
                        }
                        attempt += 1;
                    }
                    Err(e) => {
                        prog.incomplete = true;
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
                    OpKind::Delete => unreachable!("删除走 run_delete"),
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

    /// 停止后：计数与实际删掉的一致，没处理的都还在。
    #[tokio::test]
    async fn stop_keeps_the_rest() {
        let (m, c) = setup(60_000).await;
        let c2 = c.clone();
        m.state.faults.write().latency_ms = 20;
        let cancel = CancellationToken::new();
        let t = cancel.clone();
        let p = go(c, OpKind::Delete, cancel, move |p| {
            if p.done >= 1000 {
                t.cancel();
            }
        })
        .await;
        assert!(p.cancelled);
        assert!(p.done >= 1000 && p.done < 60_000 && p.failed == 0);
        assert_eq!(m.state.object_count("b") as u64, 60_000 - p.done);
        // 中断后用同样的选择再来一次，正好删掉剩下的
        let left = 60_000 - p.done;
        m.state.faults.write().latency_ms = 0;
        let p = go(c2, OpKind::Delete, CancellationToken::new(), |_| {}).await;
        assert_eq!((p.done, p.failed, p.cancelled), (left, 0, false));
        assert_eq!(m.state.object_count("b"), 0);
    }

    #[tokio::test]
    async fn stop_while_listing_changes_nothing() {
        let (_m, c) = setup(3500).await;
        let cancel = CancellationToken::new();
        let t = cancel.clone();
        let p = go(c, OpKind::Restore { days: 1 }, cancel, move |p| {
            if p.listing && p.total >= 1000 {
                assert_eq!((p.dir_index, p.dir_total, p.dir.as_str()), (1, 1, "d/"));
                t.cancel();
            }
        })
        .await;
        assert!(p.cancelled && p.incomplete);
        assert_eq!(p.done, 0);
    }

    /// 请求已在服务端执行、但响应丢失：重试时对象已不存在，应算成功。
    #[tokio::test]
    async fn delete_retries_lost_response() {
        let (m, c) = setup(5000).await;
        m.state.batch_lost.store(3, Ordering::SeqCst);
        let retried = std::sync::atomic::AtomicU32::new(0);
        let p = go(c, OpKind::Delete, CancellationToken::new(), |p| {
            retried.fetch_max(p.retrying, Ordering::SeqCst);
        })
        .await;
        assert!(retried.load(Ordering::SeqCst) >= 1);
        assert_eq!(p.retrying, 0);
        assert_eq!((p.total, p.done, p.failed), (5000, 5000, 0));
        assert!(p.errors.is_empty());
        assert_eq!(m.state.object_count("b"), 0);
    }

    /// 多批同时进行，且只删选中的目录和文件。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn delete_is_concurrent_and_scoped() {
        let (m, c) = setup(20_000).await;
        m.state.generate(
            "b",
            ["d.txt", "d0", "dd/1", "e/1", "f.txt"].map(|k| (k.to_string(), 1)),
        );
        m.state.faults.write().latency_ms = 300;
        let last = Mutex::new(OpProgress::default());
        let t = Instant::now();
        let emit = |p: &OpProgress| *last.lock() = p.clone();
        let keys = vec!["d/".to_string(), "f.txt".to_string()];
        run(
            emit,
            c,
            "b".into(),
            keys,
            OpKind::Delete,
            "j".into(),
            CancellationToken::new(),
        )
        .await;
        // 顺序执行光等待就要 20 次列举 + 21 次删除，至少 12.3 秒
        assert!(t.elapsed() < Duration::from_secs(8), "{:?}", t.elapsed());
        let p = last.lock().clone();
        assert_eq!((p.total, p.done, p.failed), (20_001, 20_001, 0));
        assert!(!p.incomplete && !p.cancelled);
        let left: Vec<String> = m.state.buckets.read()["b"]
            .objects
            .keys()
            .cloned()
            .collect();
        assert_eq!(left, ["d.txt", "d0", "dd/1", "e/1"]);
    }

    /// 目录没列完时要标出来，不能看起来像全部完成。
    #[tokio::test]
    async fn listing_failure_is_reported() {
        let (_m, c) = setup(1).await;
        let last = Mutex::new(OpProgress::default());
        let emit = |p: &OpProgress| *last.lock() = p.clone();
        let (keys, cancel) = (vec!["d/".to_string()], CancellationToken::new());
        run(
            emit,
            c,
            "missing".into(),
            keys,
            OpKind::Delete,
            "j".into(),
            cancel,
        )
        .await;
        let p = last.lock().clone();
        assert!(p.finished && p.incomplete && !p.cancelled);
        assert_eq!(p.errors.len(), 1);
    }

    #[test]
    fn moves_are_never_retried() {
        let e = ClientError::Throttled(503);
        let to = || "e/".to_string();
        assert!(!can_retry(&OpKind::Rename { to: to() }, &e));
        assert!(!can_retry(
            &OpKind::Move {
                to_prefix: Some(to()),
                to_key: None
            },
            &e
        ));
        assert!(can_retry(&OpKind::Restore { days: 1 }, &e));
        assert!(!can_retry(
            &OpKind::Restore { days: 1 },
            &ClientError::Timeout
        ));
    }

    #[tokio::test]
    async fn stop_all_waits_for_jobs() {
        let jobs = std::sync::Arc::new(OpJobs::default());
        let token = jobs.register("j").unwrap();
        let j = jobs.clone();
        tokio::spawn(async move {
            token.cancelled().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            j.finish("j");
        });
        assert!(jobs.stop_all(Duration::from_secs(5)).await);
        jobs.register("stuck").unwrap();
        assert!(!jobs.stop_all(Duration::from_millis(50)).await);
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
