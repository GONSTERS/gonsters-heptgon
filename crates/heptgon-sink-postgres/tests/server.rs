//! Against a real server: runs when `HEPTGON_TEST_PG_HOST` names one (user `postgres`, password
//! `test`, database `postgres`, no TLS).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_postgres::{Options, connect};
use tokio_postgres::NoTls;

/// Point, number, boolean, text and time of a row.
type Stored = (String, Option<f64>, Option<bool>, Option<String>, String);

async fn next(events: &mut impl Events) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(20), events.next())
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
    let Ok(host) = std::env::var("HEPTGON_TEST_PG_HOST") else {
        return;
    };
    let login = format!("host={host} user=postgres password=test dbname=postgres");
    let (admin, connection) = tokio_postgres::connect(&login, NoTls).await.unwrap();
    tokio::spawn(connection);
    admin
        .batch_execute(
            "drop table if exists hg_test; create table hg_test (
                time timestamptz not null, asset text not null, point text not null,
                value double precision check (value < 100), value_bool boolean, value_text text,
                quality text not null, seq bigint not null, epoch text not null,
                unique (asset, point, time, epoch, seq))",
        )
        .await
        .unwrap();
    let (publisher, mut events) = connect(Options {
        host,
        port: 5432,
        database: "postgres".into(),
        table: "public.hg_test".into(),
        username: "postgres".into(),
        password: Some(Password::new("test".into())),
        tls: None,
        batch_max: 10,
        timeout: Duration::from_secs(10),
    })
    .unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));
    let sent = [
        data("number", "2.5", 1),
        data("flag", "true", 2),
        data("big", "500", 3),
        data("text", r#""on""#, 4),
        // The first one again, as after a replay.
        data("number", "2.5", 1),
    ];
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
            "select point, value, value_bool, value_text,
                    to_char(time at time zone 'utc', 'HH24:MI:SS.MS')
             from hg_test order by seq",
            &[],
        )
        .await
        .unwrap();
    let got: Vec<Stored> = rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
        .collect();
    let at = "08:00:00.250".to_owned();
    assert_eq!(
        got,
        [
            ("number".into(), Some(2.5), None, None, at.clone()),
            ("flag".into(), None, Some(true), None, at.clone()),
            ("text".into(), None, None, Some("on".into()), at),
        ]
    );
    admin.batch_execute("drop table hg_test").await.unwrap();
}
