//! What the device says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_ads::{AdsConnector, AdsOptions};
use heptgon_connector_sdk::Connector;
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
async fn read_device_info() {
    let port = serve(|request| {
        assert_eq!(&request[22..24], &[1, 0]);
        let mut data = vec![0, 0, 0, 0, 3, 1];
        data.extend(4024u16.to_le_bytes());
        data.extend(b"Plc30 App\0\0\0\0\0\0\0");
        let mut out = vec![0, 0];
        out.extend(u32::try_from(32 + data.len()).unwrap().to_le_bytes());
        out.extend(&request[14..22]);
        out.extend(&request[6..14]);
        out.extend(1u16.to_le_bytes());
        out.extend(5u16.to_le_bytes());
        out.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(&request[34..38]);
        out.extend(data);
        out
    })
    .await;
    let options = AdsOptions {
        host: "127.0.0.1".into(),
        port,
        target_net_id: [5, 1, 2, 3, 1, 1],
        target_port: 851,
        source_net_id: None,
        timeout: Duration::from_secs(2),
    };
    let mut c = AdsConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    let found = c.identify().await.unwrap();
    assert_eq!(found.model, text("Plc30 App"));
    assert_eq!(found.firmware, text("3.1.4024"));
}
