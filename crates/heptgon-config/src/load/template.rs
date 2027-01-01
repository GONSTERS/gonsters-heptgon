//! Asset templates (FR-D07): a named point list that connections reuse, filled in with their own
//! parameters before validation, so every point rule applies to the result (ADR-0034).

use std::collections::{BTreeMap, BTreeSet};

use super::Problems;
use crate::raw::{RawConfig, RawPoint};

/// Templates let a small file declare many points: bound what one file can expand to.
const MAX_POINTS: usize = 100_000;
const MAX_PARAM_LEN: usize = 256;
/// A parameter used many times in one field, on every point, multiplies.
const MAX_FIELD_BYTES: usize = 64 * 1024;
const MAX_FILLED_BYTES: usize = 64 * 1024 * 1024;

/// Replaces each `{name}` that has a parameter. Unknown names are collected in `missing`.
/// Braces around anything that is not a name stay as they are.
fn fill(
    text: &str,
    params: &BTreeMap<String, String>,
    used: &mut BTreeSet<String>,
    missing: &mut BTreeSet<String>,
) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        let name = rest.find('}').map(|close| &rest[..close]).filter(|n| {
            n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        let Some(name) = name else {
            out.push('{');
            continue;
        };
        if let Some(value) = params.get(name) {
            used.insert(name.to_owned());
            // The caller refuses a longer result: stop growing it.
            if out.len() <= MAX_FIELD_BYTES {
                out.push_str(value);
            }
        } else {
            missing.insert(name.to_owned());
        }
        rest = &rest[name.len() + 1..];
    }
    out.push_str(rest);
    out
}

