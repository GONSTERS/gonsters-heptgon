//! What the controller says it is: a canned answer, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_fins::{FinsConnector, FinsOptions, Transport};
use heptgon_connector_sdk::Connector;
use tokio::net::UdpSocket;

#[tokio::test]
async fn controller_data_read() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buffer = [0u8; 64];
        let (n, from) = server.recv_from(&mut buffer).await.unwrap();
        assert_eq!(&buffer[10..n], &[0x05, 0x01, 0x00]);
        let mut out = vec![0xC0, 0, 2, 0, 0, 0, 0, 0, 0, buffer[9]];
        out.extend([0x05, 0x01, 0, 0]);
        out.extend(b"CJ2M-CPU33          ");
        out.extend(b"02.01               ");
        out.extend([0; 52]);
        server.send_to(&out, from).await.unwrap();
    });
    let options = FinsOptions {
        host: "127.0.0.1".into(),
        port,
        transport: Transport::Udp,
        dest_network: 0,
        dest_node: None,
        dest_unit: 0,
        source_node: None,
        timeout: Duration::from_secs(2),
    };
    let mut c = FinsConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    let found = c.identify().await.unwrap();
    assert_eq!(found.model.as_deref(), Some("CJ2M-CPU33"));
    assert_eq!(found.firmware.as_deref(), Some("02.01"));
}
