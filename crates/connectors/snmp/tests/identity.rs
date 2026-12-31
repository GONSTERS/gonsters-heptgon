//! What the agent says it is: canned SNMPv2c answers, byte for byte.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_sdk::Connector;
use heptgon_connector_snmp::{Security, SnmpConnector, SnmpOptions};
use tokio::net::UdpSocket;

/// One BER element shorter than 128 bytes, or with a two byte length.
fn ber(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match u8::try_from(body.len()) {
        Ok(n) if n < 128 => out.push(n),
        _ => {
            out.push(0x82);
            out.extend(u16::try_from(body.len()).unwrap().to_be_bytes());
        }
    }
    out.extend(body);
    out
}

/// The content of the first element of `data`, and what follows it.
fn split(data: &[u8]) -> (&[u8], &[u8]) {
    let (head, len) = match data[1] {
        0x81 => (3, usize::from(data[2])),
        0x82 => (4, usize::from(u16::from_be_bytes([data[2], data[3]]))),
        n => (2, usize::from(n)),
    };
    (&data[head..head + len], &data[head + len..])
}

/// The request id of a v2c message, as sent.
fn request_id(message: &[u8]) -> Vec<u8> {
    let (inside, _) = split(message);
    let (_, rest) = split(inside); // version
    let (_, rest) = split(rest); // community
    let (pdu, _) = split(rest);
    ber(2, split(pdu).0)
}

/// sysName (1.3.6.1.2.1.1.5.0) and sysDescr (1.3.6.1.2.1.1.1.0).
const NAME: [u8; 8] = [0x2B, 6, 1, 2, 1, 1, 5, 0];
const DESCR: [u8; 8] = [0x2B, 6, 1, 2, 1, 1, 1, 0];

#[tokio::test]
async fn system_objects_of_an_agent_without_entity_mib() {
    let agent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = agent.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buffer = [0u8; 2048];
        loop {
            let (n, from) = agent.recv_from(&mut buffer).await.unwrap();
            let bind = |oid: &[u8], value: &str| {
                let mut body = ber(6, oid);
                body.extend(ber(4, value.as_bytes()));
                ber(0x30, &body)
            };
            let mut binds = bind(&DESCR, "Managed switch 8G");
            binds.extend(bind(&NAME, "cabinet-4"));
            let mut pdu = request_id(&buffer[..n]);
            pdu.extend(ber(2, &[0]));
            pdu.extend(ber(2, &[0]));
            pdu.extend(ber(0x30, &binds));
            let mut body = ber(2, &[1]);
            body.extend(ber(4, b"public"));
            body.extend(ber(0xA2, &pdu));
            agent.send_to(&ber(0x30, &body), from).await.unwrap();
        }
    });
    let options = SnmpOptions {
        host: "127.0.0.1".into(),
        port,
        security: Security::V2c {
            community: b"public".to_vec(),
        },
        timeout: Duration::from_secs(2),
    };
    let mut c = SnmpConnector::new(options, &[]).unwrap();
    c.connect().await.unwrap();
    let found = c.identify().await.unwrap();
    assert_eq!(found.model.as_deref(), Some("Managed switch 8G"));
    assert_eq!(found.name.as_deref(), Some("cabinet-4"));
    assert_eq!(found.serial, None);
}
