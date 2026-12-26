use savant_core::config::{StorageProvider, StorageSettings};
use savant_core::location::{self, ObjectStore};
use savant_sync::s3::{Credentials, S3};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const ID: &str = "11111111111111111111111111111111";
fn settings(endpoint: String) -> StorageSettings {
    StorageSettings {
        provider: StorageProvider::S3,
        endpoint,
        region: "us-east-1".into(),
        bucket: "test".into(),
        ..Default::default()
    }
}
fn store(endpoint: String) -> S3 {
    S3::new(&settings(endpoint), Credentials { access_key: "EXAMPLE".into(), secret: "private-secret".into() }, ID)
        .expect("test fixture")
}
fn object_path(key: &str) -> String {
    format!("/test/savant/{ID}/{key}")
}

#[tokio::test]
async fn put_get_list_with_continuation_and_delete_use_signed_scoped_requests() {
    let server = MockServer::start().await;
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    for key in [&a, &b] {
        Mock::given(method("PUT"))
            .and(path(object_path(key)))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(object_path(key)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"encrypted".to_vec()))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET")).and(path("/test/")).and(query_param("list-type", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("<ListBucketResult><Contents><Key>savant/{ID}/{a}</Key><Size>9</Size></Contents><IsTruncated>true</IsTruncated><NextContinuationToken>next+/=&amp;</NextContinuationToken></ListBucketResult>"))).expect(1).mount(&server).await;
    Mock::given(method("GET")).and(path("/test/")).and(query_param("continuation-token", "next+/=&"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("<ListBucketResult><Contents><Key>savant/{ID}/{b}</Key><Size>9</Size></Contents><IsTruncated>false</IsTruncated></ListBucketResult>"))).with_priority(1).expect(1).mount(&server).await;
    Mock::given(method("DELETE"))
        .and(path(object_path(&a)))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = server.uri();
    tokio::task::spawn_blocking(move || {
        let store = store(endpoint);
        store.put(&a, b"encrypted").expect("test fixture");
        store.put(&b, b"encrypted").expect("test fixture");
        assert_eq!(store.get(&a).expect("test fixture"), b"encrypted");
        let objects = store.list("").expect("test fixture");
        assert_eq!(objects.len(), 2);
        assert!(objects.iter().all(|o| o.hash.len() == 64 && o.size == 9));
        store.delete(&a).expect("test fixture");
    })
    .await
    .expect("test fixture");
    for request in server.received_requests().await.expect("test fixture") {
        assert!(
            request
                .headers
                .get("authorization")
                .expect("test fixture")
                .to_str()
                .expect("test fixture")
                .starts_with("AWS4-HMAC-SHA256 Credential=EXAMPLE/")
        );
        assert!(request.headers.contains_key("x-amz-content-sha256"));
        assert!(!request.url.as_str().contains("private-secret"));
    }
}

