//! Rewrites a JSON text so that it says something else in a few places and
//! is byte for byte what it was everywhere else.
//!
//! The coding agents' settings files are the person's own. Reading one into
//! a tree and printing the tree again would change it wherever the printer
//! and the person disagree: a number written as 1e3 or with thirty digits,
//! a list kept on one line, the indentation, a key named twice. So the
//! file is never printed again as a whole. The text is walked once to find
//! where each value sits, and the new text is put together from the old
//! one: a value that is the same before and after is copied as it stands,
//! and only what the change adds is written fresh.
//!
//! The result is read back before it is handed out, and has to say exactly
//! what was meant. A text that cannot be changed that way is refused, and
//! the file stays as it is.

use serde_json::{Map, Value};

/// How fresh text is laid out: one level of indentation and the line end,
/// both as the file already uses them.
pub struct Layout<'a> {
    pub indent: &'a str,
    pub line_end: &'a str,
}

/// Why a text was left alone.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// An object names this key twice and the key's value has to change:
    /// which of the two is meant cannot be known.
    Twice(String),
    /// This number would have to be written again and would not come out
    /// as it is written now.
    Number(String),
    /// The text is not what it was said to be, or the result did not read
    /// back as what was meant.
    Mismatch,
}

/// One value in the text. `lead` is where the white space before it
/// starts (after the bracket or comma in front of it).
struct Node {
    lead: usize,
    start: usize,
    end: usize,
    kind: Kind,
}

enum Kind {
    Object(Vec<Member>),
    Array(Vec<Node>),
    Leaf,
}

/// One `"key": value` of an object. `lead` as for a node, before the key.
struct Member {
    key: String,
    lead: usize,
    key_at: usize,
    value: Node,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// Finds where every value of a JSON text is. The text has already been
/// read by serde_json, so this only has to be right about where strings
/// and brackets end; anything it does not expect ends the walk.
struct Scan<'a> {
    text: &'a str,
    i: usize,
}

impl Scan<'_> {
    fn at(&self) -> Option<u8> {
        self.text.as_bytes().get(self.i).copied()
    }

    fn space(&mut self) {
        while self.at().is_some_and(is_space) {
            self.i += 1;
        }
    }

    /// From an opening quote to just past the closing one.
    fn string(&mut self) -> Option<()> {
        self.i += 1;
        loop {
            match self.at()? {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    return Some(());
                }
                _ => self.i += 1,
            }
        }
    }

    fn value(&mut self, lead: usize) -> Option<Node> {
        self.space();
        let start = self.i;
        let kind = match self.at()? {
            b'{' => {
                self.i += 1;
                let mut members = Vec::new();
                loop {
                    let lead = self.i;
                    self.space();
                    match self.at()? {
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        b'"' => {}
                        _ => return None,
                    }
                    let key_at = self.i;
                    self.string()?;
                    let key = serde_json::from_str(self.text.get(key_at..self.i)?).ok()?;
                    self.space();
                    if self.at()? != b':' {
                        return None;
                    }
                    self.i += 1;
                    let value = self.value(lead)?;
                    members.push(Member {
                        key,
                        lead,
                        key_at,
                        value,
                    });
                    self.space();
                    match self.at()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                Kind::Object(members)
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    let lead = self.i;
                    self.space();
                    if self.at()? == b']' {
                        self.i += 1;
                        break;
                    }
                    items.push(self.value(lead)?);
                    self.space();
                    match self.at()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                Kind::Array(items)
            }
            b'"' => {
                self.string()?;
                Kind::Leaf
            }
            _ => {
                // A number, true, false or null: up to whatever ends it.
                while self
                    .at()
                    .is_some_and(|c| !is_space(c) && !matches!(c, b',' | b'}' | b']'))
                {
                    self.i += 1;
                }
                if self.i == start {
                    return None;
                }
                Kind::Leaf
            }
        };
        Some(Node {
            lead,
            start,
            end: self.i,
            kind,
        })
    }
}

/// A value inside a list or an object as it goes into the new text.
enum Kid<'a> {
    /// One that was there, by its place among the old ones, with its text
    /// (changed inside where it had to be).
    Kept(usize, String),
    /// A new one, with its key when it goes into an object.
    New(Option<&'a str>, &'a Value),
}

