//! Which secrets a config text names, so that a caller can refuse new ones (FR-M02).

use std::collections::BTreeSet;
use std::fmt;

use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_saphyr::NonFiniteFloatPolicy;

use crate::MAX_CONFIG_BYTES;
use crate::error::{ConfigError, Diagnostic};
use crate::secret::SecretRef;

/// Every `${env:...}` and `${file:...}` reference in the scalars of `text`, keys included, as
/// [`SecretRef::parse`] accepts them. It reads the parsed values, not the text, so escapes,
/// tags, aliases and merge keys give what [`Config::parse`](crate::Config::parse) would see.
///
/// # Errors
/// The text is not one YAML document this parser can read, or is too large. Messages may quote
/// the text: do not log them.
pub fn secret_references(text: &str) -> Result<BTreeSet<String>, ConfigError> {
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::single("", "file is larger than the limit"));
    }
    let mut found = BTreeSet::new();
    // `.inf` is fine in a field: take it as text, as the forms do.
    let options = serde_saphyr::options! {
        non_finite_float_policy: NonFiniteFloatPolicy::AsString,
    };
    let walk = |de: serde_saphyr::Deserializer<'_, '_>| Walk(&mut found).deserialize(de);
    serde_saphyr::with_deserializer_from_str_with_options(text, options, walk)
        .map_err(|e| syntax_error(&e))?;
    Ok(found)
}

/// The parser's error as ours. The message may quote the text.
pub(crate) fn syntax_error(e: &serde_saphyr::Error) -> ConfigError {
    let location = e.location();
    ConfigError {
        file: None,
        diagnostics: vec![Diagnostic {
            path: String::new(),
            line: location.map(|l| l.line()),
            column: location.map(|l| l.column()),
            message: e.without_snippet().to_string(),
        }],
    }
}

/// Visits every value. Anything it does not know is an error, so nothing is skipped.
struct Walk<'a>(&'a mut BTreeSet<String>);

impl<'de> DeserializeSeed<'de> for Walk<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Walk<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a YAML value")
    }

    fn visit_str<E>(self, v: &str) -> Result<(), E> {
        if SecretRef::parse(v).is_ok() {
            self.0.insert(v.to_owned());
        }
        Ok(())
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_i128<E>(self, _: i128) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u128<E>(self, _: u128) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(Walk(self.0))?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while map.next_key_seed(Walk(self.0))?.is_some() {
            map.next_value_seed(Walk(self.0))?;
        }
        Ok(())
    }
}

/// Whether `node.allow_scripts` of `text` is true, read as the loader reads it.
///
/// # Errors
/// The text is not YAML, or the value is not a bool.
pub fn allows_scripts(text: &str) -> Result<bool, ConfigError> {
    #[derive(Deserialize, Default)]
    struct Node {
        #[serde(default)]
        allow_scripts: bool,
    }
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        node: Option<Node>,
    }
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::single("", "file is larger than the limit"));
    }
    let options = serde_saphyr::options! {
        non_finite_float_policy: NonFiniteFloatPolicy::AsString,
    };
    serde_saphyr::from_str_with_options::<File>(text, options)
        .map(|file| file.node.unwrap_or_default().allow_scripts)
        .map_err(|e| syntax_error(&e))
}

#[cfg(test)]
mod tests {
    use super::secret_references;
    use crate::Config;

    fn refs(text: &str) -> Vec<String> {
        secret_references(text).unwrap().into_iter().collect()
    }

    #[test]
    fn references_are_found_however_they_are_written() {
        for text in [
            "a: ${file:/x}",
            "a: '${file:/x}'",
            "a: \"\\x24{file:/x}\"",
            "a: \"\\u0024\\u007bfile:/x}\"",
            "a: \"${file:\\\n  /x}\"",
            "a: >-\n  ${file:/x}",
            "a: |-\n  ${file:/x}",
            "a: !!str ${file:/x}",
            "a: !secret ${file:/x}",
            // base64 of ${file:/x}; a string field decodes it.
            "a: !!binary JHtmaWxlOi94fQ==",
            "base: &p ${file:/x}\nuse: *p",
            "base: &m {password: '${file:/x}'}\nuse: {<<: *m}",
            "unused: &never [[{deep: '${file:/x}'}]]",
            "params: {zone: '${file:/x}'}",
            "${file:/x}: 1",
            "\u{feff}a: ${file:/x}\r\n",
        ] {
            assert_eq!(refs(text), ["${file:/x}"], "{text:?}");
        }
        assert_eq!(
            refs("a: [1, -2, 3.5, true, ~, '${env:B}', '${env:A}', '${env:A}']"),
            ["${env:A}", "${env:B}"]
        );
    }

    #[test]
    fn a_number_that_is_not_finite_is_no_error() {
        let text = "a: .inf\nb: -.inf\nc: .nan\nd: 1e400\ne: ${env:X}";
        assert_eq!(refs(text), ["${env:X}"]);
    }

    #[test]
    fn a_text_that_is_not_a_reference_is_none() {
        let none: [&str; 0] = [];
        for text in [
            "",
            "a: x ${file:/x}",
            "a: ${file:relative}",
            "a: ${env:1}",
            "# ${file:/x}",
        ] {
            assert_eq!(refs(text), none, "{text:?}");
        }
    }

    #[test]
    fn a_text_that_cannot_be_read_is_an_error_with_a_line() {
        for text in [
            "a: [",
            "a: 1\na: 2",
            "a: 1\n---\nb: ${file:/x}",
            "a: !!binary '!'",
        ] {
            assert!(secret_references(text).is_err(), "{text:?}");
        }
        let e = secret_references("a: 1\nb: [").unwrap_err();
        assert!(e.diagnostics[0].line.is_some(), "{e}");
        let big = "#".repeat(usize::try_from(crate::MAX_CONFIG_BYTES).unwrap() + 1);
        assert!(secret_references(&big).is_err());
    }

    /// What the daemon would resolve is what is found here.
    #[test]
    fn the_password_the_daemon_reads_is_found() {
        let text = "node: { id: e, enterprise: x, site: y }\n\
            sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', username: u, \
                      password: !!binary JHtmaWxlOi94fQ==, queue: { overflow: drop_oldest } }]\n\
            connections: [{ id: a, connector: sim, asset: a, points: [{ path: p, address: counter, type: int32 }] }]\n";
        let config = Config::parse(text).unwrap();
        let read = format!("{:?}", config.sinks[0].password.as_ref().unwrap());
        assert_eq!(refs(text), [read]);
    }
}
