use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use axum::{Router, routing::get};
use axum_test::TestServer;
use http::header::ETAG;
use tokio::sync::Notify;
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::archive_index::test::test_archive_index_static;

#[derive(Default)]
struct Archive {
    version: AtomicUsize,
    zip_ready: Notify,
    release_zip: Notify,
}

impl Archive {
    async fn download(&self) -> Vec<u8> {
        let version = self.version.load(SeqCst);
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("story.txt", SimpleFileOptions::default()).unwrap();
        write!(zip, "version {version}").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        if version == 1 {
            self.zip_ready.notify_one();
            self.release_zip.notified().await;
        }
        bytes
    }
}

#[tokio::test]
async fn request_after_index_update_while_zip_is_downloading() {
    let archive = Arc::new(Archive::default());
    archive.version.store(1, SeqCst);
    let mock = TestServer::builder().http_transport().build(Router::new().route("/if-archive/{*path}", get({
        let archive = archive.clone();
        async move || archive.download().await
    })));
    let options = UnboxerOptions {
        archive_url: mock.server_url("/").unwrap().to_string(),
        domain: "localhost".into(),
        ..Default::default()
    };
    let index = test_archive_index_static();
    let dir = tempfile::tempdir().unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let cache = ZipCache::new_in(&index, &client, &options, dir.path().to_str().unwrap());
    let app = TestServer::new(setup_router(&index, &cache, &options));
    let hash = FileHash::from_path("infocom/interpreters/filfre/filfre.zip");
    let path = format!("/{hash}/story.txt");

    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(async { app.get(&path).await }, async {
            archive.zip_ready.notified().await;
            archive.version.store(2, SeqCst);
            // Publish the new timestamp and notify the cache under the index write lock.
            {
                let mut index = index.write().unwrap();
                index.hash_to_file.get_mut(&hash).unwrap().timestamp = 1_700_000_002;
                cache.update_from_index(&index.hash_to_file);
            }

            // Start the second request before letting the old download finish.
            let mut second = std::pin::pin!(async { app.get(&path).await });
            let result = futures::poll!(&mut second);
            archive.release_zip.notify_one();
            match result {
                std::task::Poll::Ready(response) => response,
                std::task::Poll::Pending => second.await,
            }
        })
    }).await.unwrap();

    first.assert_status_ok().assert_text("version 1");
    let later = app.get(&path).await;
    later.assert_status_ok().assert_text("version 2");
    second.assert_status_ok().assert_header(ETAG, later.header(ETAG));
    assert_eq!(second.text(), "version 2", "Response with ETag {:?}", second.header(ETAG));
}