/// A number in `v` that is not a whole number of 64 bits: printing it
/// could write it differently from how its file wrote it.
fn odd_number(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) if n.is_f64() => Some(n.to_string()),
        Value::Array(list) => list.iter().find_map(odd_number),
        Value::Object(map) => map.values().find_map(odd_number),
        _ => None,
    }
}

/// Two objects with the same keys: one may be the other after a change
/// inside it.
fn same_keys(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.keys().all(|k| b.contains_key(k))
        }
        _ => false,
    }
}

fn pretty(v: &Value, indent: &str) -> String {
    use serde::Serialize;
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    if v.serialize(&mut ser).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

struct Writer<'a> {
    text: &'a str,
    lay: &'a Layout<'a>,
    /// The text has more than one line, so what is added gets lines of its
    /// own; a one-line text stays one line.
    lines: bool,
}

impl Writer<'_> {
    /// The white space the line holding `pos` begins with.
    fn line_indent(&self, pos: usize) -> &str {
        let line = self.text[..pos].rfind('\n').map_or(0, |i| i + 1);
        let rest = &self.text[line..pos];
        &rest[..rest.len() - rest.trim_start_matches([' ', '\t']).len()]
    }

    /// `v` written fresh. With `indent` it is spread over lines, each
    /// after the first starting with `indent`; without, it is one line.
    fn fresh(&self, v: &Value, indent: Option<&str>) -> Result<String, Refusal> {
        if let Some(n) = odd_number(v) {
            return Err(Refusal::Number(n));
        }
        Ok(match indent {
            Some(prefix) => {
                let line = format!("{}{prefix}", self.lay.line_end);
                pretty(v, self.lay.indent).replace('\n', &line)
            }
            None => serde_json::to_string(v).unwrap_or_default(),
        })
    }

    fn value(
        &self,
        out: &mut String,
        n: &Node,
        before: &Value,
        after: &Value,
    ) -> Result<(), Refusal> {
        if before == after {
            // The same: every byte of it stays.
            out.push_str(&self.text[n.start..n.end]);
            return Ok(());
        }
        match (&n.kind, before, after) {
            (Kind::Object(members), Value::Object(b), Value::Object(a)) => {
                self.object(out, n, members, b, a)
            }
            (Kind::Array(items), Value::Array(b), Value::Array(a)) => {
                self.array(out, n, items, b, a)
            }
            _ => {
                // Another value altogether takes its place.
                let indent = self.lines.then(|| self.line_indent(n.start));
                out.push_str(&self.fresh(after, indent)?);
                Ok(())
            }
        }
    }

    fn object(
        &self,
        out: &mut String,
        n: &Node,
        members: &[Member],
        before: &Map<String, Value>,
        after: &Map<String, Value>,
    ) -> Result<(), Refusal> {
        let mut kids = Vec::new();
        for (i, m) in members.iter().enumerate() {
            // A key that is gone takes its text with it.
            let Some(a) = after.get(&m.key) else {
                continue;
            };
            let b = before.get(&m.key).ok_or(Refusal::Mismatch)?;
            let mut text = self.text[m.key_at..m.value.start].to_string();
            if members.iter().filter(|o| o.key == m.key).count() > 1 {
                // Named twice. Left exactly as written while its value
                // stays; there is no telling which one to change.
                if a != b {
                    return Err(Refusal::Twice(m.key.clone()));
                }
                text.push_str(&self.text[m.value.start..m.value.end]);
            } else {
                self.value(&mut text, &m.value, b, a)?;
            }
            kids.push(Kid::Kept(i, text));
        }
        for (key, v) in after {
            if !before.contains_key(key) {
                kids.push(Kid::New(Some(key), v));
            }
        }
        let leads: Vec<&str> = members
            .iter()
            .map(|m| &self.text[m.lead..m.key_at])
            .collect();
        let last = members.last().map_or(n.start + 1, |m| m.value.end);
        self.put(
            out,
            n,
            ('{', '}'),
            &leads,
            &self.text[last..n.end - 1],
            kids,
        )
    }

    fn array(
        &self,
        out: &mut String,
        n: &Node,
        items: &[Node],
        before: &[Value],
        after: &[Value],
    ) -> Result<(), Refusal> {
        if items.len() != before.len() {
            return Err(Refusal::Mismatch);
        }
        // Which old item each new one is: the same one further along, or
        // one that changed inside (same keys, and not kept as it was
        // anywhere). Order is kept, so the search only moves forward.
        let mut from = 0;
        let mut kids = Vec::new();
        for a in after {
            let rest = from..before.len();
            let same = rest.clone().find(|&k| before[k] == *a);
            let changed = || {
                rest.clone()
                    .find(|&k| same_keys(&before[k], a) && !after.contains(&before[k]))
            };
            match same.or_else(changed) {
                Some(k) => {
                    from = k + 1;
                    let mut text = String::new();
                    self.value(&mut text, &items[k], &before[k], a)?;
                    kids.push(Kid::Kept(k, text));
                }
                None => kids.push(Kid::New(None, a)),
            }
        }
        let leads: Vec<&str> = items
            .iter()
            .map(|it| &self.text[it.lead..it.start])
            .collect();
        let last = items.last().map_or(n.start + 1, |it| it.end);
        self.put(
            out,
            n,
            ('[', ']'),
            &leads,
            &self.text[last..n.end - 1],
            kids,
        )
    }

    /// Writes a list or an object from its parts. `leads` is the white
    /// space that stood before each old part and `tail` what stood before
    /// the closing bracket: kept parts keep theirs, and new parts are set
    /// out like the ones already there.
    fn put(
        &self,
        out: &mut String,
        n: &Node,
        (open, close): (char, char),
        leads: &[&str],
        tail: &str,
        kids: Vec<Kid<'_>>,
    ) -> Result<(), Refusal> {
        out.push(open);
        if kids.is_empty() {
            out.push(close);
            return Ok(());
        }
        let (first, rest, tail) = match leads.first() {
            Some(first) => {
                // A new part is set out as the last one was; after a lone
                // first part, as that was when it began a line.
                let alone = if first.contains('\n') { first } else { "" };
                let rest = leads.last().filter(|_| leads.len() > 1).unwrap_or(&alone);
                (first.to_string(), rest.to_string(), tail.to_string())
            }
            // It was empty: a line each, one level in from the line it
            // opens on, unless the whole text is one line.
            None if self.lines => {
                let own = self.line_indent(n.start);
                let inner = format!("{}{own}{}", self.lay.line_end, self.lay.indent);
                (inner.clone(), inner, format!("{}{own}", self.lay.line_end))
            }
            None => Default::default(),
        };
        for (at, kid) in kids.iter().enumerate() {
            if at > 0 {
                out.push(',');
            }
            let lead = match (at, kid) {
                (0, _) => first.as_str(),
                (_, Kid::Kept(i, _)) if *i > 0 => leads[*i],
                _ => rest.as_str(),
            };
            out.push_str(lead);
            match kid {
                Kid::Kept(_, text) => out.push_str(text),
                Kid::New(key, v) => {
                    // On a line of its own it is spread over lines that
                    // start where that line does.
                    let indent = lead.rfind('\n').map(|i| &lead[i + 1..]);
                    if let Some(key) = key {
                        out.push_str(&serde_json::to_string(key).unwrap_or_default());
                        out.push_str(if indent.is_some() { ": " } else { ":" });
                    }
                    out.push_str(&self.fresh(v, indent)?);
                }
            }
        }
        out.push_str(&tail);
        out.push(close);
        Ok(())
    }
}

