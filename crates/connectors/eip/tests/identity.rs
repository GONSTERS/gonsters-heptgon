//! What the device says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_eip::{EipConnector, EipOptions};
use heptgon_connector_sdk::{Connector, Identity};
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
async fn list_identity() {
    let port = serve(|request| {
        let mut body = Vec::new();
        if request[0] == 0x63 {
            let mut item = vec![1, 0];
            item.extend([0; 16]); // socket address
            item.extend(1u16.to_le_bytes()); // vendor
            item.extend(14u16.to_le_bytes()); // device type
            item.extend(55u16.to_le_bytes()); // product code
            item.extend([33, 11]); // revision
            item.extend(0u16.to_le_bytes()); // status
            item.extend(0xC0FE_1234u32.to_le_bytes());
            item.push(10);
            item.extend(b"1769-L33ER");
            item.push(3); // state
            body.extend(1u16.to_le_bytes());
            body.extend(0x0Cu16.to_le_bytes());
            body.extend(u16::try_from(item.len()).unwrap().to_le_bytes());
            body.extend(item);
        } else {
            body.extend([1, 0, 0, 0]);
        }
        let mut out = request[..24].to_vec();
        out[2..4].copy_from_slice(&u16::try_from(body.len()).unwrap().to_le_bytes());
        out[4..8].copy_from_slice(&7u32.to_le_bytes());
        out.extend(body);
        out
    })
    .await;
    let options = EipOptions {
        host: "127.0.0.1".into(),
        port,
        slot: None,
        timeout: Duration::from_secs(2),
    };
    let mut c = EipConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    assert_eq!(
        c.identify().await.unwrap(),
        Identity {
            vendor: text("Rockwell Automation / Allen-Bradley"),
            model: text("1769-L33ER"),
            firmware: text("33.11"),
            serial: text("C0FE1234"),
            name: None,
        }
    );
}
