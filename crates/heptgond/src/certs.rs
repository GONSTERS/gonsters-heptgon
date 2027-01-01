//! When the certificates that the config names expire (NFR-06), so that data does not stop without
//! warning: a metric, and a log line from 30 days before.

use std::path::{Path, PathBuf};

use heptgon_config::Config;
use heptgon_obs::Page;

const DAY_S: i64 = 86_400;
/// A log line from this many days before the end.
const WARN_DAYS: i64 = 30;

/// A certificate file that the config names, and what uses it.
pub(crate) struct Entry {
    used_by: String,
    kind: &'static str,
    path: PathBuf,
}

impl Entry {
    pub(crate) fn used_by(&self) -> &str {
        &self.used_by
    }
}

fn entries(config: &Config) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut add = |used_by: String, kind: &'static str, path: Option<&PathBuf>| {
        if let Some(path) = path {
            all.push(Entry {
                used_by,
                kind,
                path: path.clone(),
            });
        }
    };
    for sink in &config.sinks {
        let used_by = format!("sink:{}", sink.id);
        add(used_by.clone(), "ca", sink.ca_file.as_ref());
        add(used_by.clone(), "client", sink.client_cert_file.as_ref());
        add(
            used_by,
            "server",
            sink.opcua_server.as_ref().map(|o| &o.certificate),
        );
    }
    for c in &config.connections {
        let used_by = format!("connection:{}", c.id);
        if let Some(m) = &c.mqtt {
            add(used_by.clone(), "ca", m.ca_file.as_ref());
            add(used_by.clone(), "client", m.client_cert_file.as_ref());
        }
        if let Some(s) = &c.sparkplug {
            add(used_by.clone(), "ca", s.ca_file.as_ref());
            add(used_by.clone(), "client", s.client_cert_file.as_ref());
        }
        if let Some(h) = &c.http {
            add(used_by.clone(), "ca", h.ca_file.as_ref());
        }
        if let Some(o) = &c.opcua {
            add(used_by, "client", o.client_certificate.as_ref());
        }
    }
    all
}

/// The end of the first certificate in the file to expire, in seconds since 1970. `None` if the
/// file holds no certificate; the check of the config reports that.
fn not_after(path: &Path) -> Option<i64> {
    let bytes = heptgon_config::read_small_file(path).ok()?;
    let end = |der: &[u8]| {
        let (_, certificate) = x509_parser::parse_x509_certificate(der).ok()?;
        Some(certificate.validity().not_after.timestamp())
    };
    x509_parser::pem::Pem::iter_from_buffer(&bytes)
        .filter_map(Result::ok)
        .filter(|pem| pem.label == "CERTIFICATE")
        .filter_map(|pem| end(&pem.contents))
        .min()
        // OPC UA certificates are often DER.
        .or_else(|| end(&bytes))
}

/// The metrics text of the certificates of `config`.
pub(crate) fn metrics(config: &Config) -> String {
    let found: Vec<(Entry, i64)> = entries(config)
        .into_iter()
        .filter_map(|e| not_after(&e.path).map(|end| (e, end)))
        .collect();
    if found.is_empty() {
        return String::new();
    }
    let mut page = Page::new();
    page.gauge(
        "heptgon_certificate_expiry_timestamp_seconds",
        "When the first certificate of the file expires.",
        &found
            .iter()
            .map(|(e, end)| {
                (
                    vec![("used_by", e.used_by.as_str()), ("kind", e.kind)],
                    *end as f64,
                )
            })
            .collect::<Vec<_>>(),
    );
    page.finish()
}

/// The certificates that end in less than [`WARN_DAYS`] after `now`, with the whole days left.
pub(crate) fn due(config: &Config, now: i64) -> Vec<(Entry, i64)> {
    entries(config)
        .into_iter()
        .filter_map(|e| {
            let days = (not_after(&e.path)? - now).div_euclid(DAY_S);
            (days < WARN_DAYS).then_some((e, days))
        })
        .collect()
}

/// Writes one log line for each certificate that is due.
pub(crate) fn warn_due(config: &Config) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    for (e, days_left) in due(config, now) {
        tracing::warn!(
            used_by = %e.used_by,
            kind = e.kind,
            path = %e.path.display(),
            days_left,
            "certificate expires soon or has expired"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YEAR_2030: i64 = 1_893_456_000;

    fn certificate(path: &Path, year: i32) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["broker.test".to_owned()]).unwrap();
        params.not_after = rcgen::date_time_ymd(year, 1, 1);
        std::fs::write(path, params.self_signed(&key).unwrap().pem()).unwrap();
    }

    fn config(ca: &Path) -> Config {
        Config::parse(&format!(
            "node: {{ id: n, enterprise: e, site: s, hierarchy: [line, asset] }}
sinks:
  - {{ id: json, type: mqtt-json, url: 'mqtts://broker.test', ca_file: '{}', queue: {{ overflow: drop_oldest }} }}
connections:
  - id: c
    connector: sim
    asset: l/a
    interval_ms: 1000
    points:
      - {{ path: p, address: 'constant:value=1', type: int32 }}
",
            ca.display()
        ))
        .unwrap()
    }

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("heptgon-certs-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("ca.pem")
    }

    #[test]
    fn the_metric_has_the_expiry_of_each_certificate_file() {
        let ca = file("metric");
        certificate(&ca, 2030);
        let page = metrics(&config(&ca));
        let line =
            "heptgon_certificate_expiry_timestamp_seconds{used_by=\"sink:json\",kind=\"ca\"}";
        assert!(page.contains(&format!("{line} {YEAR_2030}\n")), "{page}");
    }

    #[test]
    fn a_file_with_several_certificates_counts_the_first_to_expire() {
        let ca = file("chain");
        certificate(&ca, 2040);
        let later = std::fs::read(&ca).unwrap();
        certificate(&ca, 2030);
        let mut both = std::fs::read(&ca).unwrap();
        both.extend(later);
        std::fs::write(&ca, both).unwrap();
        assert_eq!(not_after(&ca), Some(YEAR_2030));
    }

    #[test]
    fn a_file_that_cannot_be_read_as_a_certificate_has_no_sample() {
        let ca = file("junk");
        std::fs::write(&ca, "junk").unwrap();
        assert!(!metrics(&config(&ca)).contains("used_by"));
    }

    #[test]
    fn a_certificate_is_due_from_30_days_before_it_expires() {
        let ca = file("due");
        certificate(&ca, 2030);
        let config = config(&ca);
        assert!(due(&config, YEAR_2030 - 31 * DAY_S).is_empty());
        let soon = due(&config, YEAR_2030 - 29 * DAY_S);
        assert_eq!((soon[0].0.used_by.as_str(), soon[0].1), ("sink:json", 29));
        assert_eq!(due(&config, YEAR_2030 + DAY_S)[0].1, -1);
    }
}
