//! 不落库的并行递归列举：给“边列边删”这类只需要 key 的操作用。
//!
//! 不按 `/` 逐个目录请求（小目录太多时请求数会爆炸），而是平铺列举，再把 key 的
//! 范围切成互不重叠的区间并行拉取：每个根目录第一页之后切一次；之后有空闲名额时，
//! 继续切开仍然很长的区间。

use std::collections::VecDeque;

use kodo_client::{Client, ClientError};
use kodo_core::ListPage;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::listing::SPLIT_ALPHABET;
use crate::util::backoff;

const PAGE_LIMIT: u32 = 1000;
const MAX_ATTEMPTS: u32 = 8;
/// 一个区间连续拉了这么多页还没完，才值得再切。
const SPLIT_AFTER_PAGES: u32 = 5;

#[derive(Debug)]
pub enum TreeEvent {
    Page {
        root: String,
        keys: Vec<String>,
    },
    /// 某个区间重试后仍失败，其余区间照常继续。
    Failed {
        root: String,
        error: String,
    },
}

/// 列举 `root` 下、marker 之后、`[lo, hi)` 内的一段。
#[derive(Debug, Clone)]
struct Range {
    root: String,
    marker: Option<String>,
    /// S3 类平台的起始 marker 会稍微靠前，`lo` 之前的 key 属于上一段，要去掉
    lo: Option<String>,
    hi: Option<String>,
    pages: u32,
}

/// 列出 `roots`（目录前缀）下的全部 key，发送到 `tx`。返回 true 表示没有被取消。
/// `tx` 满时会等待，不会无限占用内存；`on_found` 在每页入队前收到该页的 key 数。
pub async fn list_tree(
    client: &Client,
    bucket: &str,
    roots: &[String],
    concurrency: usize,
    cancel: &CancellationToken,
    tx: mpsc::Sender<TreeEvent>,
    on_found: impl Fn(usize),
) -> bool {
    let mut queue: VecDeque<Range> = roots
        .iter()
        .map(|r| Range {
            root: r.clone(),
            marker: None,
            lo: None,
            hi: None,
            pages: 0,
        })
        .collect();
    let mut set: JoinSet<(Range, Result<ListPage, ClientError>)> = JoinSet::new();
    loop {
        while set.len() < concurrency.max(1) {
            let Some(r) = queue.pop_front() else { break };
            let (client, bucket) = (client.clone(), bucket.to_string());
            set.spawn(async move {
                let page = fetch(&client, &bucket, &r).await;
                (r, page)
            });
        }
        // 丢弃 set 会中止还在进行的列举请求
        let joined = tokio::select! {
            _ = cancel.cancelled() => return false,
            j = set.join_next() => j,
        };
        let event = match joined {
            None => return true,
            Some(Err(e)) => TreeEvent::Failed {
                root: String::new(),
                error: format!("列举任务异常: {e}"),
            },
            Some(Ok((r, Err(e)))) => TreeEvent::Failed {
                root: r.root,
                error: e.to_string(),
            },
            Some(Ok((r, Ok(page)))) => {
                let root = r.root.clone();
                let (keys, rest) = advance(client, r, page, queue.is_empty());
                // 第一段确定还有内容，优先；切出来的其它段可能是空的，用空闲名额去试
                let mut rest = rest.into_iter();
                if let Some(r) = rest.next() {
                    queue.push_front(r);
                }
                queue.extend(rest);
                on_found(keys.len());
                TreeEvent::Page { root, keys }
            }
        };
        let sent = tokio::select! {
            _ = cancel.cancelled() => return false,
            s = tx.send(event) => s,
        };
        if sent.is_err() {
            return false;
        }
    }
}

async fn fetch(client: &Client, bucket: &str, r: &Range) -> Result<ListPage, ClientError> {
    let mut attempt = 0;
    loop {
        match client
            .list(bucket, &r.root, false, r.marker.as_deref(), PAGE_LIMIT)
            .await
        {
            Err(e) if e.is_retryable() && attempt + 1 < MAX_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(backoff(attempt)).await;
            }
            res => return res,
        }
    }
}

