//! `heptgonctl import --csv`: turns a point list into the `points:` block of a connection
//! (FR-D07, part). The config rules are not repeated here: `validate` checks the result.

/// Columns a CSV file may have. `path`, `address` and `type` are required.
const TEXT: [&str; 5] = ["path", "address", "type", "unit", "description"];
const NUMBER: [&str; 4] = ["interval_ms", "heartbeat_s", "stale_after_s", "bit"];
/// `(column, YAML group, key)`.
const GROUPED: [(&str, &str, &str); 6] = [
    ("scale_factor", "scale", "factor"),
    ("scale_offset", "scale", "offset"),
    ("deadband_abs", "deadband", "abs"),
    ("deadband_percent", "deadband", "percent"),
    ("range_min", "range", "min"),
    ("range_max", "range", "max"),
];

/// Splits CSV (RFC 4180: comma, double quotes) into records, each with its first line number.
fn records(text: &str) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut all = Vec::new();
    let (mut record, mut field) = (Vec::new(), String::new());
    let (mut quoted, mut line, mut start) = (false, 1, 1);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => record.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                line += 1;
                record.push(std::mem::take(&mut field));
                all.push((start, std::mem::take(&mut record)));
                start = line;
            }
            _ => {
                line += usize::from(c == '\n');
                field.push(c);
            }
        }
    }
    if quoted {
        return Err(format!("line {start}: a quoted field is not closed"));
    }
    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        all.push((start, record));
    }
    all.retain(|(_, r)| r.iter().any(|f| !f.trim().is_empty()));
    Ok(all)
}

/// The YAML `points:` block for the rows of `csv`.
pub(crate) fn points(csv: &str) -> Result<String, String> {
    let mut rows = records(csv)?.into_iter();
    let (_, header) = rows.next().ok_or("the file is empty")?;
    let header: Vec<&str> = header.iter().map(|h| h.trim()).collect();
    for (i, name) in header.iter().enumerate() {
        let known =
            TEXT.contains(name) || NUMBER.contains(name) || GROUPED.iter().any(|g| g.0 == *name);
        if !known {
            return Err(format!(
                "unknown column '{name}' (comma separated header expected)"
            ));
        }
        if header[..i].contains(name) {
            return Err(format!("column '{name}' appears twice"));
        }
    }
    if let Some(missing) = TEXT[..3].iter().find(|c| !header.contains(*c)) {
        return Err(format!("column '{missing}' is missing"));
    }
    let mut out = String::from("    points:\n");
    let mut count = 0;
    for (line, row) in rows {
        if row.len() != header.len() {
            return Err(format!(
                "line {line}: {} fields, the header has {}",
                row.len(),
                header.len()
            ));
        }
        let mut items = Vec::new();
        let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
        for (name, cell) in header.iter().zip(&row) {
            let cell = cell.trim();
            if cell.is_empty() {
                if TEXT[..3].contains(name) {
                    return Err(format!("line {line}: '{name}' is empty"));
                }
                continue;
            }
            if TEXT.contains(name) {
                // A JSON string is a YAML double-quoted scalar: the cell stays a plain value.
                items.push(format!("{name}: {}", serde_json::Value::from(cell)));
                continue;
            }
            // Numbers go in unquoted, so nothing but a number may pass.
            if !cell.parse::<f64>().is_ok_and(f64::is_finite) {
                return Err(format!("line {line}: '{name}' is not a number: '{cell}'"));
            }
            match GROUPED.iter().find(|g| g.0 == *name) {
                Some(&(_, group, key)) => {
                    let item = format!("{key}: {cell}");
                    match groups.iter_mut().find(|g| g.0 == group) {
                        Some(g) => g.1.push(item),
                        None => groups.push((group, vec![item])),
                    }
                }
                None => items.push(format!("{name}: {cell}")),
            }
        }
        for (group, inner) in groups {
            items.push(format!("{group}: {{ {} }}", inner.join(", ")));
        }
        out.push_str(&format!("      - {{ {} }}\n", items.join(", ")));
        count += 1;
    }
    if count == 0 {
        return Err("the file has no points".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_become_points_that_validate() {
        // BOM, CRLF, a quoted comma and quote, a blank line, grouped and empty columns.
        let csv = "\u{feff}path,address,type,unit,description,interval_ms,scale_factor,scale_offset,deadband_abs\r\n\
                   spindle/speed,\"sine:amplitude=1500,offset=1500\",float64,rpm,\"the \"\"main\"\" one: {x}\",500,2,1,5\r\n\
                   \r\n\
                   state/name,constant:value=run,string,,,,,,\r\n";
        let block = points(csv).unwrap();
        let yaml = format!(
            "node: {{ id: e, enterprise: x, site: y, hierarchy: [line, asset] }}\n\
             sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]\n\
             connections:\n  - id: s\n    connector: sim\n    asset: a/b\n{block}"
        );
        let config = heptgon_config::Config::parse(&yaml).unwrap();
        let p = &config.connections[0].points;
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].address, "sine:amplitude=1500,offset=1500");
        assert_eq!(p[0].description.as_deref(), Some("the \"main\" one: {x}"));
    }

    #[test]
    fn mistakes_name_the_line() {
        let err = |csv: &str| points(csv).unwrap_err();
        assert!(err("path,address\n").contains("'type' is missing"));
        assert!(err("path,address,type,typo\n").contains("unknown column 'typo'"));
        assert!(err("path;address;type\n").contains("comma separated"));
        assert!(err("path,address,type\n").contains("no points"));
        assert!(err("path,address,type\na,b\n").contains("line 2: 2 fields"));
        assert!(err("path,address,type\na,,int16\n").contains("'address' is empty"));
        assert!(err("path,address,type\na,\"b,int16\n").contains("not closed"));
        // A cell cannot smuggle YAML through a numeric column.
        let injected = "path,address,type,bit\na,b,bool,\"1, unit: x\"\n";
        assert!(err(injected).contains("line 2: 'bit' is not a number"));
    }
}
