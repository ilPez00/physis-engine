//! Integration: a deleted file whose body was retained at observe time is
//! served back through the read path, labelled (spec: content persistence
//! after deletion).

use physis_runtime::Runtime;

#[allow(unused_imports)]
use physis_mcp as _;

#[test]
fn a_deleted_file_is_readable_from_the_retained_blob() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("invoice.txt"),
        "Invoice alpha\nEUR 18000 for plumbing\n",
    )
    .unwrap();

    let (rt, found) = Runtime::observe(root, &physis_discover::DiscoverConfig::default()).unwrap();
    assert_eq!(found.blobs_skipped, 0, "fixture must retain everything");

    // The blob archive holds the body, content-addressed by the fs row's fnv.
    let fp = physis_discover::content_fingerprint(b"Invoice alpha\nEUR 18000 for plumbing\n");
    let hex = fp.strip_prefix("fnv:").unwrap();
    let blob = rt.paths.blobs().join(hex);
    assert_eq!(
        std::fs::read_to_string(&blob).unwrap(),
        "Invoice alpha\nEUR 18000 for plumbing\n",
        "the blob holds the exact body"
    );

    // Delete and re-observe: the tombstone lands, the blob survives.
    std::fs::remove_file(root.join("invoice.txt")).unwrap();
    let (rt, _) = Runtime::observe(root, &physis_discover::DiscoverConfig::default()).unwrap();
    assert!(
        rt.snap
            .observations
            .iter()
            .any(|o| o.subject == "removed:file:invoice.txt"),
        "the deletion is tombstoned"
    );
    assert!(blob.exists(), "the blob is append-only — never removed");

    // The read path falls back: the last fs row's fnv resolves the blob.
    // A fresh server loads the post-deletion world from the store.
    let mut server = physis_mcp::Server::load(root).unwrap();
    let resp = server
        .handle(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "physis.read", "arguments": {"path": "invoice.txt"}}
        }))
        .expect("tools/call answers");
    let result = &resp["result"];
    assert_eq!(result["isError"], false, "{result}");
    let structured = &result["structuredContent"];
    assert_eq!(structured["restored_from_blob"], true, "{structured}");
    assert!(
        structured["content"]
            .as_str()
            .unwrap()
            .contains("EUR 18000"),
        "{structured}"
    );
    assert!(
        structured["last_seen_seq"].as_u64().is_some(),
        "{structured}"
    );
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("restored from blob") && text.contains("last seen seq"),
        "{text}"
    );
}
