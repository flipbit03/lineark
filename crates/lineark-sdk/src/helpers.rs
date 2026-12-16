//! HTTP helpers for Linear file operations.
//!
//! Linear's file handling works outside the GraphQL API: uploads go to Google
//! Cloud Storage via signed URLs, and downloads fetch from Linear's CDN. These
//! helpers use the SDK's internal HTTP client so consumers don't need a separate
//! `reqwest` dependency.

use crate::client::Client;
use crate::error::LinearError;
use crate::telemetry::{self, Transfer};

/// Longest error body read from a file upload or download (the rest is never read).
const MAX_ERROR_BODY: usize = 4 * 1024;

/// Metadata about a successfully downloaded file.
///
/// Its `Debug` output shows the byte count, not the bytes.
#[derive(Clone)]
pub struct DownloadResult {
    /// The raw file bytes.
    pub bytes: Vec<u8>,
    /// Content-Type header from the response, if present.
    pub content_type: Option<String>,
}

impl std::fmt::Debug for DownloadResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadResult")
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .field("content_type", &self.content_type)
            .finish()
    }
}

/// Whether `url` has exactly the scheme, host and port of `origin`.
fn same_origin(url: &url::Url, origin: &url::Url) -> bool {
    url.origin() == origin.origin()
}

/// The body of a failed file transfer, cut at [`MAX_ERROR_BODY`] with a note. A
/// storage provider's error page can be large or echo request details, and only the
/// first 4 KiB are read.
async fn error_body(mut response: reqwest::Response) -> String {
    let announced = response.content_length();
    let mut kept: Vec<u8> = Vec::new();
    let mut cut = false;
    while let Ok(Some(chunk)) = response.chunk().await {
        let room = MAX_ERROR_BODY - kept.len();
        if chunk.len() > room {
            kept.extend_from_slice(&chunk[..room]);
            cut = true;
            break;
        }
        kept.extend_from_slice(&chunk);
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if cut || announced.is_some_and(|n| n > MAX_ERROR_BODY as u64) {
        match announced {
            Some(n) => text.push_str(&format!("… (truncated, {n} bytes)")),
            None => text.push_str("… (truncated)"),
        }
    }
    text
}

/// A configured download; see [`Client::download`].
#[must_use = "a download does nothing until `.bytes()` or `.to_writer()` is awaited"]
pub struct Download<'a> {
    client: &'a Client,
    url: String,
    linear_only: bool,
    max_size: Option<u64>,
}

/// What [`Download::to_writer`] wrote.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DownloadInfo {
    /// Bytes written to the writer.
    pub bytes_written: u64,
    /// Content-Type header from the response, if present.
    pub content_type: Option<String>,
}

