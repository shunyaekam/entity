//! Filters like `kind:photo year:2019 source:takeout text:"tokyo"` turned into SQL.
use rusqlite::types::Value;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub terms: Vec<(String, String)>,
}

/// Split on spaces, keeping "quoted parts" together (quotes removed).
fn words(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// An FTS5 prefix phrase: the input can never be read as FTS syntax.
pub fn fts_phrase(s: &str) -> String {
    format!("\"{}\"*", s.replace('"', "\"\""))
}

impl Filter {
    pub fn parse(s: &str) -> Filter {
        let terms = words(s)
            .into_iter()
            .map(|w| match w.split_once(':') {
                Some((k, v)) if ["kind", "year", "month", "source", "made", "node", "path", "text", "hash"].contains(&k) => {
                    (k.to_string(), v.to_string())
                }
                _ => ("text".to_string(), w),
            })
            .collect();
        Filter { terms }
    }

    pub fn with(mut self, k: &str, v: &str) -> Self {
        self.terms.push((k.into(), v.into()));
        self
    }

    /// A WHERE clause over `things t` plus its arguments.
    pub fn sql(&self) -> (String, Vec<Value>) {
        let mut conds = vec!["1".to_string()];
        let mut args: Vec<Value> = Vec::new();
        let when = "coalesce(t.time, t.arrived), 'unixepoch'";
        for (k, v) in &self.terms {
            let (cond, arg) = match k.as_str() {
                "kind" => ("t.kind = ?".into(), v.to_lowercase()),
                "source" => ("t.source = ?".into(), v.to_lowercase()),
                "hash" => ("t.hash = ?".into(), v.clone()),
                "year" => (format!("strftime('%Y', {when}) = ?"), v.clone()),
                "month" => (format!("strftime('%m', {when}) = ?"), format!("{:0>2}", v)),
                "made" => ("t.made = ?".into(), if matches!(v.as_str(), "true" | "yes" | "1") { "1".into() } else { "0".into() }),
                "node" => ("t.hash IN (SELECT hash FROM locations WHERE node = ?)".into(), v.clone()),
                "path" => ("t.hash IN (SELECT hash FROM locations WHERE instr(path, ?) > 0)".into(), v.clone()),
                _ => (
                    "t.hash IN (SELECT l2.hash FROM fts JOIN locations l2 ON l2.id = fts.rowid WHERE fts MATCH ?)".into(),
                    fts_phrase(v),
                ),
            };
            conds.push(cond);
            args.push(if k == "made" { Value::Integer(arg.parse().unwrap()) } else { Value::Text(arg) });
        }
        (conds.join(" AND "), args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses() {
        let f = Filter::parse(r#"kind:photo year:2019 text:"tokyo tower" beach"#);
        assert_eq!(
            f.terms,
            vec![
                ("kind".into(), "photo".into()),
                ("year".into(), "2019".into()),
                ("text".into(), "tokyo tower".into()),
                ("text".into(), "beach".into())
            ]
        );
        assert_eq!(fts_phrase(r#"a"b"#), r#""a""b"*"#);
    }
}