#[tokio::test]
async fn server_failures_and_throttling_are_retried_but_wrong_keys_are_plain_errors() {
    let server = MockServer::start().await;
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = count.clone();
    Mock::given(method("PUT"))
        .respond_with(move |_: &Request| match counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => ResponseTemplate::new(503),
            1 => ResponseTemplate::new(429).set_body_string("<Error><Code>SlowDown</Code></Error>"),
            _ => ResponseTemplate::new(200),
        })
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_string("<Error><Code>SignatureDoesNotMatch</Code><Message>private-secret</Message></Error>"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = server.uri();
    tokio::task::spawn_blocking(move || {
        let store = store(endpoint);
        store.put(&"a".repeat(64), b"encrypted").expect("test fixture");
        let error = store.get(&"a".repeat(64)).expect_err("expected failure").to_string();
        assert!(error.contains("key is wrong"));
        assert!(!error.contains("private-secret"));
    })
    .await
    .expect("test fixture");
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test]
async fn large_objects_use_multipart_and_failed_completion_aborts_the_upload() {
    for fail in [false, true] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(query_param("uploads", ""))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "<InitiateMultipartUploadResult><UploadId>upload+/=&amp;</UploadId></InitiateMultipartUploadResult>",
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(query_param("uploadId", "upload+/=&"))
            .respond_with(ResponseTemplate::new(200).insert_header("etag", "\"part-tag\""))
            .expect(9)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(query_param("uploadId", "upload+/=&"))
            .respond_with(ResponseTemplate::new(200).set_body_string(if fail {
                "<Error><Code>InvalidPart</Code></Error>"
            } else {
                "<CompleteMultipartUploadResult><ETag>complete</ETag></CompleteMultipartUploadResult>"
            }))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(query_param("uploadId", "upload+/=&"))
            .respond_with(ResponseTemplate::new(204))
            .expect(if fail { 1 } else { 0 })
            .mount(&server)
            .await;
        let endpoint = server.uri();
        tokio::task::spawn_blocking(move || {
            let result = store(endpoint).put(&"a".repeat(64), &vec![42; 64 * 1024 * 1024 + 1]);
            assert_eq!(result.is_err(), fail);
        })
        .await
        .expect("test fixture");
        let requests = server.received_requests().await.expect("test fixture");
        let completion = requests
            .iter()
            .find(|r| r.method == "POST" && r.url.query().unwrap_or_default().contains("uploadId"))
            .expect("test fixture");
        let body = String::from_utf8(completion.body.clone()).expect("test fixture");
        assert!(body.contains("<PartNumber>9</PartNumber>"));
        assert!(body.contains("&quot;part-tag&quot;"));
    }
}

#[tokio::test]
async fn incomplete_or_repeated_listing_pages_are_rejected() {
    for body in [
        "<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>",
        "<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>same</NextContinuationToken></ListBucketResult>",
        "<ListBucketResult>",
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_string(body)).mount(&server).await;
        let endpoint = server.uri();
        tokio::task::spawn_blocking(move || assert!(store(endpoint).list("").is_err())).await.expect("test fixture");
    }
}

#[tokio::test]
async fn connection_test_uses_encrypted_bytes_and_removes_its_object() {
    let server = MockServer::start().await;
    let objects = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
    let saved = objects.clone();
    Mock::given(|_: &Request| true)
        .respond_with(move |r: &Request| {
            let mut objects = saved.lock().expect("test fixture");
            match r.method.as_str() {
                "PUT" => {
                    assert!(!r.body.windows(6).any(|w| w == b"Savant"));
                    objects.insert(r.url.path().into(), r.body.clone());
                    ResponseTemplate::new(200)
                }
                "GET" => ResponseTemplate::new(200).set_body_bytes(objects[r.url.path()].clone()),
                "DELETE" => {
                    objects.remove(r.url.path());
                    ResponseTemplate::new(204)
                }
                _ => panic!("unexpected request"),
            }
        })
        .expect(3)
        .mount(&server)
        .await;
    let endpoint = server.uri();
    tokio::task::spawn_blocking(move || location::test_connection(&store(endpoint)).expect("test fixture"))
        .await
        .expect("test fixture");
    assert!(objects.lock().expect("test fixture").is_empty());
}

#[tokio::test]
async fn redirects_do_not_send_keys_to_another_server_and_missing_objects_are_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", "https://example.com/secret"))
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = server.uri();
    tokio::task::spawn_blocking(move || {
        assert!(store(endpoint).get(&"a".repeat(64)).expect_err("expected failure").to_string().contains("redirected"))
    })
    .await
    .expect("test fixture");
    server.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_string("<Error><Code>NoSuchKey</Code></Error>"))
        .mount(&server)
        .await;
    let endpoint = server.uri();
    tokio::task::spawn_blocking(move || {
        assert!(matches!(store(endpoint).get(&"a".repeat(64)), Err(savant_core::Error::NotFound(_))))
    })
    .await
    .expect("test fixture");
}