impl Download<'_> {
    /// Refuse any URL whose scheme, host and port aren't the uploads origin
    /// ([`Endpoints::uploads_origin`](crate::Endpoints::uploads_origin), by default
    /// `https://uploads.linear.app`) with [`LinearError::DownloadRefused`], before any
    /// request. Use it for URLs taken from user content (server-side request forgery).
    /// Redirects from the uploads origin are still followed: where Linear sends the
    /// client is Linear's decision.
    pub fn linear_only(mut self) -> Self {
        self.linear_only = true;
        self
    }

    /// The size limit for this download, overriding the client's
    /// [`with_max_download_size`](Client::with_max_download_size).
    pub fn max_size(mut self, bytes: u64) -> Self {
        self.max_size = Some(bytes);
        self
    }

    /// Read the whole file into memory (refused above the size limit).
    pub async fn bytes(self) -> Result<DownloadResult, LinearError> {
        let span = self.span();
        telemetry::in_span(&span, async {
            let (mut response, limit) = self.start(&span).await?;
            let status = response.status().as_u16();
            let content_type = content_type(&response);
            // Content-Length was checked against the limit in `start`; preallocate at
            // most 8 MiB, so a huge announced length can't abort the process.
            let announced = response.content_length().unwrap_or(0).min(8 * 1024 * 1024);
            let mut bytes = Vec::with_capacity(announced as usize);
            while let Some(chunk) = response.chunk().await? {
                let received = (bytes.len() + chunk.len()) as u64;
                if received > limit {
                    return Err(LinearError::DownloadTooLarge { limit, received });
                }
                bytes.extend_from_slice(&chunk);
            }
            telemetry::record_transfer(&span, status, Some(bytes.len() as u64));
            Ok(DownloadResult {
                bytes,
                content_type,
            })
        })
        .await
    }

    /// Stream the file into `writer`, chunk by chunk (refused above the size limit,
    /// checked against `Content-Length` first, then as chunks arrive). On an error,
    /// what was already written stays in `writer`: the caller owns it and its cleanup.
    pub async fn to_writer<W: tokio::io::AsyncWrite + Unpin>(
        self,
        writer: &mut W,
    ) -> Result<DownloadInfo, LinearError> {
        use tokio::io::AsyncWriteExt;
        let span = self.span();
        telemetry::in_span(&span, async {
            let (mut response, limit) = self.start(&span).await?;
            let status = response.status().as_u16();
            let content_type = content_type(&response);
            let mut written: u64 = 0;
            while let Some(chunk) = response.chunk().await? {
                let received = written + chunk.len() as u64;
                if received > limit {
                    return Err(LinearError::DownloadTooLarge { limit, received });
                }
                writer.write_all(&chunk).await.map_err(|e| {
                    LinearError::Internal(format!("Failed to write the download: {e}"))
                })?;
                written = received;
            }
            writer
                .flush()
                .await
                .map_err(|e| LinearError::Internal(format!("Failed to write the download: {e}")))?;
            telemetry::record_transfer(&span, status, Some(written));
            Ok(DownloadInfo {
                bytes_written: written,
                content_type,
            })
        })
        .await
    }

    fn span(&self) -> telemetry::Span {
        let host = url::Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string));
        telemetry::transfer_span(Transfer::Download, host.as_deref())
    }

    /// Check the origin, send the request (with the token only to the uploads origin),
    /// and check the status and `Content-Length`. Returns the response and the limit.
    async fn start(&self, span: &telemetry::Span) -> Result<(reqwest::Response, u64), LinearError> {
        let parsed = url::Url::parse(&self.url).ok();
        let uploads = self.client.endpoints().uploads_origin();
        let to_uploads = parsed.as_ref().is_some_and(|u| same_origin(u, uploads));
        if self.linear_only && !to_uploads {
            return Err(LinearError::DownloadRefused {
                host: parsed
                    .as_ref()
                    .and_then(|u| u.host_str().map(str::to_string)),
                allowed: uploads.origin().ascii_serialization(),
            });
        }
        // Only the uploads origin gets the credential; a refused one is renewed and
        // sent once more, as for GraphQL requests.
        let mut auth_retried = false;
        let response = loop {
            let cred = if to_uploads {
                Some(self.client.auth().credential().await?)
            } else {
                None
            };
            let mut request = self
                .client
                .http()
                .get(&self.url)
                .header("User-Agent", self.client.user_agent().clone());
            if let Some(cred) = &cred {
                request = request.header("Authorization", cred.header_value());
            }
            let response = request.send().await?;
            let status = response.status();
            telemetry::record_transfer(span, status.as_u16(), None);
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                if let Some(cred) = &cred {
                    if self.client.auth().refused(cred) {
                        auth_retried = true;
                        continue;
                    }
                }
            }
            if !status.is_success() {
                return Err(LinearError::HttpError {
                    status: status.as_u16(),
                    body: error_body(response).await,
                });
            }
            break response;
        };
        let limit = self.max_size.unwrap_or(self.client.max_download_size());
        if let Some(len) = response.content_length().filter(|len| *len > limit) {
            return Err(LinearError::DownloadTooLarge {
                limit,
                received: len,
            });
        }
        Ok((response, limit))
    }
}

