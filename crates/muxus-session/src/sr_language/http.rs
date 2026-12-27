//! What the SR language service asks of the network: the `fetch` the TypeScript service takes
//! as an option. A small trait, so tests never reach the network, and the real client: the
//! updater's (hyper over rustls with the webpki roots, redirects followed).

use async_trait::async_trait;
use http_body_util::BodyExt as _;

use crate::updater::http::HyperHttp;

/// Bytes that arrive in pieces: the body of an answer.
#[async_trait]
pub trait ByteSource: Send {
    /// The next piece, `None` at the end, or why the transfer broke off.
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String>;
}

/// The answer to a GET.
pub struct SrHttpResponse {
    pub status: u16,
    /// What the server said the body's length is.
    pub content_length: Option<u64>,
    pub body: Box<dyn ByteSource>,
}

impl std::fmt::Debug for SrHttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrHttpResponse")
            .field("status", &self.status)
            .field("content_length", &self.content_length)
            .finish_non_exhaustive()
    }
}

impl SrHttpResponse {
    /// A 2xx answer (`response.ok`).
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// An answer whose body is at hand.
    pub fn bytes(status: u16, body: impl Into<Vec<u8>>) -> Self {
        let body = body.into();
        Self {
            status,
            content_length: Some(body.len() as u64),
            body: Box::new(Pieces(vec![Ok(body)].into())),
        }
    }

    /// An answer whose body arrives in these pieces; an `Err` piece breaks the transfer off.
    pub fn pieces(status: u16, pieces: Vec<Result<Vec<u8>, String>>) -> Self {
        Self {
            status,
            content_length: None,
            body: Box::new(Pieces(pieces.into())),
        }
    }

    /// The whole body, refused past `limit` bytes.
    pub async fn into_bytes(mut self, limit: usize) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        while let Some(piece) = self.body.next().await? {
            if bytes.len() + piece.len() > limit {
                return Err("the answer is too large".into());
            }
            bytes.extend_from_slice(&piece);
        }
        Ok(bytes)
    }
}

struct Pieces(std::collections::VecDeque<Result<Vec<u8>, String>>);

#[async_trait]
impl ByteSource for Pieces {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0.pop_front().transpose()
    }
}

/// The network as the service uses it.
#[async_trait]
pub trait SrHttp: Send + Sync {
    /// GET `url`, following redirects. An answer of any status is `Ok`; `Err` says why none
    /// came.
    async fn get(&self, url: &str, accept: Option<&str>) -> Result<SrHttpResponse, String>;
}

/// The real network.
pub struct HyperSrHttp {
    client: HyperHttp,
}

impl HyperSrHttp {
    /// `user_agent` names the client to GitHub, whose API refuses requests without one.
    pub fn new(user_agent: &str) -> Self {
        Self {
            client: HyperHttp::with_user_agent(user_agent),
        }
    }
}

struct HyperBody(hyper::body::Incoming);

#[async_trait]
impl ByteSource for HyperBody {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        loop {
            let Some(frame) = self.0.frame().await else {
                return Ok(None);
            };
            let frame = frame.map_err(|error| error.to_string())?;
            // Trailers are skipped.
            if let Ok(data) = frame.into_data() {
                return Ok(Some(data.to_vec()));
            }
        }
    }
}

#[async_trait]
impl SrHttp for HyperSrHttp {
    async fn get(&self, url: &str, accept: Option<&str>) -> Result<SrHttpResponse, String> {
        let response = self
            .client
            .open(url, accept.unwrap_or("*/*"))
            .await
            .map_err(|error| error.to_string())?;
        let content_length = response
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        Ok(SrHttpResponse {
            status: response.status().as_u16(),
            content_length,
            body: Box::new(HyperBody(response.into_body())),
        })
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// One answer from a server on this machine: the request as it arrived, and what the
    /// client made of the answer.
    async fn exchange(answer: &'static [u8], accept: Option<&str>) -> (String, SrHttpResponse) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            socket.write_all(answer).await.unwrap();
            socket.shutdown().await.unwrap();
            String::from_utf8(request).unwrap()
        });
        let http = HyperSrHttp::new("Muxus");
        let response = http
            .get(
                &format!("http://127.0.0.1:{port}/repos/x/tags?per_page=100&page=1"),
                accept,
            )
            .await
            .unwrap();
        (server.await.unwrap(), response)
    }

    #[tokio::test]
    async fn asks_as_muxus_and_reads_status_length_and_body() {
        let (request, response) = exchange(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            Some("application/vnd.github+json"),
        )
        .await;
        let request = request.to_lowercase();
        assert!(request.starts_with("get /repos/x/tags?per_page=100&page=1 http/1.1\r\n"));
        assert!(request.contains("\r\nuser-agent: muxus\r\n"), "{request}");
        assert!(request.contains("\r\naccept: application/vnd.github+json\r\n"));
        assert!(response.ok());
        assert_eq!(response.content_length, Some(5));
        assert_eq!(response.into_bytes(1024).await.unwrap(), b"hello");
    }

    #[tokio::test]
    async fn an_answer_that_is_not_ok_is_still_an_answer() {
        let (_, response) = exchange(
            b"HTTP/1.1 503 Service Unavailable\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nbusy\r\n0\r\n\r\n",
            None,
        )
        .await;
        assert!(!response.ok());
        assert_eq!((response.status, response.content_length), (503, None));
        assert_eq!(response.into_bytes(1024).await.unwrap(), b"busy");
    }

    #[tokio::test]
    async fn a_body_that_breaks_off_is_an_error_and_a_large_one_is_refused() {
        let (_, mut response) = exchange(
            b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\nhalf",
            None,
        )
        .await;
        let mut failed = false;
        loop {
            match response.body.next().await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed);
        let large = SrHttpResponse::bytes(200, vec![0u8; 2048]);
        assert!(large.into_bytes(1024).await.is_err());
        let broken = SrHttpResponse::pieces(
            200,
            vec![Ok(b"ab".to_vec()), Err("connection reset".into())],
        );
        assert_eq!(
            broken.into_bytes(1024).await.unwrap_err(),
            "connection reset"
        );
    }
}
