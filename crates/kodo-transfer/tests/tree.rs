//! 并行递归列举：不漏、不重、不越界。

use std::sync::atomic::{AtomicUsize, Ordering};

use kodo_client::{Client, ClientConfig, Credentials};
use kodo_mock::MockServer;
use kodo_transfer::tree::{list_tree, TreeEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn lists_every_key_exactly_once() {
    let m = MockServer::start("ak", "sk").await.unwrap();
    let mut keys: Vec<String> = Vec::new();
    // 深目录、同一前缀扎堆、平铺大目录、边界字符、非 ASCII 文件名
    for day in 0..40 {
        for i in 0..700 {
            keys.push(format!("logs/2024/{:02}/{:02}/f{i:04}", day / 28, day % 28));
        }
    }
    keys.extend((0..9000).map(|i| format!("flat/{:08x}", i * 7919)));
    for c in "09AZaz!~-_".chars() {
        keys.push(format!("flat/{c}"));
        keys.extend((0..300).map(|i| format!("flat/{c}/{i}")));
    }
    keys.extend((0..2500).map(|i| format!("flat/图片{i}.jpg")));
    keys.extend((0..50).map(|i| format!("flat/😀{i}")));
    let outside = ["flat", "flat0", "flas/z", "logs0/1", "zzz"];
    m.state.generate(
        "b",
        keys.iter()
            .cloned()
            .chain(outside.map(String::from))
            .map(|k| (k, 1)),
    );
    // 大目录分段并行时也会遇到偶发失败
    m.state.faults.write().list_fail_rate = 0.05;
    let cfg = ClientConfig {
        uc_url: m.base_url.clone(),
        ..Default::default()
    };
    let c = Client::new(cfg, Credentials::new("ak", "sk")).unwrap();
    let (tx, mut rx) = mpsc::channel(4);
    let found = AtomicUsize::new(0);
    let roots = ["flat/".to_string(), "logs/".to_string()];
    let cancel = CancellationToken::new();
    let list = list_tree(&c, "b", &roots, 8, &cancel, tx, |n| {
        found.fetch_add(n, Ordering::SeqCst);
    });
    let collect = async {
        let mut got = Vec::new();
        while let Some(e) = rx.recv().await {
            match e {
                TreeEvent::Page { root, keys } => {
                    assert!(keys.iter().all(|k| k.starts_with(&root)));
                    got.extend(keys);
                }
                TreeEvent::Failed { error, .. } => panic!("{error}"),
            }
        }
        got
    };
    let (done, mut got) = tokio::join!(list, collect);
    assert!(done);
    got.sort();
    keys.sort();
    assert_eq!(found.load(Ordering::SeqCst), keys.len());
    assert!(got == keys, "列出 {} 个，应为 {} 个", got.len(), keys.len());
}
