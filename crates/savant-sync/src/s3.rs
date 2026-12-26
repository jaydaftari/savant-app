//! Owner-selected S3-compatible storage. Only encrypted cloud objects reach this provider.
//! Credentials belong in SecretStore, never StorageSettings. Each drive has its own namespace;
//! listing and deletion cannot affect other objects in the bucket. Blocking calls run off the UI.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

use reqwest::{Method, blocking::Client, header::HeaderMap};
use savant_core::config::{StorageAddressing, StorageSettings};
use savant_core::location::provider_support::{escape_xml, hmac_sha256 as mac, parse_xml, sha256 as sha};
use savant_core::location::{Object, ObjectStore};
use savant_core::{Error, Result};
use serde::{Deserialize, Serialize};
use url::Url;

const MULTIPART: usize = 64 * 1024 * 1024;
const PART: usize = 8 * 1024 * 1024;
const ATTEMPTS: u32 = 4;

// Deliberately not Debug: neither credential may be printed in diagnostics.
#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub access_key: String,
    pub secret: String,
}

pub struct S3 {
    client: Client,
    base: Url,
    region: String,
    credentials: Credentials,
    prefix: String,
}

fn problem(message: &str) -> Error {
    Error::Import(message.into())
}
fn network(_: reqwest::Error) -> Error {
    // reqwest errors can include URLs; never echo responses, headers or credential material.
    problem("Could not reach the bucket. Check its address and your connection.")
}

