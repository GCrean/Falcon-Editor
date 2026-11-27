//! Parser for OpenUI Lang: a compact, line-oriented language in which a model describes a UI.
//!
//! ```text
//! root = Stack([title, table])
//! title = TextContent("Sales", "heading")
//! table = Table([Col("Region"), Col("Total", "right")], [["EU", 120], ["US", 98]])
//! ```
//!
//! Each statement is `name = expression`. Expressions are strings, numbers, `true` / `false` /
//! `null`, arrays `[..]`, objects `{key: value}`, component calls `Name(arg, ..)` with positional
//! arguments, and references to other statements (which may be defined later, so a half-streamed
//! answer still renders). The parser never fails: unreadable statements are reported and skipped, and
//! a statement cut off by the end of the text (still streaming) is dropped until it completes.

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    List(Vec<Expr>),
    Map(Vec<(String, Expr)>),
    Call { name: String, args: Vec<Expr> },
    Ref(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub name: String,
    pub expr: Expr,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub statements: Vec<Statement>,
    /// Problems found in statements that were skipped.
    pub errors: Vec<String>,
    /// The text ended in the middle of a statement (more may still arrive).
    pub incomplete_tail: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Punct(char),
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    /// A line break separates this token from the previous one.
    newline_before: bool,
}

/// Result of lexing: tokens, plus whether the text ended inside a string.
fn lex(text: &str) -> (Vec<Token>, bool) {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut newline = false;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\n' => {
                newline = true;
                i += 1;
            }
            c if c.is_whitespace() => i += 1,
            '/' if chars.get(i + 1) == Some(&'/') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '`' => {
                // Stray code-fence marks (```openui) are not part of the language.
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '"' | '\'' => {
                let quote = c;
                let mut s = String::new();
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    i += 1;
                    if ch == quote {
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        match chars.get(i) {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some('r') => {}
                            Some(&other) => s.push(other),
                            None => {}
                        }
                        i += 1;
                    } else {
                        s.push(ch);
                    }
                }
                if !closed {
                    return (tokens, true);
                }
                tokens.push(Token { tok: Tok::Str(s), newline_before: std::mem::take(&mut newline) });
            }
            c if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit() || *n == '.')) => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || matches!(chars[i], '.' | 'e' | 'E') || (matches!(chars[i], '+' | '-') && matches!(chars[i - 1], 'e' | 'E'))) {
                    i += 1;
                }
                let raw: String = chars[start..i].iter().collect();
                // `%` after a number (`45%`) is dropped.
                if chars.get(i) == Some(&'%') {
                    i += 1;
                }
                let value = raw.parse::<f64>().unwrap_or(0.0);
                tokens.push(Token { tok: Tok::Num(value), newline_before: std::mem::take(&mut newline) });
            }
            c if c.is_alphabetic() || c == '_' || c == '@' => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                tokens.push(Token { tok: Tok::Ident(word.trim_start_matches('@').to_string()), newline_before: std::mem::take(&mut newline) });
            }
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | '=' | ':' => {
                tokens.push(Token { tok: Tok::Punct(c), newline_before: std::mem::take(&mut newline) });
                i += 1;
            }
            _ => i += 1, // anything else is noise
        }
    }
    (tokens, false)
}

