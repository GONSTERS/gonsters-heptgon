//! One `PUT` of a whole object to S3 or a server with the same API, signed with AWS signature
//! version 4. Path-style addresses, so that a server with its own name works too.

use std::sync::Arc;
use std::time::Duration;

use heptgon_core::time::UtcTime;
use heptgon_mqtt::client::{Password, TlsSettings};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header;
use hyper_util::rt::TokioIo;
use ring::{digest, hmac};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// A bucket and the key to write into it.
#[derive(Debug, Clone)]
pub struct S3 {
    /// Server name or address.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// `Some` for `https`.
    pub tls: Option<TlsSettings>,
    /// Region that the signature names.
    pub region: String,
    /// Bucket name.
    pub bucket: String,
    /// Folder inside the bucket, without slashes at the ends; may be empty.
    pub prefix: String,
    /// Access key id.
    pub key_id: String,
    /// Secret access key.
    pub secret: Password,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

fn mac(key: &[u8], data: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data.as_bytes())
}

/// A path with every byte that is not unreserved percent-encoded, as the signature wants it.
fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The `Authorization` value. `headers` are lower case and sorted by name; `at` is
/// `yyyymmddThhmmssZ`.
fn authorization(
    s3: &S3,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    payload_hash: &str,
    at: &str,
) -> String {
    let names = headers
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{method}\n{path}\n\n{}\n{names}\n{payload_hash}",
        headers
            .iter()
            .map(|(n, v)| format!("{n}:{v}\n"))
            .collect::<String>()
    );
    let day = at.get(..8).unwrap_or(at);
    let scope = format!("{day}/{}/s3/aws4_request", s3.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{at}\n{scope}\n{}",
        sha256(canonical.as_bytes())
    );
    let mut key = mac(format!("AWS4{}", s3.secret.expose()).as_bytes(), day);
    for part in [s3.region.as_str(), "s3", "aws4_request"] {
        key = mac(key.as_ref(), part);
    }
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={names},Signature={}",
        s3.key_id,
        hex(mac(key.as_ref(), &to_sign).as_ref())
    )
}

/// `2013-05-24T00:00:00.000Z` as `20130524T000000Z`.
pub(crate) fn compact(time: UtcTime) -> String {
    let text = time.to_rfc3339_millis();
    let seconds = text.get(..19).unwrap_or(&text);
    format!("{}Z", seconds.replace(['-', ':'], ""))
}

async fn exchange<S>(stream: S, request: hyper::Request<Full<Bytes>>) -> Result<u16, String>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| "HTTP handshake failed".to_owned())?;
    let answer = async {
        sender
            .send_request(request)
            .await
            .map(|response| response.status().as_u16())
            .map_err(|_| "no HTTP response".to_owned())
    };
    tokio::pin!(answer);
    tokio::select! {
        status = &mut answer => status,
        _ = connection => answer.await,
    }
}

/// The TLS side of an `S3`, made once.
pub(crate) fn connector(s3: &S3) -> Result<Option<(TlsConnector, ServerName<'static>)>, String> {
    let Some(tls) = &s3.tls else { return Ok(None) };
    let config = heptgon_sink_http::client_config(tls).map_err(|e| e.to_string())?;
    let name = ServerName::try_from(s3.host.clone())
        .map_err(|_| "the host name cannot be checked by TLS".to_owned())?;
    Ok(Some((TlsConnector::from(Arc::new(config)), name)))
}

/// Writes `body` as the object `name` under the prefix.
pub(crate) async fn put(
    s3: &S3,
    tls: Option<&(TlsConnector, ServerName<'static>)>,
    name: &str,
    body: Vec<u8>,
    limit: Duration,
) -> Result<(), String> {
    let folder = if s3.prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", s3.prefix)
    };
    let path = encode(&format!("/{}/{folder}{name}", s3.bucket));
    let authority = if s3.host.contains(':') {
        format!("[{}]:{}", s3.host, s3.port)
    } else {
        format!("{}:{}", s3.host, s3.port)
    };
    let at = compact(UtcTime::now());
    let hash = sha256(&body);
    let signature = authorization(
        s3,
        "PUT",
        &path,
        &[
            ("host", &authority),
            ("x-amz-content-sha256", &hash),
            ("x-amz-date", &at),
        ],
        &hash,
        &at,
    );
    let request = hyper::Request::put(path.as_str())
        .header(header::HOST, authority.as_str())
        .header("x-amz-content-sha256", hash.as_str())
        .header("x-amz-date", at.as_str())
        .header(header::AUTHORIZATION, signature)
        .header(header::CONNECTION, "close")
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| "cannot build the request".to_owned())?;
    let exchange = async {
        let stream = TcpStream::connect((s3.host.as_str(), s3.port))
            .await
            .map_err(|e| format!("cannot connect: {}", e.kind()))?;
        match tls {
            Some((connector, server)) => {
                let stream = connector
                    .connect(server.clone(), stream)
                    .await
                    .map_err(|_| "TLS handshake failed".to_owned())?;
                exchange(stream, request).await
            }
            None => exchange(stream, request).await,
        }
    };
    let status = tokio::time::timeout(limit, exchange)
        .await
        .map_err(|_| "no answer in time".to_owned())??;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(format!("the server answered {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example "GET Object" of the S3 documentation for signature version 4.
    #[test]
    fn the_signature_is_that_of_the_documented_example() {
        let s3 = S3 {
            host: "examplebucket.s3.amazonaws.com".into(),
            port: 443,
            tls: None,
            region: "us-east-1".into(),
            bucket: "examplebucket".into(),
            prefix: String::new(),
            key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: Password::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into()),
        };
        let empty = sha256(b"");
        let got = authorization(
            &s3,
            "GET",
            "/test.txt",
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("range", "bytes=0-9"),
                ("x-amz-content-sha256", &empty),
                ("x-amz-date", "20130524T000000Z"),
            ],
            &empty,
            "20130524T000000Z",
        );
        assert!(
            got.ends_with(
                "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
            ),
            "{got}"
        );
        assert_eq!(encode("/b/a b+c.csv"), "/b/a%20b%2Bc.csv");
    }
}
