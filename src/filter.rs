//! Parse a filter once per edit. Whitespace is AND, pipes are OR and ! negates one test.
use crate::model::{EventKind, Process};
use std::{str::FromStr, sync::Arc};

/// One immutable, compiled rule. Sharing the expression lets the sampler tell
/// a newly armed watch apart from one that was active in the previous scan.
#[derive(Clone, Debug)]
pub struct Watch(Arc<Rule>);

#[derive(Debug)]
struct Rule {
    text: String,
    filter: Filter,
}

impl FromStr for Watch {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let filter = Filter::parse(text)?;
        if filter.0.is_empty() {
            return Err("apply a process filter before arming a watch".into());
        }
        if filter
            .0
            .iter()
            .flatten()
            .any(|t| matches!(t.predicate, Predicate::Event(_)))
        {
            return Err("a watch needs a process condition, such as cpu>25".into());
        }
        Ok(Self(Arc::new(Rule {
            text: text.to_owned(),
            filter,
        })))
    }
}

impl Watch {
    pub fn needs_two_rates(&self) -> bool {
        self.0.filter.needs_two_rates()
    }

    pub fn text(&self) -> &str {
        &self.0.text
    }
    pub fn same_rule(&self, other: &Watch) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn matches(&self, p: &Process) -> bool {
        self.0.filter.matches(p, None, p.rss_delta)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Filter(Vec<Vec<Test>>);

#[derive(Clone, Debug)]
struct Test {
    negate: bool,
    predicate: Predicate,
}

#[derive(Clone, Debug)]
enum Predicate {
    Text(String),
    Name(String),
    State(String),
    Event(String),
    Rule(String),
    Suspicious,
    Number(Field, Op, f64),
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Pid,
    Parent,
    Cpu,
    Rise,
    Mem,
    Growth,
    Threads,
    Age,
    Read,
    Write,
    Io,
    Session,
    Handles,
    Risk,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Eq,
    Ne,
    Ge,
    Gt,
    Le,
    Lt,
}

impl Op {
    fn matches(self, value: f64, limit: f64) -> bool {
        match self {
            Self::Eq => value == limit,
            Self::Ne => value != limit,
            Self::Ge => value >= limit,
            Self::Gt => value > limit,
            Self::Le => value <= limit,
            Self::Lt => value < limit,
        }
    }
}

impl Filter {
    pub fn needs_two_rates(&self) -> bool {
        self.0
            .iter()
            .flatten()
            .any(|t| matches!(t.predicate, Predicate::Number(Field::Rise, _, _)))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Detection conditions evaluate raw process counters, before findings and events exist.
    pub fn condition(text: &str) -> Result<Self, String> {
        let filter = Self::parse(text)?;
        if filter.0.iter().flatten().any(|t| {
            matches!(
                t.predicate,
                Predicate::Rule(_)
                    | Predicate::Suspicious
                    | Predicate::Event(_)
                    | Predicate::Number(Field::Risk, _, _)
            )
        }) {
            return Err("a detection rule cannot reference event, rule, risk or suspicious".into());
        }
        Ok(filter)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut groups = Vec::new();
        let mut tests = Vec::new();
        let mut token = String::new();
        let mut quoted = false;
        for c in text.chars().chain([' ']) {
            if c == '"' {
                quoted = !quoted;
            } else if !quoted && (c.is_whitespace() || c == '|') {
                if !token.is_empty() {
                    tests.push(Test::parse(&token)?);
                    token.clear();
                }
                if c == '|' {
                    if tests.is_empty() {
                        return Err("expected a condition before |".into());
                    }
                    groups.push(std::mem::take(&mut tests));
                }
            } else {
                token.push(c);
            }
        }
        if quoted {
            return Err("missing closing quote".into());
        }
        if tests.is_empty() {
            return Err("expected another condition".into());
        }
        groups.push(tests);
        Ok(Self(groups))
    }

    pub fn matches(&self, p: &Process, event: Option<EventKind>, growth: Option<i64>) -> bool {
        self.is_empty()
            || self.0.iter().any(|tests| {
                tests
                    .iter()
                    .all(|test| test.predicate.matches(p, event, growth) != test.negate)
            })
    }
}

impl Test {
    fn parse(input: &str) -> Result<Self, String> {
        let negate = input.starts_with('!');
        let token = if negate { &input[1..] } else { input };
        if token.is_empty() {
            return Err("missing condition after !".into());
        }
        let Some(i) = token.find([':', '=', '<', '>', '!']) else {
            return Ok(Self {
                negate,
                predicate: if token.eq_ignore_ascii_case("suspicious") {
                    Predicate::Suspicious
                } else {
                    Predicate::Text(token.to_lowercase())
                },
            });
        };
        let (field, tail) = token.split_at(i);
        let (op, value) = [
            (">=", Op::Ge),
            ("<=", Op::Le),
            ("!=", Op::Ne),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("=", Op::Eq),
            (":", Op::Eq),
        ]
        .into_iter()
        .find_map(|(s, op)| tail.strip_prefix(s).map(|v| (op, v)))
        .ok_or_else(|| format!("invalid operator in {token}"))?;
        if value.is_empty() {
            return Err(format!("missing value for {field}"));
        }
        let name = field.to_ascii_lowercase();
        if matches!(name.as_str(), "name" | "state" | "event" | "rule") {
            if !matches!(op, Op::Eq | Op::Ne) {
                return Err(format!("use : or != with {field}"));
            }
            let value = value.to_lowercase();
            let predicate = match name.as_str() {
                "state" => Predicate::State(value),
                "event" => Predicate::Event(value),
                "rule" => Predicate::Rule(value),
                _ => Predicate::Name(value),
            };
            return Ok(Self {
                negate: negate ^ matches!(op, Op::Ne),
                predicate,
            });
        }
        let field = match name.as_str() {
            "pid" => Field::Pid,
            "risk" => Field::Risk,
            "ppid" => Field::Parent,
            "cpu" => Field::Cpu,
            "rise" => Field::Rise,
            "mem" | "rss" => Field::Mem,
            "growth" | "delta" => Field::Growth,
            "threads" => Field::Threads,
            "age" => Field::Age,
            "read" => Field::Read,
            "write" => Field::Write,
            "io" => Field::Io,
            "session" => Field::Session,
            "handles" => Field::Handles,
            _ => return Err(format!("unknown field '{field}'")),
        };
        let limit = parse_value(field, value)
            .ok_or_else(|| format!("invalid value '{value}' for {name}"))?;
        Ok(Self {
            negate,
            predicate: Predicate::Number(field, op, limit),
        })
    }
}

fn parse_value(field: Field, raw: &str) -> Option<f64> {
    let i = raw
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '-' | '+'))
        .unwrap_or(raw.len());
    let value = raw[..i].parse::<f64>().ok()?;
    let unit = raw[i..].to_ascii_lowercase();
    let scale = match (field, unit.as_str()) {
        (_, "") | (Field::Rise, "pp") | (Field::Cpu, "%") | (Field::Age, "s") => 1.0,
        (Field::Age, "m") => 60.0,
        (Field::Age, "h") => 3600.0,
        (Field::Age, "d") => 86400.0,
        (Field::Mem | Field::Growth | Field::Read | Field::Write | Field::Io, unit) => {
            let unit = match field {
                Field::Read | Field::Write | Field::Io => unit.strip_suffix("/s").unwrap_or(unit),
                _ => unit,
            };
            match unit {
                "b" => 1.0,
                "k" | "kb" | "kib" => 1024.0,
                "m" | "mb" | "mib" => 1024.0_f64.powi(2),
                "g" | "gb" | "gib" => 1024.0_f64.powi(3),
                "t" | "tb" | "tib" => 1024.0_f64.powi(4),
                _ => return None,
            }
        }
        _ => return None,
    };
    let result = value * scale;
    result.is_finite().then_some(result)
}

impl Predicate {
    fn matches(&self, p: &Process, event: Option<EventKind>, growth: Option<i64>) -> bool {
        match self {
            Self::Text(text) => {
                contains(&p.name, text)
                    || (text.as_bytes()[0].is_ascii_digit()
                        && text.parse::<u32>().ok() == Some(p.pid))
            }
            Self::Name(name) => contains(&p.name, name),
            Self::Suspicious => p.risk() != 0,
            Self::Rule(name) => p
                .findings()
                .iter()
                .any(|f| f.rule.eq_ignore_ascii_case(name)),
            Self::State(state) => {
                p.state.label() == state || p.state.code().eq_ignore_ascii_case(state)
            }
            Self::Event(kind) => event.is_some_and(|e| {
                e.label().eq_ignore_ascii_case(kind)
                    || (e == EventKind::Io && kind == "io")
                    || (e == EventKind::Growth && kind == "growth")
                    || (e == EventKind::Renamed && kind == "renamed")
            }),
            Self::Number(field, op, value) => {
                let number = match field {
                    Field::Pid => Some(p.pid as f64),
                    Field::Risk => Some(f64::from(p.risk())),
                    Field::Parent => Some(p.ppid as f64),
                    Field::Cpu => p.cpu_percent.map(f64::from),
                    Field::Rise => p.cpu_delta.map(f64::from),
                    Field::Mem => Some(p.rss_bytes as f64),
                    Field::Growth => growth.map(|v| v as f64),
                    Field::Threads => Some(p.threads as f64),
                    Field::Age => Some(p.age_secs as f64),
                    Field::Read => p.io_bytes_per_sec.map(|io| io.read as f64),
                    Field::Write => p.io_bytes_per_sec.map(|io| io.write as f64),
                    Field::Io => p.io_bytes_per_sec.map(|io| io.total() as f64),
                    Field::Session => Some(p.session as f64),
                    Field::Handles => p.handles.map(f64::from),
                };
                number.is_some_and(|n| op.matches(n, *value))
            }
        }
    }
}

fn contains(s: &str, lower: &str) -> bool {
    if s.is_ascii() && lower.is_ascii() {
        s.as_bytes()
            .windows(lower.len())
            .any(|w| w.eq_ignore_ascii_case(lower.as_bytes()))
    } else {
        s.to_lowercase().contains(lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Io, MIB, State};

    fn example() -> Process {
        Process {
            pid: 1034,
            ppid: 53,
            name: "My Worker".into(),
            state: State::Sleeping,
            threads: 3,
            cpu_percent: Some(47.5),
            age_secs: 60,
            rss_bytes: 2 * MIB,
            io_bytes_per_sec: Some(Io {
                read: MIB,
                write: 5,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn units_alternatives_quotes_and_negation() {
        let p = example();
        for input in [
            "pid:1034 ppid=53 cpu>=47.5% rss<2.1MiB !chrome state:s",
            "threads>3 | name:\"my work\" !state:running age=1m",
            "read>=1M/s write!=1 io>1m growth<-1K",
            "1034",
            "worker",
            "  ",
        ] {
            assert!(
                Filter::parse(input).unwrap().matches(&p, None, Some(-1025)),
                "{input}"
            );
        }
        for input in [
            "cpu>47.5",
            "state:r",
            "pid:103",
            "age>1m | !worker",
            "handles=0",
            "name!=work",
        ] {
            assert!(
                !Filter::parse(input).unwrap().matches(&p, None, None),
                "{input}"
            );
        }
        assert!(
            Filter::parse("event:io")
                .unwrap()
                .matches(&p, Some(EventKind::Io), None)
        );
    }

    #[test]
    fn rejects_typos_and_partial_syntax() {
        for input in [
            "unknown:7",
            "mem>",
            "mem>1M/s",
            "pid:3M",
            "cpu:hello",
            "a |",
            "!",
            "|",
            "\"word",
            "name>xyz",
        ] {
            assert!(Filter::parse(input).is_err(), "{input}");
        }
    }
}
