//! Turns parsed statements into a tree of components, resolving references between statements.
use std::collections::{HashMap, HashSet};

use crate::lang::{Expr, Parsed};
use crate::spec;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
    Node(Node),
    /// A reference to a statement that has not arrived yet (or that loops back on itself).
    Pending(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Component name as written.
    pub component: String,
    pub args: Vec<Value>,
    /// Stable position in the tree (`root.0.2`), used as the key for interactive state.
    pub id: String,
    /// The component exists in the library.
    pub known: bool,
}

impl Node {
    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.args.get(i).filter(|v| !matches!(v, Value::Null))
    }

    pub fn str(&self, i: usize) -> Option<String> {
        self.arg(i).and_then(Value::as_text)
    }

    pub fn num(&self, i: usize) -> Option<f64> {
        match self.arg(i)? {
            Value::Num(n) => Some(*n),
            Value::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn bool(&self, i: usize) -> Option<bool> {
        match self.arg(i)? {
            Value::Bool(b) => Some(*b),
            Value::Str(s) => Some(matches!(s.to_ascii_lowercase().as_str(), "true" | "yes" | "on")),
            _ => None,
        }
    }

    /// The argument as a list: a single non-list value counts as a list of one.
    pub fn list(&self, i: usize) -> Vec<&Value> {
        match self.arg(i) {
            Some(Value::List(items)) => items.iter().collect(),
            Some(other) => vec![other],
            None => Vec::new(),
        }
    }

    /// Strings of a list argument (numbers are shown as text).
    pub fn strings(&self, i: usize) -> Vec<String> {
        self.list(i).into_iter().filter_map(Value::as_text).collect()
    }

    /// Numbers of a list argument.
    pub fn numbers(&self, i: usize) -> Vec<f64> {
        self.list(i)
            .into_iter()
            .filter_map(|v| match v {
                Value::Num(n) => Some(*n),
                Value::Str(s) => s.trim().parse().ok(),
                _ => None,
            })
            .collect()
    }

    /// Child nodes of a list argument, skipping anything that is not a component.
    pub fn nodes(&self, i: usize) -> Vec<&Node> {
        self.list(i)
            .into_iter()
            .filter_map(|v| match v {
                Value::Node(n) => Some(n),
                _ => None,
            })
            .collect()
    }
}

impl Value {
    /// Text for display: strings as they are, numbers and booleans formatted, nothing for the rest.
    pub fn as_text(&self) -> Option<String> {
        match self {
            Value::Str(s) => Some(s.clone()),
            Value::Num(n) => Some(format_number(*n)),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }
}

pub fn format_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{n}") }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    pub root: Option<Value>,
    /// References that could not be resolved (yet).
    pub pending: usize,
    /// Component names that are not in the library.
    pub unknown: Vec<String>,
}

const MAX_DEPTH: usize = 48;

struct Builder<'a> {
    defs: HashMap<&'a str, &'a Expr>,
    visiting: HashSet<String>,
    pending: usize,
    unknown: Vec<String>,
}

impl Builder<'_> {
    fn value(&mut self, expr: &Expr, id: &str, depth: usize) -> Value {
        if depth > MAX_DEPTH {
            self.pending += 1;
            return Value::Pending("too deep".into());
        }
        match expr {
            Expr::Str(s) => Value::Str(s.clone()),
            Expr::Num(n) => Value::Num(*n),
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Null => Value::Null,
            Expr::List(items) => Value::List(items.iter().enumerate().map(|(i, e)| self.value(e, &format!("{id}.{i}"), depth + 1)).collect()),
            Expr::Map(entries) => Value::Map(entries.iter().enumerate().map(|(i, (k, e))| (k.clone(), self.value(e, &format!("{id}.{i}"), depth + 1))).collect()),
            Expr::Call { name, args } => {
                let known = spec::lookup(name).is_some();
                if !known && !self.unknown.contains(name) {
                    self.unknown.push(name.clone());
                }
                Value::Node(Node {
                    component: name.clone(),
                    args: args.iter().enumerate().map(|(i, e)| self.value(e, &format!("{id}.{i}"), depth + 1)).collect(),
                    id: id.to_string(),
                    known,
                })
            }
            Expr::Ref(name) => match self.defs.get(name.as_str()).copied() {
                None => {
                    self.pending += 1;
                    Value::Pending(name.clone())
                }
                Some(_) if self.visiting.contains(name) => {
                    self.pending += 1;
                    Value::Pending(format!("{name} (loop)"))
                }
                Some(target) => {
                    self.visiting.insert(name.clone());
                    // The node's id follows the reference, so state survives re-ordering of statements.
                    let v = self.value(target, &format!("{id}~{name}"), depth + 1);
                    self.visiting.remove(name);
                    v
                }
            },
        }
    }
}