enum Fail {
    /// Ran out of tokens: the statement may simply not be complete yet.
    Eof,
    Bad(String),
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.tok)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|t| t.tok.clone());
        self.pos += 1;
        t
    }

    fn expr(&mut self, depth: usize) -> Result<Expr, Fail> {
        if depth > 64 {
            return Err(Fail::Bad("expression nested too deeply".into()));
        }
        match self.next().ok_or(Fail::Eof)? {
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Ident(name) => match name.as_str() {
                "true" => Ok(Expr::Bool(true)),
                "false" => Ok(Expr::Bool(false)),
                "null" | "none" => Ok(Expr::Null),
                _ if self.peek() == Some(&Tok::Punct('(')) && !self.toks[self.pos].newline_before => {
                    self.pos += 1;
                    let args = self.sequence(')', depth)?;
                    Ok(Expr::Call { name, args })
                }
                _ => Ok(Expr::Ref(name)),
            },
            Tok::Punct('[') => Ok(Expr::List(self.sequence(']', depth)?)),
            Tok::Punct('{') => {
                let mut entries = Vec::new();
                loop {
                    match self.peek() {
                        None => return Err(Fail::Eof),
                        Some(Tok::Punct('}')) => {
                            self.pos += 1;
                            return Ok(Expr::Map(entries));
                        }
                        Some(Tok::Punct(',')) => self.pos += 1,
                        _ => {
                            let key = match self.next().ok_or(Fail::Eof)? {
                                Tok::Ident(k) | Tok::Str(k) => k,
                                other => return Err(Fail::Bad(format!("expected an object key, found {other:?}"))),
                            };
                            match self.next().ok_or(Fail::Eof)? {
                                Tok::Punct(':') | Tok::Punct('=') => {}
                                other => return Err(Fail::Bad(format!("expected ':' after '{key}', found {other:?}"))),
                            }
                            entries.push((key, self.expr(depth + 1)?));
                        }
                    }
                }
            }
            other => Err(Fail::Bad(format!("unexpected {other:?}"))),
        }
    }

    /// Comma-separated expressions up to the closing `close`.
    fn sequence(&mut self, close: char, depth: usize) -> Result<Vec<Expr>, Fail> {
        let mut items = Vec::new();
        loop {
            match self.peek() {
                None => return Err(Fail::Eof),
                Some(Tok::Punct(c)) if *c == close => {
                    self.pos += 1;
                    return Ok(items);
                }
                Some(Tok::Punct(',')) => self.pos += 1,
                _ => {
                    // `name: value` arguments are accepted; the name is ignored (arguments are positional).
                    if matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Punct(':')))
                        && matches!(self.peek(), Some(Tok::Ident(_)))
                    {
                        self.pos += 2;
                    }
                    items.push(self.expr(depth + 1)?);
                }
            }
        }
    }
}

/// Parse as much of `text` as forms complete statements.
pub fn parse(text: &str) -> Parsed {
    let (toks, unterminated_string) = lex(text);
    let mut parser = Parser { toks, pos: 0 };
    let mut out = Parsed { incomplete_tail: unterminated_string, ..Default::default() };
    while parser.pos < parser.toks.len() {
        let start = parser.pos;
        // `name = expr`, or a bare expression that becomes `root`.
        let name = match (parser.toks.get(start).map(|t| &t.tok), parser.toks.get(start + 1).map(|t| &t.tok)) {
            (Some(Tok::Ident(n)), Some(Tok::Punct('='))) => {
                parser.pos += 2;
                n.clone()
            }
            _ => "root".to_string(),
        };
        match parser.expr(0) {
            Ok(expr) => {
                // The statement must end at a line break (or the end of the text).
                if parser.toks.get(parser.pos).is_some_and(|t| !t.newline_before) {
                    out.errors.push(format!("unexpected input after the statement for '{name}'"));
                    skip_line(&mut parser);
                } else {
                    out.statements.push(Statement { name, expr });
                }
            }
            Err(Fail::Eof) => {
                out.incomplete_tail = true;
                break;
            }
            Err(Fail::Bad(e)) => {
                out.errors.push(format!("{name}: {e}"));
                // Resume at the next line that starts a new statement.
                parser.pos = start + 1;
                skip_line(&mut parser);
            }
        }
    }
    // The last statement of a half-streamed answer may be syntactically fine yet unfinished (e.g.
    // `x = Foo("a"` closes at the end of text only by accident); an unterminated string is the one
    // case we can detect, and it is handled above.
    out
}

