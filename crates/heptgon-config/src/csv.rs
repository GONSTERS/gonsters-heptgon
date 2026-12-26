//! CSV point lists, for `heptgonctl import` and the web forms (FR-D07, part, FR-U04). The config
//! rules are not repeated here: `validate` checks the result.

use serde_json::{Map, Number, Value};

/// Columns a CSV file may have. `path`, `address` and `type` are required.
const TEXT: [&str; 6] = ["path", "address", "type", "dataset", "unit", "description"];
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

/// One row: the plain columns in header order, then the grouped ones. Numbers as written.
struct Row {
    plain: Vec<(String, Cell)>,
    groups: Vec<(&'static str, Vec<(&'static str, String)>)>,
}

enum Cell {
    Text(String),
    Number(String),
}

fn rows(csv: &str) -> Result<Vec<Row>, String> {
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
    let mut all = Vec::new();
    for (line, row) in rows {
        if row.len() != header.len() {
            return Err(format!(
                "line {line}: {} fields, the header has {}",
                row.len(),
                header.len()
            ));
        }
        let mut point = Row {
            plain: Vec::new(),
            groups: Vec::new(),
        };
        for (name, cell) in header.iter().zip(&row) {
            let cell = cell.trim();
            if cell.is_empty() {
                if TEXT[..3].contains(name) {
                    return Err(format!("line {line}: '{name}' is empty"));
                }
                continue;
            }
            if TEXT.contains(name) {
                let cell = Cell::Text(cell.to_owned());
                point.plain.push(((*name).to_owned(), cell));
                continue;
            }
            // Numbers go in unquoted, so nothing but a number may pass.
            if !cell.parse::<f64>().is_ok_and(f64::is_finite) {
                return Err(format!("line {line}: '{name}' is not a number: '{cell}'"));
            }
            match GROUPED.iter().find(|g| g.0 == *name) {
                Some(&(_, group, key)) => {
                    let item = (key, cell.to_owned());
                    match point.groups.iter_mut().find(|g| g.0 == group) {
                        Some(g) => g.1.push(item),
                        None => point.groups.push((group, vec![item])),
                    }
                }
                None => {
                    let cell = Cell::Number(cell.to_owned());
                    point.plain.push(((*name).to_owned(), cell));
                }
            }
        }
        all.push(point);
    }
    if all.is_empty() {
        return Err("the file has no points".into());
    }
    Ok(all)
}

/// The YAML `points:` block for the rows of `csv`.
///
/// # Errors
/// The text is not a usable point list. The message names the line where it can.
pub fn points_yaml(csv: &str) -> Result<String, String> {
    let mut out = String::from("    points:\n");
    for row in rows(csv)? {
        let mut items: Vec<String> = row
            .plain
            .into_iter()
            .map(|(name, cell)| match cell {
                // A JSON string is a YAML double-quoted scalar: the cell stays a plain value.
                Cell::Text(text) => format!("{name}: {}", Value::from(text)),
                Cell::Number(number) => format!("{name}: {number}"),
            })
            .collect();
        for (group, inner) in row.groups {
            let inner: Vec<String> = inner.iter().map(|(k, v)| format!("{k}: {v}")).collect();
            items.push(format!("{group}: {{ {} }}", inner.join(", ")));
        }
        out.push_str(&format!("      - {{ {} }}\n", items.join(", ")));
    }
    Ok(out)
}

/// A checked number cell as a JSON number: whole if it is written as an integer.
fn number(cell: &str) -> Value {
    let whole = cell.parse::<i64>().map(Number::from).ok();
    let whole = whole.or_else(|| cell.parse::<u64>().map(Number::from).ok());
    let float = || cell.parse().ok().and_then(Number::from_f64);
    whole.or_else(float).map_or(Value::Null, Value::Number)
}

