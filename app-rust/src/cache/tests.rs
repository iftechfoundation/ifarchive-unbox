use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use http::{Request, StatusCode, header::ETAG};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Barrier, Notify};
use tokio::time;
use tower::ServiceExt;
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

#[derive(Default)]
struct MockArchive {
    version: AtomicUsize,
    downloads: AtomicUsize,
    fail_zip: AtomicBool,
    fail_index: AtomicBool,
    index_served: AtomicBool,
    omit_etag: AtomicBool,
    delay_check: AtomicBool,
    delay_zip: AtomicBool,
    zip_ready: Notify,
    release_zip: Notify,
    checking: Notify,
    resume: Notify,
}

impl MockArchive {
    async fn head(State(archive): State<Arc<Self>>) -> Response {
        if archive.index_served.load(SeqCst) {
            archive.checking.notify_one();
        }
        if archive.omit_etag.swap(false, SeqCst) {
            return StatusCode::OK.into_response();
        }
        if archive.delay_check.swap(false, SeqCst) {
            archive.resume.notified().await;
        }
        [(ETAG, format!("\"{}\"", archive.version.load(SeqCst)))].into_response()
    }

    async fn index(State(archive): State<Arc<Self>>) -> Response {
        if archive.fail_index.swap(false, SeqCst) {
            return (StatusCode::SERVICE_UNAVAILABLE, "Index unavailable").into_response();
        }
        archive.index_served.store(true, SeqCst);
        let date = 1_700_000_000 + archive.version.load(SeqCst);
        let files: String = (0..100).map(|i| {
            format!("<file><path>if-archive/{i}.zip</path><rawdate>{date}</rawdate></file>")
        }).collect();
        format!("<ifarchive>{files}</ifarchive>").into_response()
    }

    fn zip(&self) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("story.txt", SimpleFileOptions::default()).unwrap();
        write!(zip, "version {}", self.version.load(SeqCst)).unwrap();
        zip.finish().unwrap().into_inner()
    }

    async fn download(State(archive): State<Arc<Self>>) -> Response {
        archive.downloads.fetch_add(1, SeqCst);
        if archive.fail_zip.swap(false, SeqCst) {
            return (StatusCode::SERVICE_UNAVAILABLE, "ZIP unavailable").into_response();
        }
        let bytes = archive.zip();
        if archive.delay_zip.swap(false, SeqCst) {
            archive.zip_ready.notify_one();
            archive.release_zip.notified().await;
        }
        bytes.into_response()
    }
}

struct TestUnboxer {
    archive: Arc<MockArchive>,
    client: Client,
    options: UnboxerOptions,
    data: TempDir,
    index: ArchiveIndex,
    cache: ZipCache,
    app: Router,
}