/// `text`, which reads as `before`, rewritten to read as `after`. What
/// is the same in both keeps every byte: numbers as they are written, the
/// layout, keys named twice. Only what `after` adds is written fresh.
pub fn splice(
    text: &str,
    before: &Value,
    after: &Value,
    lay: &Layout<'_>,
) -> Result<String, Refusal> {
    let mut scan = Scan { text, i: 0 };
    let root = scan.value(0).ok_or(Refusal::Mismatch)?;
    scan.space();
    if scan.i != text.len() {
        return Err(Refusal::Mismatch);
    }
    let writer = Writer {
        text,
        lay,
        lines: text.contains('\n'),
    };
    let mut out = String::with_capacity(text.len() + 1024);
    out.push_str(&text[..root.start]);
    writer.value(&mut out, &root, before, after)?;
    out.push_str(&text[root.end..]);
    // Nothing is handed out that does not say exactly what was meant.
    match serde_json::from_str::<Value>(&out) {
        Ok(read) if read == *after => Ok(out),
        _ => Err(Refusal::Mismatch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TWO: Layout<'static> = Layout {
        indent: "  ",
        line_end: "\n",
    };

    /// `text` changed by `change`, which works on the value it reads as.
    fn changed(text: &str, change: impl FnOnce(&mut Value)) -> Result<String, Refusal> {
        let before: Value = serde_json::from_str(text).unwrap();
        let mut after = before.clone();
        change(&mut after);
        splice(text, &before, &after, &TWO)
    }

    /// A file nobody would print this way: numbers in every spelling, a
    /// list on one line, mixed indentation, escapes, a key named twice in
    /// a part that is not touched, and no line end at the end.
    const ODD: &str = "{\n   \"big\": 123456789012345678901234567890,\n\t\"exp\": 1e3, \"neg\": -0, \"E\": 1E+2,\n  \"dec\": [1, 2.50,   0.1234567890123456789012345],\n  \"s\": \"caf\\u00e9 \\\"1e3\\\" C:\\\\x\",\n  \"twice\": { \"a\": 1, \"a\": 2 },\n  \"hooks\": {\n    \"Stop\": [ { \"command\": \"say done\", \"timeout\": 1.50 } ]\n  }\n}";

    #[test]
    fn nothing_changed_is_the_same_text() {
        for text in [ODD, "{}", " [ 1 ,2 ] \r\n", "{\"a\":{}}", "7", "\"x\""] {
            assert_eq!(changed(text, |_| {}).as_deref(), Ok(text), "{text}");
        }
    }

    #[test]
    fn a_key_added_and_taken_out_again_leaves_every_byte() {
        let with = changed(ODD, |v| {
            v["added"] = json!({ "list": [1, 2], "on": true });
        })
        .unwrap();
        // Everything that was there still is, exactly as written.
        assert!(with.starts_with(&ODD[..ODD.len() - 2]), "{with}");
        assert!(with.ends_with(
            ",\n  \"added\": {\n    \"list\": [\n      1,\n      2\n    ],\n    \"on\": true\n  }\n}"
        ));
        let back = changed(&with, |v| {
            v.as_object_mut().unwrap().shift_remove("added");
        });
        assert_eq!(back.as_deref(), Ok(ODD));
    }

    #[test]
    fn a_list_gains_and_loses_an_item_around_what_was_there() {
        let ours = json!({ "command": "Aevaleron.exe --hook", "timeout": 10 });
        let with = changed(ODD, |v| {
            v["hooks"]["Stop"]
                .as_array_mut()
                .unwrap()
                .push(ours.clone());
            v["hooks"]["Start"] = json!([ours]);
        })
        .unwrap();
        // The person's own item, with its 1.50, is untouched; ours follows
        // it on the same line, as that list is laid out, and the new list
        // has lines of its own.
        assert!(
            with.contains(
                "\"Stop\": [ { \"command\": \"say done\", \"timeout\": 1.50 },{\"command\":\"Aevaleron.exe --hook\",\"timeout\":10} ]"
            ),
            "{with}"
        );
        assert!(
            with.ends_with(
                ",\n    \"Start\": [\n      {\n        \"command\": \"Aevaleron.exe --hook\",\n        \"timeout\": 10\n      }\n    ]\n  }\n}"
            ),
            "{with}"
        );
        let back = changed(&with, |v| {
            let hooks = v["hooks"].as_object_mut().unwrap();
            hooks.shift_remove("Start");
            hooks["Stop"].as_array_mut().unwrap().pop();
        });
        assert_eq!(back.as_deref(), Ok(ODD));
        // The first item goes: the one left stands where the first stood.
        let two = "[\n  {\"a\": 1.0},\n  {\"b\": 2e0}\n]\n";
        let one = changed(two, |v| {
            v.as_array_mut().unwrap().remove(0);
        });
        assert_eq!(one.as_deref(), Ok("[\n  {\"b\": 2e0}\n]\n"));
        // The last one goes: the brackets close up.
        let none = changed("{ \"l\": [ 1e0 ] }", |v| {
            v["l"].as_array_mut().unwrap().clear();
        });
        assert_eq!(none.as_deref(), Ok("{ \"l\": [] }"));
    }

    #[test]
    fn an_item_changed_inside_keeps_the_rest_of_itself() {
        let text = "{\n  \"Stop\": [\n    { \"matcher\": \"*\", \"n\": 1e2, \"hooks\": [ {\"command\": \"mine\", \"t\": 2.0}, {\"command\": \"ours\"} ] }\n  ]\n}\n";
        let out = changed(text, |v| {
            v["Stop"][0]["hooks"].as_array_mut().unwrap().pop();
        });
        assert_eq!(
            out.as_deref(),
            Ok("{\n  \"Stop\": [\n    { \"matcher\": \"*\", \"n\": 1e2, \"hooks\": [ {\"command\": \"mine\", \"t\": 2.0} ] }\n  ]\n}\n")
        );
        // A plain value replaced in place.
        let out = changed("{ \"a\": 1e3, \"b\": \"x\" }", |v| v["b"] = json!("y"));
        assert_eq!(out.as_deref(), Ok("{ \"a\": 1e3, \"b\": \"y\" }"));
    }

    #[test]
    fn an_empty_place_is_filled_the_way_the_file_is_laid_out() {
        // Lines: one level in from where it opens, in the file's own
        // indentation and line ends.
        let tabs = Layout {
            indent: "\t",
            line_end: "\r\n",
        };
        let text = "{\r\n\t\"hooks\": {}\r\n}\r\n";
        let before: Value = serde_json::from_str(text).unwrap();
        let after = json!({ "hooks": { "Stop": [1] } });
        assert_eq!(
            splice(text, &before, &after, &tabs).as_deref(),
            Ok("{\r\n\t\"hooks\": {\r\n\t\t\"Stop\": [\r\n\t\t\t1\r\n\t\t]\r\n\t}\r\n}\r\n")
        );
        // One line stays one line.
        let out = changed("{\"model\":\"opus\"}", |v| v["hooks"] = json!({ "a": [1] }));
        assert_eq!(
            out.as_deref(),
            Ok("{\"model\":\"opus\",\"hooks\":{\"a\":[1]}}")
        );
        let out = changed("{}", |v| v["a"] = json!(1));
        assert_eq!(out.as_deref(), Ok("{\"a\":1}"));
    }

    #[test]
    fn what_cannot_be_kept_exactly_is_refused() {
        // A key named twice whose value would have to change.
        let twice = "{ \"hooks\": {}, \"hooks\": { \"a\": [] } }";
        let out = changed(twice, |v| v["hooks"] = json!({ "b": 1 }));
        assert_eq!(out, Err(Refusal::Twice("hooks".into())));
        // Named twice and left alone: kept, both of them.
        let out = changed(twice, |v| v["model"] = json!("opus"));
        assert_eq!(
            out.as_deref(),
            Ok("{ \"hooks\": {}, \"hooks\": { \"a\": [] }, \"model\":\"opus\" }")
        );
        // A number that would have to be printed again.
        let out = changed("[1]", |v| v.as_array_mut().unwrap().push(json!(2.5)));
        assert_eq!(out, Err(Refusal::Number("2.5".into())));
        // A text that is not what it was said to be.
        let lie = splice("[1, 2]", &json!([1]), &json!([1, 3]), &TWO);
        assert_eq!(lie, Err(Refusal::Mismatch));
        for broken in ["{ \"a\": 1 } x", "{ \"a\" 1 }", "", "{"] {
            assert_eq!(
                splice(broken, &json!({}), &json!({ "b": 1 }), &TWO),
                Err(Refusal::Mismatch),
                "{broken}"
            );
        }
    }
}