/// The rows of `csv` as the entries of a `points` list.
///
/// # Errors
/// As [`points_yaml`].
pub fn points(csv: &str) -> Result<Vec<Value>, String> {
    let point = |row: Row| {
        let mut point = Map::new();
        for (name, cell) in row.plain {
            let value = match cell {
                Cell::Text(text) => Value::from(text),
                Cell::Number(cell) => number(&cell),
            };
            point.insert(name, value);
        }
        for (group, inner) in row.groups {
            let inner = inner.into_iter().map(|(k, v)| (k.to_owned(), number(&v)));
            point.insert(group.to_owned(), Value::Object(inner.collect()));
        }
        Value::Object(point)
    };
    Ok(rows(csv)?.into_iter().map(point).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rows_become_points_that_validate() {
        // BOM, CRLF, a quoted comma and quote, a blank line, grouped and empty columns.
        let csv = "\u{feff}path,address,type,unit,description,interval_ms,scale_factor,scale_offset,deadband_abs\r\n\
                   spindle/speed,\"sine:amplitude=1500,offset=1500\",float64,rpm,\"the \"\"main\"\" one: {x}\",500,2,1,5\r\n\
                   \r\n\
                   state/name,constant:value=run,string,,,,,,\r\n";
        let block = points_yaml(csv).unwrap();
        let yaml = format!(
            "node: {{ id: e, enterprise: x, site: y, hierarchy: [line, asset] }}\n\
             sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]\n\
             connections:\n  - id: s\n    connector: sim\n    asset: a/b\n{block}"
        );
        let config = crate::Config::parse(&yaml).unwrap();
        let p = &config.connections[0].points;
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].address, "sine:amplitude=1500,offset=1500");
        assert_eq!(p[0].description.as_deref(), Some("the \"main\" one: {x}"));
    }

    #[test]
    fn values_say_the_same_as_the_yaml() {
        let csv = "path,address,type,unit,bit,interval_ms,scale_factor,scale_offset,range_max\n\
                   a,007,bool,yes,007,+500,1.50,.5,1e3\n";
        assert_eq!(
            points(csv).unwrap(),
            [
                json!({"path": "a", "address": "007", "type": "bool", "unit": "yes", "bit": 7,
                    "interval_ms": 500, "scale": {"factor": 1.5, "offset": 0.5},
                    "range": {"max": 1000.0}})
            ]
        );
    }

    #[test]
    fn twenty_thousand_rows() {
        let mut csv = String::from("path,address,type\n");
        for i in 0..20_000 {
            csv.push_str(&format!("p/{i},constant:value={i},int32\n"));
        }
        let all = points(&csv).unwrap();
        assert_eq!(all.len(), 20_000);
        assert_eq!(all[19_999]["path"], "p/19999");
        csv.push_str("x,y\n");
        assert!(points(&csv).unwrap_err().contains("line 20002: 2 fields"));
    }

    #[test]
    fn mistakes_name_the_line() {
        let err = |csv: &str| points(csv).unwrap_err();
        assert!(err("path,address\n").contains("'type' is missing"));
        assert!(err("path,address,type,typo\n").contains("unknown column 'typo'"));
        assert!(err("path;address;type\n").contains("comma separated"));
        assert!(err("path,address,type\n").contains("no points"));
        assert!(err("path,address,type\na,b\n").contains("line 2: 2 fields"));
        // Two stray quotes over two rows, as the UI's paste gives them: cells to spare.
        assert!(err("path,address,type\na,1,\"b\nc\",2,int16\n").contains("line 2: 5 fields"));
        assert!(err("path,address,type\na,,int16\n").contains("'address' is empty"));
        assert!(err("path,address,type\na,\"b,int16\n").contains("not closed"));
        // A cell cannot smuggle YAML through a numeric column.
        let injected = "path,address,type,bit\na,b,bool,\"1, unit: x\"\n";
        assert!(err(injected).contains("line 2: 'bit' is not a number"));
    }
}