impl S3 {
    pub fn new(settings: &StorageSettings, credentials: Credentials, drive_id: &str) -> Result<Self> {
        if drive_id.len() != 32 || !drive_id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(problem("The cloud drive id is invalid."));
        }
        let mut base =
            Url::parse(&settings.endpoint).map_err(|_| problem("Enter a complete bucket service address."))?;
        let local = matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if (base.scheme() != "https" && !(base.scheme() == "http" && local))
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path() != "/"
        {
            return Err(problem(
                "Use an https service address without a path, password or query. Local services may use http.",
            ));
        }
        if settings.bucket.is_empty()
            || settings.bucket.len() > 63
            || !settings
                .bucket
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'.'))
            || settings.bucket.starts_with(['.', '-'])
            || settings.bucket.ends_with(['.', '-'])
            || settings.bucket.contains("..")
            || settings.region.is_empty()
            || !settings.region.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || credentials.access_key.is_empty()
            || credentials.secret.is_empty()
            || !credentials.access_key.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        {
            return Err(problem("Check the bucket name, region, access key and secret."));
        }
        match settings.addressing {
            StorageAddressing::Path => base.set_path(&format!("/{}/", settings.bucket)),
            StorageAddressing::VirtualHost => {
                let host = format!("{}.{}", settings.bucket, base.host_str().unwrap_or_default());
                base.set_host(Some(&host))
                    .map_err(|_| problem("This address cannot use a bucket name in the host."))?;
            }
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(network)?;
        Ok(Self { client, base, region: settings.region.clone(), credentials, prefix: format!("savant/{drive_id}/") })
    }

    fn url(&self, key: Option<&str>, query: &[(&str, &str)]) -> Result<Url> {
        let mut url = self.base.clone();
        if let Some(key) = key {
            valid_key(key)?;
            url.set_path(&format!("{}{}{key}", self.base.path(), self.prefix));
        }
        if !query.is_empty() {
            let mut pairs: Vec<_> = query.iter().map(|(k, v)| (encode(k), encode(v))).collect();
            pairs.sort();
            url.set_query(Some(&pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")));
        }
        Ok(url)
    }

    fn request(
        &self,
        method: Method,
        key: Option<&str>,
        query: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(HeaderMap, Vec<u8>)> {
        let url = self.url(key, query)?;
        for attempt in 0..ATTEMPTS {
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
            let mut headers = BTreeMap::from([
                ("host".into(), url[url::Position::BeforeHost..url::Position::AfterPort].to_string()),
                ("x-amz-content-sha256".into(), sha(body)),
                ("x-amz-date".into(), stamp.clone()),
            ]);
            // Multipart parts use their own ETags unless the provider supplies a checksum.
            // Requesting an extra multipart algorithm would also require negotiating it at initiation.
            if method == Method::PUT && !query.iter().any(|(name, _)| *name == "uploadId") {
                headers.insert("x-amz-checksum-sha256".into(), STANDARD.encode(Sha256::digest(body)));
            }
            let authorization = authorization(method.as_str(), &url, &headers, &self.region, &self.credentials, &stamp);
            headers.insert("authorization".into(), authorization);
            let mut request = self.client.request(method.clone(), url.clone()).body(body.to_vec());
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let response = request.send().map_err(network)?;
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response.bytes().map_err(network)?.to_vec();
            // S3 can return an Error inside HTTP 200 when completing a multipart upload.
            let xml = if !status.is_success() || (method == Method::POST && query.iter().any(|(k, _)| *k == "uploadId"))
            {
                parse_xml(&bytes).ok()
            } else {
                None
            };
            let code = xml.as_ref().and_then(|x| x.value("Code")).unwrap_or_default();
            let embedded_error = xml.as_ref().is_some_and(|x| x.name == "Error");
            if status.is_success() && !embedded_error {
                if method == Method::POST && query.iter().any(|(k, _)| *k == "uploadId") && xml.is_none() {
                    return Err(problem("The bucket did not confirm the upload."));
                }
                return Ok((headers, bytes));
            }
            if (status.is_server_error()
                || status.as_u16() == 429
                || matches!(code, "SlowDown" | "Throttling" | "RequestTimeout" | "InternalError"))
                && attempt + 1 < ATTEMPTS
            {
                let seconds = headers
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(5);
                std::thread::sleep(Duration::from_millis((100 << attempt).max(seconds * 1000)));
                continue;
            }
            return Err(match code {
                "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidToken" => {
                    problem("The bucket said the key is wrong. Check the access key and secret.")
                }
                "NoSuchBucket" => problem("The bucket could not be found. Check its name and service address."),
                "NoSuchKey" if key.is_some() => Error::NotFound(key.unwrap_or_default().into()),
                _ if status.as_u16() == 404 && key.is_some() && code.is_empty() => {
                    Error::NotFound(key.unwrap_or_default().into())
                }
                _ if status.as_u16() == 403 => problem(
                    "The bucket refused access. Check the key and its read, write, list and delete permissions.",
                ),
                _ if status.is_redirection() => {
                    problem("The bucket redirected the request. Check its endpoint and region.")
                }
                _ => problem("The bucket could not finish the request. Check its settings and try again."),
            });
        }
        Err(problem("The bucket is busy. Please try again."))
    }

    fn multipart(&self, key: &str, bytes: &[u8], verify: bool) -> Result<()> {
        let (_, response) = self.request(Method::POST, Some(key), &[("uploads", "")], &[])?;
        let xml = parse_xml(&response)?;
        let id = xml
            .value("UploadId")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| problem("The bucket did not start the upload."))?;
        let result = (|| {
            let mut complete = String::from("<CompleteMultipartUpload>");
            for (index, part) in bytes.chunks(PART.max(bytes.len().div_ceil(10_000))).enumerate() {
                let number = (index + 1).to_string();
                let (headers, _) =
                    self.request(Method::PUT, Some(key), &[("partNumber", &number), ("uploadId", id)], part)?;
                if verify {
                    verify_receipt(&headers, part)?;
                }
                let tag = headers
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| problem("The bucket did not confirm an upload part."))?;
                let checksum = headers
                    .get("x-amz-checksum-sha256")
                    .and_then(|value| value.to_str().ok())
                    .map(|value| format!("<ChecksumSHA256>{}</ChecksumSHA256>", escape_xml(value)))
                    .unwrap_or_default();
                complete.push_str(&format!(
                    "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag>{checksum}</Part>",
                    escape_xml(tag)
                ));
            }
            complete.push_str("</CompleteMultipartUpload>");
            let (_, response) = self.request(Method::POST, Some(key), &[("uploadId", id)], complete.as_bytes())?;
            if parse_xml(&response)?.name != "CompleteMultipartUploadResult" {
                return Err(problem("The bucket did not confirm the upload."));
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.request(Method::DELETE, Some(key), &[("uploadId", id)], &[]);
        }
        result
    }
}

impl ObjectStore for S3 {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MULTIPART {
            self.multipart(key, bytes, false)
        } else {
            self.request(Method::PUT, Some(key), &[], bytes).map(|_| ())
        }
    }
    fn put_verified(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MULTIPART {
            self.multipart(key, bytes, true)
        } else {
            let (headers, _) = self.request(Method::PUT, Some(key), &[], bytes)?;
            verify_receipt(&headers, bytes)
        }
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.request(Method::GET, Some(key), &[], &[]).map(|(_, bytes)| bytes)
    }
    fn delete(&self, key: &str) -> Result<()> {
        match self.request(Method::DELETE, Some(key), &[], &[]) {
            Ok(_) | Err(Error::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        self.inventory(prefix)?
            .into_iter()
            .map(|mut object| {
                let bytes = self.get(&object.key)?;
                if object.size != bytes.len() as u64 {
                    return Err(problem("A bucket file changed while it was being checked. Please sync again."));
                }
                object.hash = sha(&bytes);
                Ok(object)
            })
            .collect()
    }
    fn inventory(&self, prefix: &str) -> Result<Vec<Object>> {
        if prefix.len() > 64 || !prefix.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(problem("The cloud object prefix is invalid."));
        }
        let remote_prefix = format!("{}{prefix}", self.prefix);
        let mut token = String::new();
        let mut seen_tokens = BTreeSet::new();
        let mut objects = BTreeMap::new();
        loop {
            let mut query = vec![("list-type", "2"), ("prefix", remote_prefix.as_str())];
            if !token.is_empty() {
                query.push(("continuation-token", &token));
            }
            let (_, bytes) = self.request(Method::GET, None, &query, &[])?;
            let xml = parse_xml(&bytes)?;
            if xml.name != "ListBucketResult" {
                return Err(problem("The bucket returned an incomplete file list."));
            }
            for item in xml.children.iter().filter(|n| n.name == "Contents") {
                let key = item
                    .value("Key")
                    .and_then(|k| k.strip_prefix(&self.prefix))
                    .ok_or_else(|| problem("The bucket returned an unexpected file name."))?;
                valid_key(key)?;
                if !key.starts_with(prefix) || objects.contains_key(key) {
                    return Err(problem("The bucket returned an unexpected file list."));
                }
                let size: u64 = item
                    .value("Size")
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| problem("The bucket did not report a file size."))?;
                // Listing ETags may describe multipart or server-encrypted data. Integrity
                // comes from upload receipts and authenticated manifests, never guessed hashes.
                objects.insert(key.to_owned(), Object { key: key.into(), size, hash: String::new() });
            }
            match xml.value("IsTruncated") {
                Some("false") => break,
                Some("true") => {
                    token = xml
                        .value("NextContinuationToken")
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| problem("The bucket returned an incomplete file list."))?
                        .into();
                    if !seen_tokens.insert(token.clone()) {
                        return Err(problem("The bucket repeated a page of files."));
                    }
                }
                _ => return Err(problem("The bucket returned an incomplete file list.")),
            }
        }
        Ok(objects.into_values().collect())
    }
}