fn content_type(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

/// Metadata returned after a successful two-step file upload.
#[derive(Debug, Clone)]
pub struct UploadResult {
    /// The permanent asset URL for referencing this file in comments, descriptions, etc.
    pub asset_url: String,
}

impl Client {
    /// Download a file from a URL.
    ///
    /// Handles Linear's signed/expiring CDN URLs (e.g. `https://uploads.linear.app/...`)
    /// as well as any other publicly accessible URL. Returns the raw bytes and
    /// content type so the caller can write them to disk or process them further.
    ///
    /// The token is sent only to the uploads origin (scheme, host and port of
    /// [`Endpoints::uploads_origin`](crate::Endpoints::uploads_origin), by default
    /// `https://uploads.linear.app`); every other URL is fetched without it. The file is
    /// held in memory, so it's refused above [`with_max_download_size`](Self::with_max_download_size)
    /// (100 MiB by default).
    ///
    /// **Untrusted URLs:** this fetches any URL it is given. For URLs taken from user
    /// content, use `download(url).linear_only()`, which refuses anything but Linear's
    /// file host (server-side request forgery).
    ///
    /// # Errors
    ///
    /// Returns [`LinearError::HttpError`] if the server responds with a non-2xx status
    /// (its body cut at 4 KiB), [`LinearError::DownloadTooLarge`] above the size
    /// limit, or [`LinearError::Network`] if the request fails at the transport level
    /// (the URL in it has no query string).
    ///
    /// # Example
    ///
    /// ```no_run
    /// # async fn example() -> Result<(), lineark_sdk::LinearError> {
    /// let client = lineark_sdk::Client::from_env()?;
    /// let result = client.download_url("https://uploads.linear.app/...").await?;
    /// std::fs::write("output.png", &result.bytes).unwrap();
    /// # Ok(())
    /// # }
    /// ```
    pub async fn download_url(&self, url: &str) -> Result<DownloadResult, LinearError> {
        self.download(url).bytes().await
    }

    /// A download of `url`, to configure before running it: [`Download::linear_only`]
    /// refuses anything but Linear's file host, [`Download::max_size`] overrides the
    /// client's cap, then [`Download::bytes`] reads it into memory or
    /// [`Download::to_writer`] streams it.
    ///
    /// ```no_run
    /// # async fn example(client: lineark_sdk::Client, url: &str) -> Result<(), lineark_sdk::LinearError> {
    /// // A file linked in issue text (anyone can write it): only from Linear, streamed
    /// // (here into memory; a `tokio::fs::File` works the same way).
    /// let mut out: Vec<u8> = Vec::new();
    /// let info = client.download(url).linear_only().to_writer(&mut out).await?;
    /// println!("{} bytes", info.bytes_written);
    /// # Ok(())
    /// # }
    /// ```
    pub fn download(&self, url: &str) -> Download<'_> {
        Download {
            client: self,
            url: url.to_string(),
            linear_only: false,
            max_size: None,
        }
    }

    /// Upload a file to Linear's cloud storage.
    ///
    /// This is a two-step process:
    /// 1. Call the [`fileUpload`](Client::file_upload) GraphQL mutation to obtain
    ///    a signed upload URL and required headers from Linear.
    /// 2. `PUT` the raw file bytes to that signed URL (a Google Cloud Storage endpoint).
    ///
    /// On success, returns an [`UploadResult`] containing the permanent `asset_url`
    /// that can be referenced in issue descriptions, comments, or attachments.
    ///
    /// # Arguments
    ///
    /// * `filename` — The original filename (e.g. `"screenshot.png"`). Linear uses this
    ///   for display and content-type inference on its side.
    /// * `content_type` — MIME type of the file (e.g. `"image/png"`).
    /// * `bytes` — The raw file content.
    /// * `make_public` — If `true`, the uploaded file will be publicly accessible
    ///   without authentication.
    ///
    /// # Errors
    ///
    /// Returns an error if the `fileUpload` mutation fails, if the signed URL
    /// upload fails, or if the response is missing expected fields.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # async fn example() -> Result<(), lineark_sdk::LinearError> {
    /// let client = lineark_sdk::Client::from_env()?;
    /// let bytes = std::fs::read("screenshot.png").unwrap();
    /// let result = client
    ///     .upload_file("screenshot.png", "image/png", bytes, false)
    ///     .await?;
    /// println!("Uploaded to: {}", result.asset_url);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn upload_file(
        &self,
        filename: &str,
        content_type: &str,
        bytes: Vec<u8>,
        make_public: bool,
    ) -> Result<UploadResult, LinearError> {
        let size = bytes.len() as i64;

        // Step 1: Request a signed upload URL from Linear's API.
        // We use a custom query instead of the generated `file_upload` method
        // because we need the nested `headers { key value }` field which the
        // codegen omits (it only includes scalar fields).
        let variables = serde_json::json!({
            "metaData": null,
            "makePublic": if make_public { Some(true) } else { None::<bool> },
            "size": size,
            "contentType": content_type,
            "filename": filename,
        });
        let name = self.op_name_plain("FileUpload");
        let query = format!(
            "mutation {name}($metaData: JSON, $makePublic: Boolean, $size: Int!, \
             $contentType: String!, $filename: String!) {{ \
             fileUpload(metaData: $metaData, makePublic: $makePublic, size: $size, \
             contentType: $contentType, filename: $filename) {{ \
             success uploadFile {{ filename contentType size uploadUrl assetUrl \
             headers {{ key value }} }} }} }}"
        );
        let payload = self
            .execute_at::<serde_json::Value>(
                crate::document::OperationKind::Mutation,
                Some(&name),
                &query,
                variables,
                &["fileUpload"],
            )
            .await?;

        if payload.get("success").and_then(|v| v.as_bool()) != Some(true) {
            // `uploadFile` would hold the signed upload URL: keep it out of the error.
            let mut payload = payload;
            if let Some(obj) = payload.as_object_mut() {
                obj.remove("uploadFile");
            }
            return Err(LinearError::MutationFailed {
                operation: "fileUpload".to_string(),
                payload,
            });
        }

        let upload_file = payload.get("uploadFile").ok_or_else(|| {
            LinearError::MissingData("No 'uploadFile' in fileUpload response".to_string())
        })?;

        let upload_url = upload_file
            .get("uploadUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                LinearError::MissingData("No 'uploadUrl' in fileUpload response".to_string())
            })?;

        let asset_url = upload_file
            .get("assetUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                LinearError::MissingData("No 'assetUrl' in fileUpload response".to_string())
            })?
            .to_string();

        // Collect upload headers prescribed by Linear.
        let headers: Vec<(String, String)> = upload_file
            .get("headers")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|h| {
                        let key = h.get("key")?.as_str()?.to_string();
                        let val = h.get("value")?.as_str()?.to_string();
                        Some((key, val))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Step 2: PUT the file bytes to the signed upload URL.
        let span = telemetry::transfer_span(Transfer::Upload, None);
        let size = bytes.len() as u64;
        let request = self
            .http()
            .put(upload_url)
            .header("User-Agent", self.user_agent().clone())
            .header("Content-Type", content_type)
            .body(bytes);

        // Linear's prescribed headers replace ours (`header()` would append a second).
        let mut prescribed = reqwest::header::HeaderMap::new();
        for (key, value) in &headers {
            if let (Ok(k), Ok(v)) = (
                reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                reqwest::header::HeaderValue::from_str(value),
            ) {
                prescribed.insert(k, v);
            }
        }
        let mut request = request.build().map_err(LinearError::from)?;
        for (k, v) in prescribed {
            if let Some(k) = k {
                request.headers_mut().insert(k, v);
            }
        }

        let http = self.http().clone();
        let put = async {
            let response = http.execute(request).await?;
            let status = response.status();
            let sent = status.is_success().then_some(size);
            telemetry::record_transfer(&span, status.as_u16(), sent);
            if !status.is_success() {
                return Err(LinearError::HttpError {
                    status: status.as_u16(),
                    body: error_body(response).await,
                });
            }
            Ok(())
        };
        telemetry::in_span(&span, put).await?;

        Ok(UploadResult { asset_url })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn test_client_with_base(base_url: &str) -> Client {
        Client::from_token("test-token")
            .unwrap()
            .with_api_base(base_url)
            .unwrap()
    }

    // ── download_url ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn download_url_sends_no_auth_to_other_hosts() {
        let server = MockServer::start().await;
        // This test verifies that for non-Linear URLs, no Authorization header is sent.
        // We can check by mounting a mock that requires NO auth header.
        Mock::given(method("GET"))
            .and(path("/external/file.png"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(vec![1, 2, 3])
                    .insert_header("content-type", "image/png"),
            )
            .mount(&server)
            .await;

        let client = test_client_with_base(&server.uri());
        let url = format!("{}/external/file.png", server.uri());
        let result = client.download_url(&url).await.unwrap();
        assert_eq!(result.bytes, vec![1, 2, 3]);

        // Verify the request did NOT include an Authorization header
        // (the URL is not the uploads origin)
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let auth_header = requests[0].headers.get("authorization");
        assert!(
            auth_header.is_none(),
            "Authorization header should not be sent to non-Linear URLs"
        );
    }

    #[tokio::test]
    async fn download_url_returns_bytes_and_content_type() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/test.png"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(vec![0x89, 0x50, 0x4E, 0x47]) // PNG magic bytes
                    .insert_header("content-type", "image/png"),
            )
            .mount(&server)
            .await;

        let client = test_client_with_base(&server.uri());
        let url = format!("{}/files/test.png", server.uri());
        let result = client.download_url(&url).await.unwrap();

        assert_eq!(result.bytes, vec![0x89, 0x50, 0x4E, 0x47]);
        assert_eq!(result.content_type, Some("image/png".to_string()));
    }

    #[tokio::test]
    async fn download_url_sends_token_to_uploads_origin() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/a.png"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8]))
            .mount(&server)
            .await;
        let endpoints = crate::Endpoints::linear()
            .with_uploads_origin(&server.uri())
            .unwrap();
        let client = Client::from_token("test-token")
            .unwrap()
            .with_endpoints(endpoints);
        client
            .download_url(&format!("{}/files/a.png", server.uri()))
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests[0].headers.get("authorization").unwrap(),
            "test-token"
        );
    }

    #[tokio::test]
    async fn download_url_without_content_type_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/raw"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"raw data".to_vec()))
            .mount(&server)
            .await;

        let client = test_client_with_base(&server.uri());
        let url = format!("{}/files/raw", server.uri());
        let result = client.download_url(&url).await.unwrap();

        assert_eq!(result.bytes, b"raw data");
        assert_eq!(result.content_type, None);
    }

    #[tokio::test]
    async fn download_url_404_returns_http_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/missing"))
            .respond_with(ResponseTemplate::new(404).set_body_string("Not Found"))
            .mount(&server)
            .await;

        let client = test_client_with_base(&server.uri());
        let url = format!("{}/files/missing", server.uri());
        let result = client.download_url(&url).await;

        assert!(result.is_err());
        match result.unwrap_err() {
            LinearError::HttpError { status, body } => {
                assert_eq!(status, 404);
                assert_eq!(body, "Not Found");
            }
            other => panic!("expected HttpError, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn download_url_500_returns_http_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/error"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Internal Server Error"))
            .mount(&server)
            .await;

        let client = test_client_with_base(&server.uri());
        let url = format!("{}/files/error", server.uri());
        let result = client.download_url(&url).await;

        assert!(result.is_err());
        match result.unwrap_err() {
            LinearError::HttpError { status, .. } => assert_eq!(status, 500),
            other => panic!("expected HttpError, got: {:?}", other),
        }
    }

    // ── secret hygiene and limits ───────────────────────────────────────────

    fn closed_port() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }

    /// A one-shot HTTP server that answers with a chunked body (no Content-Length).
    async fn chunked_server(chunks: Vec<Vec<u8>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let mut out =
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    .to_vec();
            for c in chunks {
                out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
                out.extend_from_slice(&c);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"0\r\n\r\n");
            let _ = sock.write_all(&out).await;
        });
        format!("http://{addr}/file")
    }

    async fn serve_bytes(n: usize) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; n]))
            .mount(&server)
            .await;
        server
    }

    // ── #202: signed URLs, linear_only, streaming ───────────────────────────

    async fn graphql_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "data": { "viewer": { "id": "u" } } })),
            )
            .mount(&server)
            .await;
        server
    }

    async fn viewer(client: &Client) {
        client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn signed_file_urls_header_sent() {
        let server = graphql_server().await;
        let plain = test_client_with_base(&server.uri());
        let signed = plain
            .clone()
            .with_signed_file_urls(std::time::Duration::from_secs(90));
        viewer(&signed).await;
        viewer(&plain).await;
        let r = server.received_requests().await.unwrap();
        assert_eq!(
            r[0].headers.get("public-file-urls-expire-in").unwrap(),
            "90"
        );
        assert!(r[1].headers.get("public-file-urls-expire-in").is_none());
    }

    #[tokio::test]
    async fn signed_file_urls_rounds_up_subsecond() {
        let server = graphql_server().await;
        let c = test_client_with_base(&server.uri())
            .with_signed_file_urls(std::time::Duration::from_millis(300));
        viewer(&c).await;
        let r = server.received_requests().await.unwrap();
        assert_eq!(r[0].headers.get("public-file-urls-expire-in").unwrap(), "1");
    }

    fn uploads_client(uploads: &MockServer) -> Client {
        let endpoints = crate::Endpoints::linear()
            .with_uploads_origin(&uploads.uri())
            .unwrap();
        Client::from_token("test-token")
            .unwrap()
            .with_endpoints(endpoints)
    }

    #[tokio::test]
    async fn linear_only_refuses_other_origin() {
        let uploads = serve_bytes(1).await;
        let other = serve_bytes(1).await;
        let err = uploads_client(&uploads)
            .download(&format!("{}/x", other.uri()))
            .linear_only()
            .bytes()
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LinearError::DownloadRefused { host: Some(h), .. } if h == "127.0.0.1"),
            "{err:?}"
        );
        assert!(err.to_string().contains("(linear_only)"), "{err}");
        assert!(other.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn linear_only_allows_uploads_origin() {
        let uploads = serve_bytes(4).await;
        let r = uploads_client(&uploads)
            .download(&format!("{}/f", uploads.uri()))
            .linear_only()
            .bytes()
            .await
            .unwrap();
        assert_eq!(r.bytes.len(), 4);
    }

    #[tokio::test]
    async fn linear_only_follows_redirect_from_uploads_origin() {
        let storage = serve_bytes(3).await;
        let uploads = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/blob", storage.uri())),
            )
            .mount(&uploads)
            .await;
        let r = uploads_client(&uploads)
            .download(&format!("{}/f", uploads.uri()))
            .linear_only()
            .bytes()
            .await
            .unwrap();
        assert_eq!(r.bytes.len(), 3);
        let rs = storage.received_requests().await.unwrap();
        assert!(rs[0].headers.get("authorization").is_none());
    }

    #[tokio::test]
    async fn to_writer_streams_chunks() {
        let body: Vec<u8> = (0..3 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(body.clone())
                    .insert_header("content-type", "application/octet-stream"),
            )
            .mount(&server)
            .await;
        let mut out = Vec::new();
        let info = Client::from_token("t")
            .unwrap()
            .download(&format!("{}/f", server.uri()))
            .to_writer(&mut out)
            .await
            .unwrap();
        assert_eq!(info.bytes_written, body.len() as u64);
        assert_eq!(
            info.content_type.as_deref(),
            Some("application/octet-stream")
        );
        assert!(out == body);
    }

    #[tokio::test]
    async fn to_writer_respects_cap_mid_stream() {
        let mib = 1024 * 1024;
        let url = chunked_server(vec![vec![1; mib / 2]; 6]).await;
        let mut out = Vec::new();
        let err = Client::from_token("t")
            .unwrap()
            .download(&url)
            .max_size(mib as u64)
            .to_writer(&mut out)
            .await
            .unwrap_err();
        assert!(
            matches!(err, LinearError::DownloadTooLarge { .. }),
            "{err:?}"
        );
        assert!(out.len() <= mib, "{} bytes written", out.len());
    }

    #[tokio::test]
    async fn max_size_overrides_client_cap() {
        let server = serve_bytes(20).await;
        let client = Client::from_token("t").unwrap().with_max_download_size(10);
        let url = format!("{}/f", server.uri());
        assert!(matches!(
            client.download(&url).bytes().await,
            Err(LinearError::DownloadTooLarge { .. })
        ));
        let r = client.download(&url).max_size(100).bytes().await.unwrap();
        assert_eq!(r.bytes.len(), 20);
    }

    #[test]
    fn client_debug_redacts_token() {
        let client = Client::from_token("lin_api_SECRET123").unwrap();
        let debug = format!("{client:?}");
        assert!(!debug.contains("SECRET123"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn download_result_debug_hides_bytes() {
        let r = DownloadResult {
            bytes: vec![42; 1000],
            content_type: Some("image/png".into()),
        };
        let debug = format!("{r:?}");
        assert!(debug.contains("<1000 bytes>"), "{debug}");
        assert!(!debug.contains("42, 42"), "{debug}");
    }

    #[test]
    fn origin_match_requires_scheme_host_port() {
        let origin = url::Url::parse("https://uploads.linear.app").unwrap();
        let yes = |u: &str| same_origin(&url::Url::parse(u).unwrap(), &origin);
        assert!(yes("https://uploads.linear.app/a/b.png?x=1"));
        assert!(yes("https://uploads.linear.app:443/a"));
        assert!(!yes("http://uploads.linear.app/a"));
        assert!(!yes("https://uploads.linear.app:8443/a"));
        assert!(!yes("https://public.linear.app/a"));
        assert!(!yes("https://uploads.linear.app.evil.com/a"));
        assert!(yes("https://UPLOADS.Linear.app/a"));
        assert!(!yes("https://uploads.linear.app./a"));
        // Userinfo doesn't change the origin: the host is the right one.
        assert!(yes("https://x@uploads.linear.app/a"));
    }

    #[tokio::test]
    async fn upload_put_error_has_no_signature() {
        let server = MockServer::start().await;
        let upload_url = format!(
            "http://127.0.0.1:{}/bucket/obj?X-Goog-Signature=SIGNATURE123&X-Goog-Credential=CRED#frag",
            closed_port()
        );
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "fileUpload": { "success": true, "uploadFile": {
                    "uploadUrl": upload_url, "assetUrl": "https://uploads.linear.app/x",
                    "filename": "a.png", "contentType": "image/png", "size": 1, "headers": []
                } } }
            })))
            .mount(&server)
            .await;
        let err = test_client_with_base(&server.uri())
            .upload_file("a.png", "image/png", vec![1], false)
            .await
            .unwrap_err();
        for text in [err.to_string(), format!("{err:?}")] {
            assert!(!text.contains("SIGNATURE123"), "{text}");
            assert!(!text.contains("CRED"), "{text}");
            assert!(!text.contains("frag"), "{text}");
            assert!(text.contains("127.0.0.1"), "{text}");
        }
    }

    #[tokio::test]
    async fn download_error_has_no_query() {
        let client = Client::from_token("test-token").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/files/a.png?signature=SIG",
            closed_port()
        );
        let err = client.download_url(&url).await.unwrap_err();
        for text in [err.to_string(), format!("{err:?}")] {
            assert!(!text.contains("signature=SIG"), "{text}");
            assert!(text.contains("/files/a.png"), "{text}");
        }
    }

    #[tokio::test]
    async fn download_rejects_content_length_over_cap() {
        let server = serve_bytes(20).await;
        let err = Client::from_token("t")
            .unwrap()
            .with_max_download_size(10)
            .download_url(&format!("{}/f", server.uri()))
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                LinearError::DownloadTooLarge {
                    limit: 10,
                    received: 20
                }
            ),
            "{err:?}"
        );
        assert!(err.to_string().contains("with_max_download_size"), "{err}");
    }

    #[tokio::test]
    async fn download_rejects_chunked_body_over_cap() {
        let url = chunked_server(vec![vec![1; 6], vec![2; 6], vec![3; 6]]).await;
        let err = Client::from_token("t")
            .unwrap()
            .with_max_download_size(10)
            .download_url(&url)
            .await
            .unwrap_err();
        assert!(
            matches!(err, LinearError::DownloadTooLarge { limit: 10, received } if received > 10),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn download_chunked_body_under_cap_succeeds() {
        let url = chunked_server(vec![vec![1; 4], vec![2; 4]]).await;
        let r = Client::from_token("t")
            .unwrap()
            .with_max_download_size(10)
            .download_url(&url)
            .await
            .unwrap();
        assert_eq!(r.bytes.len(), 8);
    }

    #[tokio::test]
    async fn download_at_cap_succeeds() {
        let server = serve_bytes(10).await;
        let r = Client::from_token("t")
            .unwrap()
            .with_max_download_size(10)
            .download_url(&format!("{}/f", server.uri()))
            .await
            .unwrap();
        assert_eq!(r.bytes.len(), 10);
    }

    #[tokio::test]
    async fn token_sent_only_to_uploads_origin() {
        let a = serve_bytes(1).await;
        let b = serve_bytes(1).await;
        let endpoints = crate::Endpoints::linear()
            .with_uploads_origin(&a.uri())
            .unwrap();
        let client = Client::from_token("test-token")
            .unwrap()
            .with_endpoints(endpoints);
        client
            .download_url(&format!("{}/f", a.uri()))
            .await
            .unwrap();
        client
            .download_url(&format!("{}/f", b.uri()))
            .await
            .unwrap();
        let ra = a.received_requests().await.unwrap();
        let rb = b.received_requests().await.unwrap();
        assert_eq!(ra[0].headers.get("authorization").unwrap(), "test-token");
        assert!(rb[0].headers.get("authorization").is_none());
    }

    #[tokio::test]
    async fn no_token_to_other_linear_hosts_or_plain_http() {
        // Real host names, resolved to the mock: the default uploads origin is
        // https://uploads.linear.app, so neither another *.linear.app host nor plain
        // http on uploads.linear.app gets the token.
        let server = serve_bytes(1).await;
        let addr = *server.address();
        let http = crate::http_client_builder()
            .resolve("public.linear.app", addr)
            .resolve("uploads.linear.app", addr)
            .build()
            .unwrap();
        let client = Client::from_token("test-token")
            .unwrap()
            .with_http_client(http);
        let port = addr.port();
        for url in [
            format!("http://public.linear.app:{port}/f"),
            format!("http://uploads.linear.app:{port}/f"),
        ] {
            client.download_url(&url).await.unwrap();
        }
        for r in server.received_requests().await.unwrap() {
            assert!(r.headers.get("authorization").is_none(), "{:?}", r.url);
        }
    }

    #[tokio::test]
    async fn redirect_to_other_host_drops_token() {
        let b = serve_bytes(3).await;
        let a = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", format!("{}/moved", b.uri())),
            )
            .mount(&a)
            .await;
        let endpoints = crate::Endpoints::linear()
            .with_uploads_origin(&a.uri())
            .unwrap();
        let client = Client::from_token("test-token")
            .unwrap()
            .with_endpoints(endpoints);
        let r = client
            .download_url(&format!("{}/f", a.uri()))
            .await
            .unwrap();
        assert_eq!(r.bytes.len(), 3);
        let ra = a.received_requests().await.unwrap();
        let rb = b.received_requests().await.unwrap();
        assert_eq!(ra[0].headers.get("authorization").unwrap(), "test-token");
        assert_eq!(rb.len(), 1);
        assert!(
            rb[0].headers.get("authorization").is_none(),
            "the redirect target must not get the token"
        );
    }

    #[tokio::test]
    async fn file_error_body_is_truncated() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500).set_body_string("x".repeat(10 * 1024)))
            .mount(&server)
            .await;
        let err = Client::from_token("t")
            .unwrap()
            .download_url(&format!("{}/f", server.uri()))
            .await
            .unwrap_err();
        match err {
            LinearError::HttpError { status, body } => {
                assert_eq!(status, 500);
                assert!(body.starts_with(&"x".repeat(MAX_ERROR_BODY)), "{body}");
                assert!(body.ends_with("… (truncated, 10240 bytes)"), "{body}");
                assert!(body.len() <= MAX_ERROR_BODY + "… (truncated, 10240 bytes)".len());
                assert!(body.len() < MAX_ERROR_BODY + 64);
            }
            other => panic!("expected HttpError, got {other:?}"),
        }
    }

    // ── upload_file ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn upload_file_two_step_flow() {
        let server = MockServer::start().await;
        let upload_url = format!("{}/upload-target", server.uri());
        let asset_url = "https://linear-uploads.example.com/asset/test.png";

        // Step 1: Mock the fileUpload GraphQL mutation.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "fileUpload": {
                        "success": true,
                        "uploadFile": {
                            "uploadUrl": upload_url,
                            "assetUrl": asset_url,
                            "filename": "test.png",
                            "contentType": "image/png",
                            "size": 4,
                            "headers": [
                                { "key": "x-goog-meta-test", "value": "123" }
                            ]
                        }
                    }
                }
            })))
            .mount(&server)
            .await;

        // Step 2: Mock the PUT to the signed upload URL.
        Mock::given(method("PUT"))
            .and(path("/upload-target"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let client = Client::from_token("test-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let bytes = vec![0x89, 0x50, 0x4E, 0x47]; // PNG magic
        let result = client
            .upload_file("test.png", "image/png", bytes, false)
            .await
            .unwrap();

        assert_eq!(result.asset_url, asset_url);

        // Verify both requests were made.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests.len(),
            2,
            "should have made 2 requests (mutation + PUT)"
        );
        assert_eq!(requests[0].method.as_str(), "POST"); // GraphQL mutation
        assert_eq!(requests[1].method.as_str(), "PUT"); // File upload
    }

    #[tokio::test]
    async fn file_upload_success_false_is_mutation_failed() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "fileUpload": {
                        "success": false
                    }
                }
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("test-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result = client
            .upload_file("test.png", "image/png", vec![1, 2, 3], false)
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            LinearError::MutationFailed { operation, payload } => {
                assert_eq!(operation, "fileUpload");
                assert_eq!(payload["success"], false);
                assert!(payload.get("uploadFile").is_none());
            }
            other => panic!("expected MutationFailed, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn upload_file_put_failure_returns_http_error() {
        let server = MockServer::start().await;
        let upload_url = format!("{}/upload-target", server.uri());

        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "fileUpload": {
                        "success": true,
                        "uploadFile": {
                            "uploadUrl": upload_url,
                            "assetUrl": "https://example.com/asset.png",
                            "headers": []
                        }
                    }
                }
            })))
            .mount(&server)
            .await;

        Mock::given(method("PUT"))
            .and(path("/upload-target"))
            .respond_with(ResponseTemplate::new(403).set_body_string("Forbidden"))
            .mount(&server)
            .await;

        let client = Client::from_token("test-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result = client
            .upload_file("test.png", "image/png", vec![1, 2, 3], false)
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            LinearError::HttpError { status, body } => {
                assert_eq!(status, 403);
                assert_eq!(body, "Forbidden");
            }
            other => panic!("expected HttpError, got: {:?}", other),
        }
    }
}
