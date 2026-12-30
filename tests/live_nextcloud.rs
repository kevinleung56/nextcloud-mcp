use nextcloud_mcp::config::Config;
use nextcloud_mcp::webdav::{READ_MAX_BYTES, WebDavClient};

#[tokio::test]
#[ignore]
async fn live_roundtrip() {
    let config = Config::from_env().expect("live test needs NEXTCLOUD_* env vars");
    let client = WebDavClient::new(&config).expect("build client");
    let folder = format!("mcp-smoke-{}", std::process::id());
    let outcome = run(&client, &folder).await;
    let _ = client.delete(&folder).await;
    outcome.expect("live roundtrip failed");
}

async fn run(client: &WebDavClient, folder: &str) -> anyhow::Result<()> {
    client.mkdir(folder).await?;
    let entries = client.list("").await?;
    assert!(
        entries.iter().any(|e| e.path == folder && e.is_dir),
        "listed root should contain new folder {folder}"
    );

    let path = format!("{folder}/hello.txt");
    let created = client
        .write(&path, b"hello".to_vec(), Some("text/plain"), None)
        .await?;
    assert!(
        created.created,
        "first create-only write should create the file"
    );

    let duplicate = client
        .write(&path, b"again".to_vec(), Some("text/plain"), None)
        .await;
    assert!(
        duplicate.is_err(),
        "create-only write must fail when file exists"
    );

    let read = client.read(&path).await?;
    assert_eq!(read.bytes, b"hello");
    let etag = read.etag.expect("read should return an etag");

    let overwritten = client
        .write(&path, b"updated".to_vec(), Some("text/plain"), Some(&etag))
        .await?;
    assert!(
        !overwritten.created,
        "etag overwrite should update existing file"
    );
    let read_back = client.read(&path).await?;
    assert_eq!(read_back.bytes, b"updated");

    let missing = format!("{folder}/missing.txt");
    let forced_missing = client.write(&missing, b"x".to_vec(), None, Some("*")).await;
    assert!(
        forced_missing.is_err(),
        "force overwrite must fail when file is missing"
    );

    let big_path = format!("{folder}/big.txt");
    client
        .write(
            &big_path,
            vec![b'a'; READ_MAX_BYTES + 1],
            Some("text/plain"),
            None,
        )
        .await?;
    let first = client.read(&big_path).await?;
    assert_eq!(first.bytes.len(), READ_MAX_BYTES);
    assert_eq!(first.total_size, Some((READ_MAX_BYTES + 1) as u64));
    assert!(first.truncated);
    assert_eq!(first.next_offset, Some(READ_MAX_BYTES as u64));
    let second = client
        .read_range(&big_path, READ_MAX_BYTES as u64, 16)
        .await?;
    assert_eq!(second.bytes, b"a");
    assert!(!second.truncated);
    assert_eq!(second.next_offset, None);
    client.delete(&big_path).await?;

    let empty_path = format!("{folder}/empty.txt");
    client
        .write(&empty_path, Vec::new(), Some("text/plain"), None)
        .await?;
    let empty = client.read(&empty_path).await?;
    assert!(empty.bytes.is_empty(), "empty file should read as empty");
    assert_eq!(empty.total_size, Some(0));
    assert!(!empty.truncated);
    assert_eq!(empty.next_offset, None);
    client.delete(&empty_path).await?;

    client.delete(&path).await?;
    client.delete(folder).await?;
    Ok(())
}
