//! A real OPC UA client against the server: what it can read, and that it cannot write.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_opcua::{NAMESPACE, Options, connect};
use opcua::client::{Client, ClientBuilder, IdentityToken, Session};
use opcua::crypto::{SecurityPolicy, X509, X509Data};
use opcua::types::{
    AttributeId, DataValue, MessageSecurityMode, NodeId, ReadValueId, StatusCode,
    TimestampsToReturn, UserTokenPolicy, UserTokenType, Variant, WriteValue,
};

const TOPIC: &str = "acme/plant/line1/press/data/oil/temperature";

fn directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("heptgon-opcua-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(dir: &Path) -> Options {
    let (certificate, key) = X509::cert_and_pkey(&X509Data::sample_cert()).unwrap();
    let cert_file = dir.join("cert.der");
    let key_file = dir.join("key.pem");
    std::fs::write(&cert_file, certificate.to_der().unwrap()).unwrap();
    let pem = key.to_der().unwrap();
    let pem = pem.to_pem("PRIVATE KEY", Default::default()).unwrap();
    std::fs::write(&key_file, pem.as_bytes()).unwrap();
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    Options {
        host: "127.0.0.1".into(),
        port: free.local_addr().unwrap().port(),
        username: "scada".into(),
        password: Password::new("let-me-read".into()),
        certificate: cert_file,
        private_key: key_file,
        pki_dir: dir.join("pki"),
        // The URI of the sample certificate.
        application_uri: "urn:OPCUADemo".into(),
        batch_max: 100,
    }
}

fn message(value: &str, ts: &str) -> Message {
    Message {
        topic: TOPIC.into(),
        payload: format!(r#"{{"v":{value},"q":"good","ts":"{ts}"}}"#).into_bytes(),
        retain: true,
        qos: 1,
    }
}

async fn session(port: u16, dir: &Path, password: &str) -> Option<Arc<Session>> {
    let mut client: Client = ClientBuilder::new()
        .application_name("test")
        .application_uri("urn:test")
        .create_sample_keypair(true)
        .pki_dir(dir.join("client"))
        .trust_server_certs(true)
        .session_retry_limit(0)
        .client()
        .unwrap();
    let url = format!("opc.tcp://127.0.0.1:{port}/");
    let endpoint = (
        url.as_str(),
        SecurityPolicy::Basic256Sha256.to_str(),
        MessageSecurityMode::SignAndEncrypt,
        // The policy the server offers for a user name.
        UserTokenPolicy {
            policy_id: "username".into(),
            token_type: UserTokenType::UserName,
            ..UserTokenPolicy::anonymous()
        },
    );
    let identity = IdentityToken::new_user_name("scada", password.to_owned());
    let (session, event_loop) = client
        .connect_to_matching_endpoint(endpoint, identity)
        .await
        .ok()?;
    let task = event_loop.spawn();
    let connected = tokio::time::timeout(Duration::from_secs(5), session.wait_for_connection());
    if connected.await != Ok(true) {
        task.abort();
        return None;
    }
    Some(session)
}

async fn value(session: &Session, node: &NodeId) -> DataValue {
    session
        .read(
            &[ReadValueId::new_value(node.clone())],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .unwrap()
        .remove(0)
}

#[tokio::test]
async fn a_client_reads_the_value_and_can_write_nothing() {
    let dir = directory("read");
    let options = options(&dir);
    let port = options.port;
    let (publisher, mut events) = connect(options).unwrap();
    assert!(matches!(events.next().await, LinkEvent::Connected { .. }));
    let (delivered, mut got) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            delivered.send(events.next().await).unwrap();
        }
    });
    for (token, m) in [
        message("71.5", "2027-01-01T10:00:00.000Z"),
        // A replayed older value.
        message("12.0", "2027-01-01T09:00:00.000Z"),
    ]
    .iter()
    .enumerate()
    {
        publisher.publish_tracked(m, token as u64).await.unwrap();
        assert!(matches!(
            got.recv().await,
            Some(LinkEvent::Delivered { .. })
        ));
    }

    let session = session(port, &dir, "let-me-read").await.expect("a session");
    let namespaces = value(&session, &NodeId::new(0, 2255u32)).await;
    let Some(Variant::Array(namespaces)) = namespaces.value else {
        panic!("no namespace array");
    };
    let index = namespaces
        .values
        .iter()
        .position(|v| matches!(v, Variant::String(s) if s.as_ref() == NAMESPACE))
        .unwrap();
    let node = NodeId::new(u16::try_from(index).unwrap(), TOPIC);
    let read = value(&session, &node).await;
    assert_eq!(read.value, Some(Variant::Double(71.5)));
    assert_eq!(read.status.unwrap_or(StatusCode::Good), StatusCode::Good);

    let written = session
        .write(&[WriteValue {
            node_id: node.clone(),
            attribute_id: AttributeId::Value as u32,
            index_range: Default::default(),
            value: DataValue::value_only(Variant::Double(0.0)),
        }])
        .await
        .unwrap();
    assert!(written[0].is_bad(), "{written:?}");
    assert_eq!(
        value(&session, &node).await.value,
        Some(Variant::Double(71.5))
    );
}

#[tokio::test]
async fn a_wrong_password_gets_no_session() {
    let dir = directory("password");
    let options = options(&dir);
    let port = options.port;
    let (_publisher, mut events) = connect(options).unwrap();
    assert!(matches!(events.next().await, LinkEvent::Connected { .. }));
    tokio::spawn(async move {
        loop {
            events.next().await;
        }
    });
    assert!(session(port, &dir, "guess").await.is_none());
}

#[test]
fn a_missing_password_certificate_or_key_is_refused_before_the_start() {
    let dir = directory("check");
    let good = options(&dir);
    heptgon_sink_opcua::check(&good).unwrap();
    for broken in [
        Options {
            password: Password::new(String::new()),
            ..good.clone()
        },
        Options {
            certificate: good.private_key.clone(),
            ..good.clone()
        },
        Options {
            application_uri: "urn:another".into(),
            ..good.clone()
        },
        Options {
            private_key: dir.join("none"),
            ..good.clone()
        },
    ] {
        assert!(heptgon_sink_opcua::check(&broken).is_err());
    }
}
