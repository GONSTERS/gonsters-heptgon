//! What the device says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_sdk::Connector;
use heptgon_connector_slmp::{SlmpConnector, SlmpOptions, XyRadix};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Answers each request with what `answer` makes of it.
async fn serve(answer: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = vec![0u8; 2048];
        while let Ok(n) = stream.read(&mut buffer).await {
            if n == 0 {
                break;
            }
            stream.write_all(&answer(&buffer[..n])).await.unwrap();
        }
    });
    port
}

fn text(s: &str) -> Option<String> {
    Some(s.to_owned())
}

#[tokio::test]
async fn read_type_name() {
    let port = serve(|request| {
        assert_eq!(&request[11..15], &[0x01, 0x01, 0x00, 0x00]);
        let mut body = vec![0, 0];
        body.extend(b"Q06UDVCPU       ");
        body.extend([0x68, 0x03]);
        let mut out = vec![0xD0, 0x00];
        out.extend(&request[2..7]);
        out.extend(u16::try_from(body.len()).unwrap().to_le_bytes());
        out.extend(body);
        out
    })
    .await;
    let options = SlmpOptions {
        host: "127.0.0.1".into(),
        port,
        network: 0,
        station: 0xFF,
        module_io: 0x03FF,
        xy_radix: XyRadix::Hex,
        timeout: Duration::from_secs(2),
    };
    let mut c = SlmpConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    let found = c.identify().await.unwrap();
    assert_eq!(found.model, text("Q06UDVCPU"));
    assert_eq!(found.vendor, text("Mitsubishi Electric"));
}