/// Resolve `root` (or the first statement when there is none) into a tree.
pub fn build(parsed: &Parsed) -> Tree {
    let mut defs = HashMap::new();
    for s in &parsed.statements {
        defs.entry(s.name.as_str()).or_insert(&s.expr);
    }
    let entry = if defs.contains_key("root") { Some("root") } else { parsed.statements.first().map(|s| s.name.as_str()) };
    let mut b = Builder { defs, visiting: HashSet::new(), pending: 0, unknown: Vec::new() };
    let root = entry.map(|name| {
        b.visiting.insert(name.to_string());
        let expr = b.defs[name];
        b.value(expr, "root", 0)
    });
    Tree { root, pending: b.pending, unknown: b.unknown }
}

/// Parse and build in one step.
pub fn parse_tree(text: &str) -> (Tree, Parsed) {
    let parsed = crate::lang::parse(text);
    (build(&parsed), parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(text: &str) -> Tree {
        parse_tree(text).0
    }

    #[test]
    fn references_are_expanded_into_nodes_with_stable_ids() {
        let t = tree("root = Stack([a, b])\na = TextContent(\"x\")\nb = Metric(\"M\", 3)\n");
        assert_eq!((t.pending, t.unknown.len()), (0, 0));
        let Some(Value::Node(root)) = t.root else { panic!() };
        assert_eq!(root.component, "Stack");
        let kids = root.nodes(0);
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].component, "TextContent");
        assert_eq!(kids[1].str(0).as_deref(), Some("M"));
        assert_eq!(kids[1].num(1), Some(3.0));
        assert_ne!(kids[0].id, kids[1].id);
    }

    #[test]
    fn unresolved_and_looping_references_become_pending() {
        let t = tree("root = Stack([later, a])\na = Stack([a])\n");
        assert!(t.pending >= 2, "{t:?}");
        let Some(Value::Node(root)) = t.root else { panic!() };
        assert!(matches!(&root.list(0)[0], Value::Pending(n) if n == "later"));
    }

    #[test]
    fn unknown_components_are_reported_but_kept() {
        let t = tree("root = Mystery(1, 2)\n");
        assert_eq!(t.unknown, ["Mystery"]);
        let Some(Value::Node(n)) = t.root else { panic!() };
        assert!(!n.known);
    }

    #[test]
    fn root_defaults_to_the_first_statement_and_accessors_coerce() {
        let t = tree("first = Progress(\"45\", \"Half\")\nsecond = Separator()\n");
        let Some(Value::Node(n)) = t.root else { panic!() };
        assert_eq!(n.component, "Progress");
        assert_eq!(n.num(0), Some(45.0));
        assert_eq!(n.str(1).as_deref(), Some("Half"));
        assert_eq!(n.str(5), None);
        assert_eq!(format_number(3.0), "3");
        assert_eq!(format_number(2.5), "2.5");
    }

    #[test]
    fn deep_chains_stop_at_the_depth_limit() {
        let mut text = String::from("root = a0\n");
        for i in 0..100 {
            text.push_str(&format!("a{i} = Stack([a{}])\n", i + 1));
        }
        let t = tree(&text);
        assert!(t.pending >= 1);
    }
}