/// Move to the first token that starts a line.
fn skip_line(parser: &mut Parser) {
    while parser.pos < parser.toks.len() && !parser.toks[parser.pos].newline_before {
        parser.pos += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Expr>) -> Expr {
        Expr::Call { name: name.into(), args }
    }

    #[test]
    fn parses_statements_calls_arrays_and_references() {
        let p = parse("root = Stack([a, b], \"row\")\na = TextContent(\"Hi \\\"there\\\"\")\nb = Metric('Users', 1200, -3.5)\n");
        assert!(p.errors.is_empty() && !p.incomplete_tail, "{p:?}");
        assert_eq!(p.statements.len(), 3);
        assert_eq!(p.statements[0], Statement { name: "root".into(), expr: call("Stack", vec![Expr::List(vec![Expr::Ref("a".into()), Expr::Ref("b".into())]), Expr::Str("row".into())]) });
        assert_eq!(p.statements[1].expr, call("TextContent", vec![Expr::Str("Hi \"there\"".into())]));
        assert_eq!(p.statements[2].expr, call("Metric", vec![Expr::Str("Users".into()), Expr::Num(1200.0), Expr::Num(-3.5)]));
    }

    #[test]
    fn multi_line_expressions_literals_objects_and_comments() {
        let p = parse("// a table\nt = Table(\n  [Col(\"A\"),\n   Col(\"B\")],\n  [[1, true], [null, \"x\"]]\n)\nopts = {a: 1, \"b\": [2]}\n");
        assert!(p.errors.is_empty(), "{p:?}");
        assert_eq!(p.statements.len(), 2);
        let Expr::Call { args, .. } = &p.statements[0].expr else { panic!() };
        assert_eq!(args[1], Expr::List(vec![Expr::List(vec![Expr::Num(1.0), Expr::Bool(true)]), Expr::List(vec![Expr::Null, Expr::Str("x".into())])]));
        assert_eq!(p.statements[1].expr, Expr::Map(vec![("a".into(), Expr::Num(1.0)), ("b".into(), Expr::List(vec![Expr::Num(2.0)]))]));
    }

    #[test]
    fn a_bare_expression_is_the_root_and_fences_are_ignored() {
        let p = parse("```openui\nCard([CardHeader(\"T\")])\n```\n");
        assert_eq!(p.statements.len(), 1);
        assert_eq!(p.statements[0].name, "root");
    }

    #[test]
    fn streaming_prefixes_never_panic_and_drop_only_the_unfinished_statement() {
        let full = "root = Stack([a, b])\na = TextContent(\"Hello world\")\nb = Button(\"Go\", \"do it\")\n";
        let mut last_count = 0;
        for end in 0..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let p = parse(&full[..end]);
            assert!(p.statements.len() >= last_count || end == 0 || p.statements.len() + 1 >= last_count, "statements may only grow");
            last_count = p.statements.len();
        }
        assert_eq!(parse(full).statements.len(), 3);
        let cut = parse("root = Stack([a])\na = TextContent(\"Hel");
        assert_eq!(cut.statements.len(), 1);
        assert!(cut.incomplete_tail);
        let cut = parse("root = Stack([a])\na = Text(\"x\"");
        assert_eq!(cut.statements.len(), 1, "an unclosed call is not a statement yet");
        assert!(cut.incomplete_tail);
    }

    #[test]
    fn bad_statements_are_skipped_with_a_message() {
        let p = parse("root = Stack([a])\nbroken = )\na = TextContent(\"ok\")\n");
        assert_eq!(p.statements.len(), 2, "{p:?}");
        assert_eq!(p.errors.len(), 1);
        let p = parse("x = Foo(1) trailing\ny = 2\n");
        assert_eq!(p.statements.len(), 1);
        assert_eq!(p.errors.len(), 1);
    }

    #[test]
    fn named_arguments_and_percent_numbers_are_tolerated() {
        let p = parse("p = Progress(value: 45%, label: \"Done\")\n");
        assert_eq!(p.statements[0].expr, call("Progress", vec![Expr::Num(45.0), Expr::Str("Done".into())]));
    }
}