impl TestUnboxer {
    async fn new() -> Self {
        let archive = Arc::new(MockArchive::default());
        archive.version.store(1, SeqCst);
        let server = Router::new()
            .route("/Master-Index.xml", get(MockArchive::index).head(MockArchive::head))
            .route("/if-archive/{file}", get(MockArchive::download))
            .with_state(archive.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        task::spawn(async move { axum::serve(listener, server).await.unwrap() });

        let client = Client::builder().no_proxy().build().unwrap();
        let mut options = UnboxerOptions {
            archive_url: format!("{url}/"),
            domain: "localhost".into(),
            ..Default::default()
        };
        options.index.index_url = format!("{url}/Master-Index.xml");
        options.index.recheck_key = Some("key".into());
        options.index.recheck_period = 1;
        options.cache.max_size = archive.zip().len() + 1;
        let data = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(data.path()).unwrap();
        let (cache, index) = ZipCache::new(&client, &options, dir).await.unwrap();
        let app = setup_router(&index, &cache, &options);
        Self { archive, client, options, data, index, cache, app }
    }

    async fn story_response(&self) -> Response {
        let uri = format!("/{}/story.txt", FileHash::from_path("0.zip"));
        let request = Request::get(uri).body(Body::empty()).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response
    }

    async fn story(&self) -> String {
        let response = self.story_response().await;
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn advance_recheck_period(&self) {
        time::pause();
        time::advance(Duration::from_mins(self.options.index.recheck_period)).await;
        time::resume();
    }

    async fn recheck(&self) -> StatusCode {
        let request = Request::post("/?recheck_index")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(Body::from("key=key")).unwrap();
        self.app.clone().oneshot(request).await.unwrap().status()
    }
}

#[tokio::test]
async fn cache_zip() {
    let unboxer = TestUnboxer::new().await;
    assert_eq!(unboxer.story().await, "version 1");
    assert_eq!(unboxer.story().await, "version 1");
    assert_eq!(unboxer.archive.downloads.load(SeqCst), 1);
}

#[tokio::test]
async fn refresh_cached_zip() {
    let unboxer = TestUnboxer::new().await;
    assert_eq!(unboxer.story().await, "version 1");
    unboxer.archive.version.store(2, SeqCst);
    assert_eq!(unboxer.recheck().await, StatusCode::OK);
    assert_eq!(unboxer.story().await, "version 2");
}

#[tokio::test]
async fn refresh_in_flight_zip() {
    let unboxer = TestUnboxer::new().await;
    let archive = &unboxer.archive;
    archive.delay_zip.store(true, SeqCst);
    time::timeout(Duration::from_secs(5), async {
        tokio::join!(unboxer.story(), async {
            archive.zip_ready.notified().await;
            archive.version.store(2, SeqCst);
            assert_eq!(unboxer.recheck().await, StatusCode::OK);
            let hash = FileHash::from_path("0.zip");
            assert_eq!(unboxer.index.read().unwrap().hash_to_file[&hash].timestamp, 1_700_000_002);
            archive.release_zip.notify_one();
        });
    }).await.expect("Index recheck or ZIP download stalled");

    let response = unboxer.story_response().await;
    let etag = response.headers()[ETAG].to_str().unwrap().to_owned();
    assert!(etag.ends_with(&format!(":{:x}\"", 1_700_000_002)), "Unexpected ETag {etag}");
    let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(bytes, "version 2", "Fresh request returned stale bytes under ETag {etag}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "A download can deadlock with an index update"]
async fn download_during_index_update() {
    let unboxer = TestUnboxer::new().await;
    let archive = unboxer.archive.clone();
    archive.delay_zip.store(true, SeqCst);
    let cache = unboxer.cache.clone();
    let download = task::spawn(async move { cache.get(FileHash::from_path("0.zip")).await.unwrap() });
    time::timeout(Duration::from_secs(5), archive.zip_ready.notified()).await.unwrap();

    archive.version.store(2, SeqCst);
    let cache = unboxer.cache.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    unboxer.index.set_callback(Box::new(move |_| {
        // The index is write-locked. Probe the cache instead of blocking on it.
        archive.release_zip.notify_one();
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            if cache.try_lock().is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        tx.send(cache.try_lock().is_ok()).unwrap();
    }));
    assert_eq!(unboxer.recheck().await, StatusCode::OK);
    download.await.unwrap();
    assert!(rx.try_recv().unwrap(), "Download holds the cache lock while waiting for the index");
}

#[tokio::test]
#[ignore = "A failed download is never retried"]
async fn retry_failed_download() {
    let unboxer = TestUnboxer::new().await;
    unboxer.archive.fail_zip.store(true, SeqCst);
    let hash = FileHash::from_path("0.zip");
    assert!(unboxer.cache.get(hash).await.is_err());
    assert_eq!(unboxer.story().await, "version 1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_downloads() {
    let unboxer = TestUnboxer::new().await;
    for i in 0..100 {
        let hash = FileHash::from_path(&format!("{i}.zip"));
        let barrier = Arc::new(Barrier::new(24));
        let mut requests = task::JoinSet::new();
        for _ in 0..24 {
            let cache = unboxer.cache.clone();
            let barrier = barrier.clone();
            requests.spawn(async move {
                barrier.wait().await;
                cache.get(hash).await.unwrap();
            });
        }
        requests.join_all().await;
        assert_eq!(unboxer.archive.downloads.load(SeqCst), i + 1, "Duplicate download of {i}.zip");
        let zip = unboxer.cache.get(hash).await.unwrap();
        assert_eq!(zip.get_file_all(zip.contents["story.txt"]).await.unwrap(), b"version 1");
    }
}

#[tokio::test]
async fn eviction_with_reader() {
    let unboxer = TestUnboxer::new().await;
    let cache = &unboxer.cache;
    let a = FileHash::from_path("0.zip");
    let b = FileHash::from_path("1.zip");
    let reader = cache.get(a).await.unwrap();
    drop(cache.get(b).await.unwrap());
    assert!(cache.lock().unwrap().cache.peek(&a).is_none());
    let replacement = cache.get(a).await.unwrap();
    let id = replacement.contents["story.txt"];
    assert_eq!(replacement.get_file_all(id).await.unwrap(), b"version 1");
    drop(reader);
    assert_eq!(replacement.get_file_all(id).await.unwrap(), b"version 1");
}

#[tokio::test]
async fn retry_failed_index_download() {
    let unboxer = TestUnboxer::new().await;
    let index = &unboxer.index;
    let hash = FileHash::from_path("0.zip");
    let timestamp = index.read().unwrap().hash_to_file[&hash].timestamp;

    unboxer.archive.version.store(2, SeqCst);
    unboxer.archive.fail_index.store(true, SeqCst);
    assert!(unboxer.recheck().await.is_server_error());
    assert_eq!(unboxer.recheck().await, StatusCode::OK);
    assert_eq!(index.read().unwrap().hash_to_file[&hash].timestamp, timestamp + 1);
}

#[tokio::test]
async fn restart_after_failed_index_download() {
    let unboxer = TestUnboxer::new().await;
    unboxer.archive.version.store(2, SeqCst);
    unboxer.archive.fail_index.store(true, SeqCst);
    assert!(unboxer.recheck().await.is_server_error());
    let dir = Utf8Path::from_path(unboxer.data.path()).unwrap();
    let index = ArchiveIndex::new(&unboxer.client, &unboxer.options, dir).await.unwrap();
    assert!(index.read().unwrap().hash_to_file.contains_key(&FileHash::from_path("0.zip")));
}

#[tokio::test]
async fn recheck_after_missing_etag() {
    let unboxer = TestUnboxer::new().await;
    let index = &unboxer.index;
    let hash = FileHash::from_path("0.zip");
    let timestamp = index.read().unwrap().hash_to_file[&hash].timestamp;

    unboxer.archive.omit_etag.store(true, SeqCst);
    unboxer.advance_recheck_period().await;
    time::timeout(Duration::from_secs(1), unboxer.archive.checking.notified()).await.unwrap();
    assert_eq!(index.read().unwrap().hash_to_file[&hash].timestamp, timestamp);

    unboxer.archive.version.store(2, SeqCst);
    unboxer.advance_recheck_period().await;
    time::timeout(Duration::from_secs(1), async {
        while index.read().unwrap().hash_to_file[&hash].timestamp == timestamp {
            time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("Index stopped updating after a missing ETag");
}

#[tokio::test]
async fn cached_file_during_recheck() {
    let unboxer = TestUnboxer::new().await;
    assert_eq!(unboxer.story().await, "version 1");
    unboxer.archive.delay_check.store(true, SeqCst);
    let (status, story) = tokio::join!(unboxer.recheck(), async {
        time::timeout(Duration::from_secs(1), unboxer.archive.checking.notified()).await.unwrap();
        let story = time::timeout(Duration::from_secs(1), unboxer.story()).await;
        unboxer.archive.resume.notify_one();
        story
    });
    assert_eq!(status, StatusCode::OK);
    assert_eq!(story.expect("Cached file blocked by index check"), "version 1");
}
