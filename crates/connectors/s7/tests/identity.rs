//! What the device says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_s7::{S7Connector, S7Options};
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

fn tpkt(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![3, 0];
    out.extend(u16::try_from(payload.len() + 4).unwrap().to_be_bytes());
    out.extend(payload);
    out
}

/// A userdata answer carrying `list`; `left` is not zero when more parts follow.
fn userdata(request: &[u8], left: u8, list: &[u8]) -> Vec<u8> {
    let params = [0, 1, 0x12, 8, 0x12, 0x84, 1, 9, 0, left, 0, 0];
    let mut data = vec![0xFF, 0x09];
    data.extend(u16::try_from(list.len()).unwrap().to_be_bytes());
    data.extend(list);
    let mut out = vec![2, 0xF0, 0x80, 0x32, 7, 0, 0, request[11], request[12]];
    out.extend(u16::try_from(params.len()).unwrap().to_be_bytes());
    out.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
    out.extend(params);
    out.extend(data);
    tpkt(&out)
}

fn list(id: u16, size: u16, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = id.to_be_bytes().to_vec();
    out.extend([0, 0]);
    out.extend(size.to_be_bytes());
    out.extend(u16::try_from(records.len()).unwrap().to_be_bytes());
    for (index, body) in records {
        let mut record = index.to_be_bytes().to_vec();
        record.extend(body);
        record.resize(usize::from(size), 0);
        out.extend(record);
    }
    out
}

fn module() -> Vec<u8> {
    let mut order = b"6ES7 214-1AG40-0XB0 ".to_vec();
    order.extend([0, 0, 0, 1, 0, 0]);
    let mut firmware = order.clone();
    firmware[22..26].copy_from_slice(&[b'V', 4, 5, 2]);
    list(0x11, 28, &[(1, order), (7, firmware)])
}

fn component() -> Vec<u8> {
    list(
        0x1C,
        34,
        &[(1, b"Line 3".to_vec()), (5, b"S C-X4U421302025".to_vec())],
    )
}

#[tokio::test]
async fn system_status_lists_in_two_parts() {
    let port = serve(|request| {
        match (request[5], request.get(8)) {
            // COTP connection request.
            (0xE0, _) => tpkt(&[6, 0xD0, 0, 1, 0, 1, 0]),
            // Setup communication.
            (_, Some(1)) => {
                let mut out = vec![2, 0xF0, 0x80, 0x32, 3, 0, 0, request[11], request[12]];
                out.extend([0, 8, 0, 0, 0, 0, 0xF0, 0, 0, 1, 0, 1, 0, 240]);
                tpkt(&out)
            }
            _ => {
                let first = request[22] == 0x44 && request[14] == 8;
                let whole = component();
                if !first {
                    return userdata(request, 0, &whole[20..]);
                }
                match u16::from_be_bytes([request[29], request[30]]) {
                    0x11 => userdata(request, 0, &module()),
                    _ => userdata(request, 1, &whole[..20]),
                }
            }
        }
    })
    .await;
    let options = S7Options {
        host: "127.0.0.1".into(),
        port,
        rack: 0,
        slot: 1,
        pdu_size: 240,
        timeout: Duration::from_secs(2),
    };
    let mut c = S7Connector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    assert_eq!(
        c.identify().await.unwrap(),
        Identity {
            vendor: text("Siemens"),
            model: text("6ES7 214-1AG40-0XB0"),
            firmware: text("V4.5.2"),
            serial: text("S C-X4U421302025"),
            name: text("Line 3"),
        }
    );
}
