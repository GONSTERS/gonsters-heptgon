//! What the device says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Transport};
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

fn mbap(request: &[u8], pdu: &[u8]) -> Vec<u8> {
    let mut out = request[..4].to_vec();
    out.extend(u16::try_from(pdu.len() + 1).unwrap().to_be_bytes());
    out.push(request[6]);
    out.extend(pdu);
    out
}

fn answer(level: u8, more: u8, next: u8, objects: &[(u8, &str)]) -> Vec<u8> {
    let mut pdu = vec![0x2B, 0x0E, level, 0x83, more, next, objects.len() as u8];
    for (id, value) in objects {
        pdu.extend([*id, value.len() as u8]);
        pdu.extend(value.as_bytes());
    }
    pdu
}

async fn identity(port: u16) -> Identity {
    let options = ModbusOptions {
        transport: Transport::Tcp {
            host: "127.0.0.1".into(),
            port,
        },
        unit_id: 1,
        byte_order: Endian::Big,
        word_order: Endian::Big,
        address_base: 0,
        max_registers_per_read: 125,
        max_coils_per_read: 2000,
        max_gap: 8,
        timeout: Duration::from_secs(2),
    };
    let mut c = ModbusConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    c.identify().await.unwrap()
}

#[tokio::test]
async fn regular_objects_over_two_answers() {
    let port = serve(|request| {
        assert_eq!(&request[7..10], &[0x2B, 0x0E, 0x02]);
        let pdu = if request[10] == 0 {
            answer(2, 0xFF, 2, &[(0, "Acme"), (1, "P-1")])
        } else {
            answer(2, 0, 0, &[(2, "1.4"), (5, "PM\u{1b}5110 ")])
        };
        mbap(request, &pdu)
    })
    .await;
    assert_eq!(
        identity(port).await,
        Identity {
            vendor: text("Acme"),
            model: text("PM5110"),
            firmware: text("1.4"),
            ..Identity::default()
        }
    );
}

#[tokio::test]
async fn a_device_with_only_the_basic_objects() {
    let port = serve(|request| {
        if request[9] == 0x02 {
            mbap(request, &[0xAB, 0x03])
        } else {
            mbap(
                request,
                &answer(1, 0, 0, &[(0, "Acme"), (1, "P-1"), (2, "2.0")]),
            )
        }
    })
    .await;
    assert_eq!(identity(port).await.model, text("P-1"));
}