/// Appends the template points to each connection that names a template. A connection's own
/// points keep their index.
pub(super) fn expand(raw: &mut RawConfig, problems: &mut Problems) {
    let mut filled = 0usize;
    let mut total: usize = raw.connections.iter().map(|c| c.points.len()).sum();
    for (i, connection) in raw.connections.iter_mut().enumerate() {
        let base = format!("connections[{i}]");
        let Some(wanted) = &connection.template else {
            if !connection.params.is_empty() {
                problems.add::<()>(format!("{base}.params"), None, "params need a template");
            }
            continue;
        };
        let Some(template) = raw.templates.get(&wanted.value) else {
            problems.add(
                format!("{base}.template"),
                Some(wanted),
                format!("there is no template '{}'", wanted.value),
            );
            continue;
        };
        if let Some((name, _)) = connection
            .params
            .iter()
            .find(|(_, v)| v.len() > MAX_PARAM_LEN)
        {
            problems.add::<()>(
                format!("{base}.params.{name}"),
                None,
                format!("longer than {MAX_PARAM_LEN} bytes"),
            );
            continue;
        }
        total = total.saturating_add(template.points.len());
        if total > MAX_POINTS {
            problems.add(
                format!("{base}.template"),
                Some(wanted),
                format!("more than {MAX_POINTS} points after expanding templates"),
            );
            return;
        }
        let (mut used, mut missing) = (BTreeSet::new(), BTreeSet::new());
        for point in &template.points {
            let mut p: RawPoint = point.clone();
            let mut long = false;
            let mut set = |text: &mut String| {
                *text = fill(text, &connection.params, &mut used, &mut missing);
                long |= text.len() > MAX_FIELD_BYTES;
                filled = filled.saturating_add(text.len());
            };
            set(&mut p.path.value);
            if let Some(d) = &mut p.dataset {
                set(&mut d.value);
            }
            for v in [&mut p.address, &mut p.expression].into_iter().flatten() {
                set(&mut v.value);
            }
            if let Some(a) = &mut p.aggregate {
                set(&mut a.of.value);
            }
            if let Some(o) = &mut p.oee {
                set(&mut o.running.value);
                set(&mut o.total.value);
                for v in [&mut o.good, &mut o.reset].into_iter().flatten() {
                    set(&mut v.value);
                }
            }
            // The code of a script keeps its braces.
            if let Some(s) = &mut p.script {
                s.inputs.values_mut().for_each(&mut set);
            }
            if let Some(d) = &mut p.description {
                set(d);
            }
            if long || filled > MAX_FILLED_BYTES {
                problems.add(
                    format!("{base}.template"),
                    Some(wanted),
                    format!(
                        "the text is too long after filling in the template '{}'",
                        wanted.value
                    ),
                );
                return;
            }
            connection.points.push(p);
        }
        for name in missing {
            problems.add(
                format!("{base}.params"),
                Some(wanted),
                format!("template '{}' needs the parameter '{name}'", wanted.value),
            );
        }
        for name in connection.params.keys().filter(|k| !used.contains(*k)) {
            problems.add::<()>(
                format!("{base}.params.{name}"),
                None,
                format!("template '{}' does not use it", wanted.value),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MAX_PARAM_LEN;
    use crate::Config;

    fn yaml(connections: &str) -> String {
        format!(
            "node: {{ id: e, enterprise: x, site: y, hierarchy: [line, asset] }}\n\
             sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]\n\
             templates:\n\
             \x20 press:\n\
             \x20   points:\n\
             \x20     - {{ path: 'temp/{{zone}}', address: 'sine:amplitude={{amp}}', type: float64, description: 'zone {{zone}} {{ kept }}' }}\n\
             connections:\n{connections}"
        )
    }

    fn errors(connections: &str) -> String {
        Config::parse(&yaml(connections)).unwrap_err().to_string()
    }

    #[test]
    fn connections_share_a_template_with_their_own_parameters() {
        let config = Config::parse(&yaml(
            "  - { id: a, connector: sim, asset: l/a, template: press, params: { zone: z1, amp: '5' } }\n\
             \x20 - id: b\n\
             \x20   connector: sim\n\
             \x20   asset: l/b\n\
             \x20   template: press\n\
             \x20   params: { zone: z2, amp: '9' }\n\
             \x20   points: [{ path: own, address: 'counter:step=1', type: int32 }]\n",
        ))
        .unwrap();
        let a = &config.connections[0].points[0];
        assert_eq!(a.address, "sine:amplitude=5");
        assert_eq!(a.description.as_deref(), Some("zone z1 { kept }"));
        let b: Vec<String> = config.connections[1]
            .points
            .iter()
            .map(|p| p.path.to_string())
            .collect();
        assert_eq!(b, ["own", "temp/z2"]);
    }

    #[test]
    fn a_template_cannot_expand_to_very_long_text() {
        let amp = "1".repeat(MAX_PARAM_LEN);
        let text = yaml(&format!(
            "  - {{ id: a, connector: sim, asset: l/a, template: press, params: {{ zone: z, amp: '{amp}' }} }}\n"
        ))
        .replace("zone {zone} {{ kept }}", &"{amp}".repeat(20_000))
        .replace("zone {zone} { kept }", &"{amp}".repeat(20_000));
        let error = Config::parse(&text).unwrap_err().to_string();
        assert!(error.contains("after filling"), "{error}");
    }

    #[test]
    fn template_mistakes_are_reported() {
        let base = "  - { id: a, connector: sim, asset: l/a, ";
        assert!(errors(&format!("{base}template: nope }}\n")).contains("no template 'nope'"));
        let missing = errors(&format!(
            "{base}template: press, params: {{ zone: z }} }}\n"
        ));
        assert!(missing.contains("needs the parameter 'amp'"), "{missing}");
        let extra = errors(&format!(
            "{base}template: press, params: {{ zone: z, amp: '1', typo: x }} }}\n"
        ));
        assert!(extra.contains("does not use it"), "{extra}");
        let loose = errors(&format!(
            "{base}params: {{ a: b }}, points: [{{ path: p, address: 'counter:step=1', type: int32 }}] }}\n"
        ));
        assert!(loose.contains("params need a template"), "{loose}");
        // A parameter cannot break out of the point path rules.
        let bad = errors(&format!(
            "{base}template: press, params: {{ zone: 'a/+/#', amp: '1' }} }}\n"
        ));
        assert!(bad.contains("connections[0].points[0].path"), "{bad}");
    }
}