/// 取出本页属于该区间的 key，并返回剩下要继续列的区间。
fn advance(client: &Client, mut r: Range, page: ListPage, idle: bool) -> (Vec<String>, Vec<Range>) {
    let mut keys: Vec<String> = page.objects.into_iter().map(|o| o.key).collect();
    let mut next = page.next_marker;
    if let Some(lo) = &r.lo {
        keys.retain(|k| k >= lo);
    }
    if let Some(hi) = &r.hi {
        let before = keys.len();
        keys.retain(|k| k < hi);
        // 出现了上界之后的 key，说明本区间已列完
        if keys.len() < before {
            next = None;
        }
    }
    let Some(next) = next else {
        return (keys, Vec::new());
    };
    r.pages += 1;
    let first_page = r.marker.is_none();
    r.marker = Some(next.clone());
    if client.can_split_listing() && (first_page || (idle && r.pages >= SPLIT_AFTER_PAGES)) {
        let last = if client.mode() == kodo_client::Mode::Kodo {
            // 七牛 marker 格式不是公开约定，解不开就顺序列举
            kodo_client::marker::marker_key(&next)
        } else {
            keys.last().cloned()
        };
        if let (Some(last), Some(first)) = (last, keys.first()) {
            let at = if first_page {
                r.root.clone()
            } else {
                common_prefix(first, &last)
            };
            let parts = split(&r, &at, &last, |k| client.marker_before(k));
            if !parts.is_empty() {
                return (keys, parts);
            }
        }
    }
    (keys, vec![r])
}

fn common_prefix(a: &str, b: &str) -> String {
    a.chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x)
        .collect()
}

/// 把 (last, r.hi) 在 `at` 之后的那个字符处切开。各段首尾相接：第一段从 r.marker 继续，
/// 最后一段的上界仍是 r.hi，因此不会漏也不会越界。
fn split(r: &Range, at: &str, last: &str, marker_before: impl Fn(&str) -> String) -> Vec<Range> {
    let Some(ch) = last.strip_prefix(at).and_then(|s| s.chars().next()) else {
        return Vec::new();
    };
    let bounds: Vec<char> = SPLIT_ALPHABET
        .chars()
        .filter(|c| *c > ch)
        .filter(|c| match &r.hi {
            Some(hi) => format!("{at}{c}") < *hi,
            None => true,
        })
        .collect();
    let part = |marker, lo, hi| Range {
        root: r.root.clone(),
        marker,
        lo,
        hi,
        pages: 0,
    };
    let Some(b0) = bounds.first() else {
        return Vec::new();
    };
    let mut out = vec![part(
        r.marker.clone(),
        r.lo.clone(),
        Some(format!("{at}{b0}")),
    )];
    for (i, lo) in bounds.iter().enumerate() {
        let hi = match bounds.get(i + 1) {
            Some(c) => Some(format!("{at}{c}")),
            None => r.hi.clone(),
        };
        // 从 lo 的前一个字符开头的所有 key 之后开始，恰好等于 at+lo 的 key 也会列到
        let pred = char::from_u32(*lo as u32 - 1).unwrap_or(*lo);
        let marker = marker_before(&format!("{at}{pred}"));
        out.push(part(Some(marker), Some(format!("{at}{lo}")), hi));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_is_contiguous_and_keeps_upper_bound() {
        let r = Range {
            root: "d/".into(),
            marker: Some("M".into()),
            lo: None,
            hi: Some("d/ab5".into()),
            pages: 5,
        };
        let p = split(&r, "d/ab", "d/ab2x", |k| format!(">{k}"));
        let got: Vec<_> = p
            .iter()
            .map(|r| (r.marker.as_deref().unwrap(), r.hi.as_deref().unwrap()))
            .collect();
        assert_eq!(
            got,
            [("M", "d/ab3"), (">d/ab2", "d/ab4"), (">d/ab3", "d/ab5")]
        );
        let los: Vec<_> = p.iter().map(|r| r.lo.as_deref()).collect();
        assert_eq!(los, [None, Some("d/ab3"), Some("d/ab4")]);
        assert!(split(&r, "d/ab", "d/ab", |k| k.into()).is_empty());
        assert!(split(&r, "d/ab", "d/ab4z", |k| k.into()).is_empty());
    }
}