/// Prefer the provider's SHA-256 receipt. Otherwise only an ordinary single-part MD5
/// ETag can confirm these bytes (also true for each individual multipart part).
fn verify_receipt(headers: &HeaderMap, bytes: &[u8]) -> Result<()> {
    let verified = if let Some(checksum) = headers.get("x-amz-checksum-sha256") {
        checksum.to_str().ok().is_some_and(|value| value == STANDARD.encode(Sha256::digest(bytes)))
    } else {
        headers.get("etag").and_then(|value| value.to_str().ok()).is_some_and(|tag| {
            let tag = tag.strip_prefix('"').and_then(|tag| tag.strip_suffix('"')).unwrap_or(tag);
            tag.eq_ignore_ascii_case(&md5_hex(bytes))
        })
    };
    if verified {
        Ok(())
    } else {
        Err(problem("The bucket did not confirm the file's checksum. Your drive has not been moved."))
    }
}

fn valid_key(key: &str) -> Result<()> {
    if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
        Err(problem("The cloud object name is invalid."))
    } else {
        Ok(())
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
fn authorization(
    method: &str,
    url: &Url,
    headers: &BTreeMap<String, String>,
    region: &str,
    credentials: &Credentials,
    stamp: &str,
) -> String {
    let names = headers.keys().cloned().collect::<Vec<_>>().join(";");
    let canonical_headers: String =
        headers.iter().map(|(k, v)| format!("{k}:{}\n", v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    let canonical = format!(
        "{method}\n{}\n{}\n{canonical_headers}\n{names}\n{}",
        url.path(),
        url.query().unwrap_or_default(),
        headers["x-amz-content-sha256"]
    );
    let day = &stamp[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}", sha(canonical.as_bytes()));
    let date = mac(format!("AWS4{}", credentials.secret).as_bytes(), day.as_bytes());
    let region = mac(&date, region.as_bytes());
    let service = mac(&region, b"s3");
    let signing = mac(&service, b"aws4_request");
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={names},Signature={}",
        credentials.access_key,
        hex(&mac(&signing, to_sign.as_bytes()))
    )
}

// MD5 is only an S3 transfer checksum, never a security or content-addressing hash.
fn md5_hex(data: &[u8]) -> String {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613, 0xfd46_9501,
        0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193, 0xa679_438e, 0x49b4_0821,
        0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d, 0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8,
        0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed, 0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a,
        0xfffa_3942, 0x8771_f681, 0x6d9d_6122, 0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70,
        0x289b_7ec6, 0xeaa1_27fa, 0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665,
        0xf429_2244, 0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
        0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb, 0xeb86_d391,
    ];
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut block = |chunk: &[u8; 64]| {
        let words = chunk.as_chunks::<4>().0;
        let m: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(words[i]));
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(SHIFTS[i]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(rotated);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    };
    let (blocks, rest) = data.as_chunks::<64>();
    for chunk in blocks {
        block(chunk);
    }
    // The rest, a 1 bit, zeros, and the length in bits.
    let mut tail = rest.to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    for chunk in tail.as_chunks::<64>().0 {
        block(chunk);
    }
    state.iter().flat_map(|s| s.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_matches_aws_published_get_object_example() {
        // AWS S3 API reference, Signature Calculations for the Authorization Header,
        // Example: GET Object, 24 May 2013 (the example secret uses /, not +).
        // https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-header-based-auth.html
        let url = Url::parse("https://examplebucket.s3.amazonaws.com/test.txt").expect("test fixture");
        let headers = BTreeMap::from([
            ("host".into(), "examplebucket.s3.amazonaws.com".into()),
            ("range".into(), "bytes=0-9".into()),
            ("x-amz-content-sha256".into(), sha(b"")),
            ("x-amz-date".into(), "20130524T000000Z".into()),
        ]);
        let credentials = Credentials {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        assert_eq!(
            authorization("GET", &url, &headers, "us-east-1", &credentials, "20130524T000000Z"),
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn addressing_and_query_encoding_preserve_the_signed_request() {
        let mut settings = StorageSettings {
            endpoint: "https://s3.example.com".into(),
            region: "us-east-1".into(),
            bucket: "my-bucket".into(),
            ..Default::default()
        };
        let credentials = || Credentials { access_key: "EXAMPLE".into(), secret: "secret".into() };
        let id = "1".repeat(32);
        let key = "a".repeat(64);
        for addressing in [StorageAddressing::Path, StorageAddressing::VirtualHost] {
            settings.addressing = addressing;
            let store = S3::new(&settings, credentials(), &id).expect("test fixture");
            let url = store.url(Some(&key), &[("uploadId", "a +/=&é"), ("partNumber", "1")]).expect("test fixture");
            assert_eq!(url.query(), Some("partNumber=1&uploadId=a%20%2B%2F%3D%26%C3%A9"));
            assert_eq!(
                url.host_str(),
                Some(if addressing == StorageAddressing::Path { "s3.example.com" } else { "my-bucket.s3.example.com" })
            );
            assert!(url.path().ends_with(&format!("savant/{id}/{key}")));
            for key in ["../escape", "/hidden", ".savant", "a/b", "a:b"] {
                assert!(store.url(Some(key), &[]).is_err());
            }
        }
    }

    #[test]
    fn xml_entities_are_decoded_and_incomplete_documents_are_rejected() {
        let xml = parse_xml(b"<ListBucketResult xmlns=\"urn:s3\"><NextContinuationToken>a&amp;b&#43;&#x2f;</NextContinuationToken></ListBucketResult>").expect("test fixture");
        assert_eq!(xml.value("NextContinuationToken"), Some("a&b+/"));
        for xml in ["<ListBucketResult>", "<a></b>", "<a/><b/>", "<!DOCTYPE a><a/>"] {
            assert!(parse_xml(xml.as_bytes()).is_err());
        }
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use savant_core::{Drive, config::StorageLocation, location};
    use std::sync::{Arc, Mutex};
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, query_param},
    };

    fn store(endpoint: String) -> S3 {
        S3::new(
            &StorageSettings { endpoint, bucket: "test".into(), region: "us-east-1".into(), ..Default::default() },
            Credentials { access_key: "EXAMPLE".into(), secret: "secret".into() },
            &"1".repeat(32),
        )
        .expect("store")
    }

    #[test]
    fn receipts_require_a_matching_checksum_and_prefer_sha256_over_etags() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(b"The quick brown fox jumps over the lazy dog"), "9e107d9d372bb6826bd81d3542a419d6");
        assert_eq!(
            md5_hex(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
        let mut headers = HeaderMap::new();
        assert!(verify_receipt(&headers, b"abc").is_err());
        headers.insert("etag", "\"900150983cd24fb0d6963f7d28e17f72\"".parse().expect("header"));
        assert!(verify_receipt(&headers, b"abc").is_ok());
        headers.insert("x-amz-checksum-sha256", "wrong".parse().expect("header"));
        assert!(verify_receipt(&headers, b"abc").is_err());
        headers.insert("etag", "opaque-server-encryption-tag".parse().expect("header"));
        headers.insert("x-amz-checksum-sha256", STANDARD.encode(Sha256::digest(b"abc")).parse().expect("header"));
        assert!(verify_receipt(&headers, b"abc").is_ok());
        headers.remove("x-amz-checksum-sha256");
        headers.insert("etag", "\"900150983cd24fb0d6963f7d28e17f72-2\"".parse().expect("header"));
        assert!(verify_receipt(&headers, b"abc").is_err());
    }

    #[tokio::test]
    async fn pushes_check_receipts_without_downloading_uploaded_objects_and_bad_receipts_prevent_moves() {
        for receipt in ["etag", "sha256", "wrong", "missing"] {
            let server = MockServer::start().await;
            let objects = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
            let saved = objects.clone();
            Mock::given(|_: &Request| true)
                .respond_with(move |r: &Request| {
                    let mut objects = saved.lock().expect("objects");
                    match r.method.as_str() {
                        "PUT" => {
                            objects.insert(r.url.path().into(), r.body.clone());
                            let response = ResponseTemplate::new(200);
                            match receipt {
                                "etag" => response.insert_header("etag", format!("\"{}\"", md5_hex(&r.body))),
                                "sha256" => response
                                    .insert_header("x-amz-checksum-sha256", STANDARD.encode(Sha256::digest(&r.body))),
                                "wrong" => response.insert_header("etag", "\"00000000000000000000000000000000\""),
                                _ => response,
                            }
                        }
                        "GET" if r.url.query_pairs().any(|(key, _)| key == "list-type") => {
                            let prefix =
                                r.url.query_pairs().find(|(key, _)| key == "prefix").expect("prefix").1.into_owned();
                            let entries = objects
                                .iter()
                                .filter(|(path, _)| path.trim_start_matches("/test/").starts_with(&prefix))
                                .map(|(path, body)| {
                                    format!(
                                        "<Contents><Key>{}</Key><Size>{}</Size></Contents>",
                                        path.trim_start_matches("/test/"),
                                        body.len()
                                    )
                                })
                                .collect::<String>();
                            ResponseTemplate::new(200).set_body_string(format!(
                                "<ListBucketResult>{entries}<IsTruncated>false</IsTruncated></ListBucketResult>"
                            ))
                        }
                        "GET" => match objects.get(r.url.path()) {
                            Some(body) => ResponseTemplate::new(200).set_body_bytes(body.clone()),
                            None => ResponseTemplate::new(404),
                        },
                        "DELETE" => {
                            objects.remove(r.url.path());
                            ResponseTemplate::new(204)
                        }
                        _ => ResponseTemplate::new(500),
                    }
                })
                .mount(&server)
                .await;
            let endpoint = server.uri();
            let good = matches!(receipt, "etag" | "sha256");
            tokio::task::spawn_blocking(move || {
                let tmp = tempfile::tempdir().expect("tempdir");
                let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
                std::fs::write(drive.root().join("personal/note.txt"), b"original contents").expect("original");
                let store = store(endpoint);
                let result = location::move_to_cloud(&drive, &store, &[7; 32], &|_| {});
                assert_eq!(result.is_ok(), good);
                assert_eq!(
                    drive.config().expect("config").storage.location,
                    if good { StorageLocation::Cloud } else { StorageLocation::Mac }
                );
                assert_eq!(
                    std::fs::read(drive.root().join("personal/note.txt")).expect("original kept"),
                    b"original contents"
                );
                if good {
                    location::push(&drive, &store, &[7; 32], &|_| {}).expect("repeat push");
                }
            })
            .await
            .expect("task");
            let requests = server.received_requests().await.expect("requests");
            // Bucket listings and the authenticated manifest are reads; uploaded content is never downloaded.
            assert!(
                requests.iter().filter(|r| r.method == "GET" && r.url.query().is_none()).all(|r| r
                    .url
                    .path()
                    .ends_with("a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508"))
            );
            if !good {
                assert!(!requests.iter().any(|r| r.method == "PUT"
                    && r.url.path().ends_with("a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508")));
            }
        }
    }

    #[tokio::test]
    async fn multipart_checks_each_part_and_aborts_before_completion_on_a_bad_checksum() {
        for bad in [false, true] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(query_param("uploads", ""))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    "<InitiateMultipartUploadResult><UploadId>id</UploadId></InitiateMultipartUploadResult>",
                ))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("PUT"))
                .respond_with(move |r: &Request| {
                    ResponseTemplate::new(200).insert_header(
                        "etag",
                        format!("\"{}\"", if bad { md5_hex(b"wrong") } else { md5_hex(&r.body) }),
                    )
                })
                .expect(if bad { 1 } else { 2 })
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(query_param("uploadId", "id"))
                .respond_with(ResponseTemplate::new(200).set_body_string("<CompleteMultipartUploadResult/>"))
                .expect(if bad { 0 } else { 1 })
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(query_param("uploadId", "id"))
                .respond_with(ResponseTemplate::new(204))
                .expect(if bad { 1 } else { 0 })
                .mount(&server)
                .await;
            let endpoint = server.uri();
            tokio::task::spawn_blocking(move || {
                assert_eq!(store(endpoint).multipart(&"a".repeat(64), &vec![42; PART + 1], true).is_err(), bad);
            })
            .await
            .expect("task");
            assert!(!server.received_requests().await.expect("requests").iter().any(|r| r.method == "GET"));
        }
    }
}
