//! Against a real server: runs when `HEPTGON_TEST_MSSQL_HOST` names one (login `sa`, password
//! `Heptgon-test-1`). With `HEPTGON_TEST_MSSQL_CA` naming the CA file of the server's certificate,
//! the output connects with TLS.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use heptgon_sink_mssql::{Options, connect};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;

const PASSWORD: &str = "Heptgon-test-1";

async fn next(events: &mut impl Events) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(60), events.next())
        .await
        .expect("an event")
}

fn data(point: &str, v: &str, seq: u64) -> Message {
    Message {
        topic: format!("e/s/l/a/data/{point}"),
        payload: format!(
            r#"{{"v":{v},"q":"good","ts":"2025-12-12T08:00:00.250Z","seq":{seq},"ep":"ab"}}"#
        )
        .into_bytes(),
        retain: false,
        qos: 1,
    }
}

#[tokio::test]
async fn rows_arrive_once_and_a_refused_row_goes_alone() {
    let Ok(host) = std::env::var("HEPTGON_TEST_MSSQL_HOST") else {
        return;
    };
    let mut config = Config::new();
    config.host(&host);
    config.port(1433);
    config.authentication(AuthMethod::sql_server("sa", PASSWORD));
    config.encryption(EncryptionLevel::NotSupported);
    let tcp = TcpStream::connect(config.get_addr()).await.unwrap();
    let mut admin = Client::connect(config, tcp.compat_write()).await.unwrap();
    for statement in [
        "drop table if exists hg_test",
        "create table hg_test (
            time datetimeoffset(3) not null, asset nvarchar(255) not null,
            point nvarchar(255) not null, value float check (value < 100), value_bool bit,
            value_text nvarchar(max), quality nvarchar(16) not null, seq bigint not null,
            epoch nvarchar(32) not null)",
        "create unique index hg_test_sample on hg_test (asset, point, time, epoch, seq)
            with (ignore_dup_key = on)",
    ] {
        admin.execute(statement, &[]).await.unwrap();
    }
    let (publisher, mut events) = connect(Options {
        host,
        port: 1433,
        database: "master".into(),
        table: "dbo.hg_test".into(),
        username: "sa".into(),
        password: Some(Password::new(PASSWORD.into())),
        tls: std::env::var("HEPTGON_TEST_MSSQL_CA")
            .ok()
            .map(|path| TlsSettings {
                ca_pem: Some(std::fs::read(path).unwrap()),
                identity: None,
            }),
        batch_max: 500,
        timeout: Duration::from_secs(30),
    })
    .unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));
    let long = format!(r#""{}""#, "é".repeat(6000));
    let mut sent = vec![
        data("number", "2.5", 1),
        data("flag", "true", 2),
        data("big", "500", 3),
        data("text", &long, 4),
        // The first one again, as after a replay.
        data("number", "2.5", 1),
    ];
    // More rows than the 2100 parameters a statement may have.
    sent.extend((0..400).map(|n| data("many", "1", 100 + n)));
    for (token, message) in sent.iter().enumerate() {
        publisher
            .publish_tracked(message, token as u64)
            .await
            .unwrap();
    }
    let mut rejected = Vec::new();
    for _ in 0..sent.len() {
        match next(&mut events).await {
            LinkEvent::Delivered { .. } => {}
            LinkEvent::Rejected { token } => rejected.push(token),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(rejected, [2]);
    let rows = admin
        .query(
            "select point, value, value_bool, len(value_text),
                    convert(varchar(30), time, 126), count(*) over ()
             from hg_test where point <> 'many' order by seq",
            &[],
        )
        .await
        .unwrap()
        .into_first_result()
        .await
        .unwrap();
    let got: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.get::<&str, _>(0).unwrap(),
                r.get::<f64, _>(1),
                r.get::<bool, _>(2),
                r.get::<i64, _>(3),
                r.get::<&str, _>(4).unwrap(),
            )
        })
        .collect();
    let at = "2025-12-12T08:00:00.250+00:00";
    assert_eq!(
        got,
        [
            ("number", Some(2.5), None, None, at),
            ("flag", None, Some(true), None, at),
            ("text", None, None, Some(6000), at),
        ]
    );
    let count = admin
        .query("select count(*) from hg_test where point = 'many'", &[])
        .await
        .unwrap()
        .into_row()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.get::<i32, _>(0), Some(400));
    admin.execute("drop table hg_test", &[]).await.unwrap();
}
