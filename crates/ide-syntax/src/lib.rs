//! TextMate-style syntax highlighting on top of `syntect`, with grammars and themes loaded from
//! external folders. GPUI-independent so it can be unit-tested.
//!
//! Supported on disk: `.sublime-syntax` grammars and `.tmTheme` themes. syntect 5 cannot load
//! legacy `.tmLanguage` grammars; those are reported in [`GrammarSet::issues`] instead of ignored.
mod document;
mod print;
mod semantic;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxDefinition, SyntaxReference, SyntaxSet, SyntaxSetBuilder};

pub use document::{DocumentHighlights, Span};
pub use print::highlighted_html;
pub use semantic::{token_style, TokenStyle};

pub const DEFAULT_THEME: &str = "base16-ocean.dark";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrammarInfo {
    pub name: String,
    pub file_types: Vec<String>,
    /// `None` for grammars bundled with the IDE.
    pub source: Option<PathBuf>,
}

pub struct GrammarSet {
    pub syntaxes: SyntaxSet,
    pub themes: BTreeMap<String, Theme>,
    pub info: Vec<GrammarInfo>,
    /// Per-file load problems (bad YAML, unsupported formats, unreadable folders).
    pub issues: Vec<String>,
    /// Folders that were searched, in priority order (later folders override earlier ones).
    pub dirs: Vec<PathBuf>,
}

/// Folders searched for grammars: the configured/default config folder, then `grammars/` next
/// to the executable (useful for portable installs).
pub fn grammar_dirs(primary: PathBuf) -> Vec<PathBuf> {
    ide_core::settings::resource_dirs("grammars", primary)
}

/// Create the folder (and a short README) when missing. Failures are returned, not fatal.
pub fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(
        dir.join("README.txt"),
        "Syntax highlighting grammars live here; none are built into the program.\n\
         \n\
         *.sublime-syntax  syntax definitions (a later folder or file wins for the same extension)\n\
         *.tmTheme         color themes, selectable in Settings\n\
         \n\
         Legacy *.tmLanguage files are not supported by the highlighting engine; convert them to\n\
         .sublime-syntax first (e.g. with Sublime Text).\n",
    )
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, issues: &mut Vec<String>, depth: usize) {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            issues.push(format!("{}: {e}", dir.display()));
            return;
        }
    };
    let mut entries: Vec<_> = read.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if depth < 6 {
                collect_files(&path, out, issues, depth + 1);
            }
        } else {
            out.push(path);
        }
    }
}

impl GrammarSet {
    /// No grammars at all (only the themes). This is what you get with empty grammar folders:
    /// no grammar is built into the program.
    pub fn empty() -> Self {
        Self::load(&[])
    }

    /// Load every grammar and theme found in `dirs`; later folders override earlier ones. No grammar
    /// is built in. Never fails: problems are recorded in `issues` and the offending file is skipped.
    pub fn load(dirs: &[PathBuf]) -> Self {
        let mut builder = SyntaxSetBuilder::new();
        let mut themes: BTreeMap<String, Theme> = ThemeSet::load_defaults().themes.into_iter().collect();
        let mut issues = Vec::new();
        let mut external: HashMap<String, PathBuf> = HashMap::new();

        for dir in dirs {
            let mut files = Vec::new();
            collect_files(dir, &mut files, &mut issues, 0);
            for path in files {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                match ext.as_str() {
                    "sublime-syntax" => {
                        let stem = path.file_stem().and_then(|s| s.to_str()).map(str::to_string);
                        match std::fs::read_to_string(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|text| SyntaxDefinition::load_from_str(&text, true, stem.as_deref()).map_err(|e| e.to_string()))
                        {
                            Ok(def) => {
                                external.insert(def.name.clone(), path.clone());
                                builder.add(def);
                            }
                            Err(e) => issues.push(format!("{}: {e}", path.display())),
                        }
                    }
                    "tmtheme" => match ThemeSet::get_theme(&path) {
                        Ok(theme) => {
                            let name = theme
                                .name
                                .clone()
                                .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(str::to_string))
                                .unwrap_or_else(|| "Unnamed".into());
                            themes.insert(name, theme);
                        }
                        Err(e) => issues.push(format!("{}: {e}", path.display())),
                    },
                    "tmlanguage" => issues.push(format!(
                        "{}: .tmLanguage is not supported; convert it to .sublime-syntax",
                        path.display()
                    )),
                    _ => {}
                }
            }
        }

        let syntaxes = builder.build();
        let info = syntaxes
            .syntaxes()
            .iter()
            .map(|s| GrammarInfo {
                name: s.name.clone(),
                file_types: s.file_extensions.clone(),
                source: external.get(&s.name).cloned(),
            })
            .collect();
        GrammarSet { syntaxes, themes, info, issues, dirs: dirs.to_vec() }
    }

    pub fn external_count(&self) -> usize {
        self.info.iter().filter(|i| i.source.is_some()).count()
    }

    pub fn theme(&self, name: &str) -> Option<&Theme> {
        self.themes.get(name).or_else(|| self.themes.get(DEFAULT_THEME)).or_else(|| self.themes.values().next())
    }

    /// Index into `syntaxes.syntaxes()` for a file. External grammars (added last) win over
    /// bundled ones; falls back to a first-line match (shebangs, `<?xml`, ...).
    pub fn syntax_index(&self, path: Option<&Path>, first_line: &str) -> Option<usize> {
        let all = self.syntaxes.syntaxes();
        if let Some(path) = path {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ext = path.extension().and_then(|n| n.to_str()).unwrap_or("");
            for key in [ext, file_name] {
                if key.is_empty() {
                    continue;
                }
                if let Some(ix) = all
                    .iter()
                    .rposition(|s| s.file_extensions.iter().any(|e| e.eq_ignore_ascii_case(key)))
                {
                    return Some(ix);
                }
            }
        }
        let by_line = self.syntaxes.find_syntax_by_first_line(first_line)?;
        all.iter().position(|s| std::ptr::eq(s, by_line))
    }

    pub fn syntax(&self, index: usize) -> Option<&SyntaxReference> {
        self.syntaxes.syntaxes().get(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const TOY: &str = "%YAML 1.2\n---\nname: Toy\nfile_extensions: [toy]\nscope: source.toy\ncontexts:\n  main:\n    - match: '\\bfoo\\b'\n      scope: keyword.control.toy\n";

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ide-syntax-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The TOML grammar file that ships next to the program (read here only by the tests).
    const TOML_GRAMMAR_FILE: &str = include_str!("../../../grammars/TOML.sublime-syntax");

    /// A grammar set loaded from a folder that contains only the shipped TOML grammar file.
    fn toml_set() -> GrammarSet {
        let dir = temp("toml-folder");
        std::fs::write(dir.join("TOML.sublime-syntax"), TOML_GRAMMAR_FILE).unwrap();
        GrammarSet::load(&[dir])
    }

    #[test]
    fn loads_external_grammar_and_reports_problems() {
        let dir = temp("load");
        std::fs::write(dir.join("toy.sublime-syntax"), TOY).unwrap();
        std::fs::write(dir.join("broken.sublime-syntax"), "name: [unclosed").unwrap();
        std::fs::write(dir.join("old.tmLanguage"), "<plist/>").unwrap();

        let set = GrammarSet::load(&[dir.clone()]);
        assert_eq!(set.external_count(), 1);
        assert_eq!(set.issues.len(), 2, "{:?}", set.issues);
        let ix = set.syntax_index(Some(Path::new("a.toy")), "").unwrap();
        assert_eq!(set.syntax(ix).unwrap().name, "Toy");
        assert!(set.syntax_index(Some(Path::new("main.rs")), "").is_none(), "no Rust grammar is built in");
        assert!(set.syntax_index(Some(Path::new("x.unknownext")), "").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Feeds lines to the real parser, carrying both parser state and scope stack across lines
    /// (needed for multi-line strings and arrays).
    struct Tok<'a> {
        set: &'a GrammarSet,
        state: syntect::parsing::ParseState,
        stack: syntect::parsing::ScopeStack,
    }

    impl<'a> Tok<'a> {
        fn new(set: &'a GrammarSet, syntax: &SyntaxReference) -> Self {
            Self { set, state: syntect::parsing::ParseState::new(syntax), stack: syntect::parsing::ScopeStack::new() }
        }

        /// Scope names (innermost last) in effect from each token start of `line`.
        fn line(&mut self, line: &str) -> Vec<(usize, String)> {
            let text = format!("{line}\n");
            let ops = self.state.parse_line(&text, &self.set.syntaxes).expect("parses");
            let mut out = Vec::new();
            let mut last = 0;
            for (pos, op) in ops {
                if pos > last {
                    out.push((last, self.stack.to_string()));
                }
                self.stack.apply(&op).expect("valid scope ops");
                last = pos;
            }
            out.push((last, self.stack.to_string()));
            out
        }
    }

    fn has(scopes: &[(usize, String)], needle: &str) -> bool {
        scopes.iter().any(|(_, s)| s.contains(needle))
    }

    #[test]
    fn nothing_is_built_in_and_grammars_come_from_the_folder_only() {
        let none = GrammarSet::empty();
        assert!(none.info.is_empty(), "no grammar without a folder: {:?}", none.info);
        assert!(none.issues.is_empty());
        for file in ["Cargo.toml", "main.rs", "a.py", "x.go", "index.js"] {
            assert!(none.syntax_index(Some(Path::new(file)), "").is_none(), "{file} must not be highlighted without a grammar file");
        }
        assert!(none.syntax_index(None, "#!/usr/bin/env python").is_none(), "no first-line grammars either");

        let set = toml_set();
        assert!(set.issues.is_empty(), "the shipped grammar file must load cleanly: {:?}", set.issues);
        assert_eq!(set.info.len(), 1, "only the file in the folder: {:?}", set.info);
        for file in ["Cargo.toml", "pyproject.toml", "a/b/settings.TOML", "Cargo.lock"] {
            let ix = set.syntax_index(Some(Path::new(file)), "").unwrap_or_else(|| panic!("no syntax for {file}"));
            assert_eq!(set.syntax(ix).unwrap().name, "TOML", "{file}");
        }
        assert!(set.syntax_index(Some(Path::new("main.rs")), "").is_none());
        let info = &set.info[0];
        assert!(info.source.as_ref().is_some_and(|p| p.ends_with("TOML.sublime-syntax")), "{:?}", info.source);
        assert!(info.file_types.iter().any(|e| e == "toml"));
    }

    #[test]
    fn toml_grammar_scopes_every_construct() {
        let set = toml_set();
        let syntax = set.syntax(set.syntax_index(Some(Path::new("x.toml")), "").unwrap()).unwrap();
        let mut tok = Tok::new(&set, syntax);

        let s = tok.line("# a comment");
        assert!(has(&s, "comment.line.number-sign.toml"));

        let s = tok.line("[package]");
        assert!(has(&s, "meta.table.toml") && has(&s, "entity.name.section.toml"), "{s:?}");
        let s = tok.line("[[bin]]");
        assert!(has(&s, "meta.table.array.toml") && has(&s, "entity.name.section.toml"), "{s:?}");
        let s = tok.line("[dependencies.\"quoted key\"]");
        assert!(has(&s, "entity.name.section.toml") && has(&s, "string.quoted.double.toml"), "{s:?}");

        let s = tok.line("name = \"demo\" # trailing");
        assert!(has(&s, "variable.other.key.toml") && has(&s, "keyword.operator.assignment.toml"), "{s:?}");
        assert!(has(&s, "string.quoted.double.toml") && has(&s, "comment.line.number-sign.toml"), "{s:?}");
        let s = tok.line("a.b.\"c d\" = 'literal'");
        assert!(has(&s, "punctuation.separator.key.toml") && has(&s, "string.quoted.single.toml"), "{s:?}");

        let s = tok.line("esc = \"tab\\t \\u00e9 bad\\q\"");
        assert!(has(&s, "constant.character.escape.toml") && has(&s, "invalid.illegal.escape.toml"), "{s:?}");

        let s = tok.line("n = 42");
        assert!(has(&s, "constant.numeric.toml"), "{s:?}");
        for line in ["f = -3.14e+10", "h = 0xDEAD_beef", "o = 0o755", "b = 0b1010", "i = +inf", "big = 1_000_000"] {
            let s = tok.line(line);
            assert!(has(&s, "constant.numeric.toml"), "{line}: {s:?}");
        }
        let s = tok.line("ok = true");
        assert!(has(&s, "constant.language.boolean.toml"), "{s:?}");
        for line in ["d = 1979-05-27", "dt = 1979-05-27T07:32:00Z", "odt = 1979-05-27 07:32:00-08:00", "t = 07:32:00.5"] {
            let s = tok.line(line);
            assert!(has(&s, "constant.other.datetime.toml"), "{line}: {s:?}");
        }
        let s = tok.line("n = 1979");
        assert!(has(&s, "constant.numeric.toml") && !has(&s, "datetime"), "a bare integer is not a date: {s:?}");
    }

    #[test]
    fn toml_multiline_constructs_keep_their_scope_across_lines() {
        let set = toml_set();
        let syntax = set.syntax(set.syntax_index(Some(Path::new("x.toml")), "").unwrap()).unwrap();
        let mut tok = Tok::new(&set, syntax);

        // Multi-line basic string: the middle line is still inside the string.
        tok.line("text = \"\"\"first");
        let middle = tok.line("# not a comment, still the string");
        assert!(has(&middle, "string.quoted.triple.double.toml") && !has(&middle, "comment"), "{middle:?}");
        let end = tok.line("last\"\"\"");
        assert!(has(&end, "punctuation.definition.string.end.toml"), "{end:?}");
        let after = tok.line("after = 1");
        assert!(has(&after, "variable.other.key.toml") && !has(&after, "string.quoted"), "back to normal: {after:?}");

        // Multi-line literal string.
        tok.line("lit = '''");
        let body = tok.line("C:\\raw\\path \"quotes\"");
        assert!(has(&body, "string.quoted.triple.single.toml") && !has(&body, "escape"), "{body:?}");
        tok.line("'''");

        // Arrays spanning lines, with comments and nested values.
        tok.line("deps = [");
        let item = tok.line("  \"serde\", 1, true, # why");
        assert!(has(&item, "meta.array.toml") && has(&item, "string.quoted.double.toml"), "{item:?}");
        assert!(has(&item, "constant.numeric.toml") && has(&item, "constant.language.boolean.toml"), "{item:?}");
        assert!(has(&item, "comment.line.number-sign.toml"), "{item:?}");
        let nested = tok.line("  [1, 2], { x = 1 },");
        assert!(has(&nested, "meta.table.inline.toml") && has(&nested, "variable.other.key.toml"), "{nested:?}");
        tok.line("]");
        let after = tok.line("next = \"x\"");
        assert!(has(&after, "variable.other.key.toml"), "the array closed: {after:?}");

        // Inline tables with dotted keys, strings and nested arrays.
        let s = tok.line("point = { x = 1, y.z = \"two\", list = [1, 2] }");
        assert!(has(&s, "meta.table.inline.toml") && has(&s, "punctuation.separator.table.inline.toml"), "{s:?}");
        assert!(has(&s, "meta.array.toml") && has(&s, "string.quoted.double.toml"), "{s:?}");
        let after = tok.line("tail = false");
        assert!(has(&after, "constant.language.boolean.toml"), "the inline table closed: {after:?}");
    }

    #[test]
    fn toml_highlights_with_distinct_colors_end_to_end() {
        let set = toml_set();
        let ix = set.syntax_index(Some(Path::new("Cargo.toml")), "").unwrap();
        let lines = ["[package]", "name = \"demo\"", "version = \"0.1.0\"", "edition = 2021", "publish = false # no"];
        let text = |i: usize| lines[i].to_string();
        let mut doc = DocumentHighlights::new(&set, ix, "base16-ocean.dark");
        assert!(doc.extend_to(&set, 0, lines.len(), &text, Duration::from_secs(5)));
        let spans = doc.spans(&set, 0, lines.len(), lines.len(), &text);
        for (i, line) in lines.iter().enumerate() {
            let s = spans[i].as_ref().unwrap_or_else(|| panic!("line {i} highlighted"));
            assert_eq!(s.iter().map(|x| x.range.len()).sum::<usize>(), line.len(), "spans cover line {i}");
        }
        let colors = |i: usize| spans[i].as_ref().unwrap().iter().map(|s| s.color).collect::<std::collections::HashSet<_>>();
        assert!(colors(1).len() >= 3, "key, operator and string differ: {:?}", colors(1));
        assert!(colors(4).len() >= 4, "key, operator, boolean and comment differ: {:?}", colors(4));
    }

    #[test]
    fn a_later_folder_overrides_an_earlier_grammar_for_the_same_extension() {
        let dir = temp("toml-override");
        let custom = "%YAML 1.2\n---\nname: My TOML\nfile_extensions: [toml]\nscope: source.mytoml\ncontexts:\n  main:\n    - match: 'x'\n      scope: keyword.mine\n";
        std::fs::write(dir.join("mytoml.sublime-syntax"), custom).unwrap();
        let shipped = temp("toml-folder");
        std::fs::write(shipped.join("TOML.sublime-syntax"), TOML_GRAMMAR_FILE).unwrap();
        // The folder next to the program is searched first, the user's folder last.
        let set = GrammarSet::load(&[shipped, dir.clone()]);
        let ix = set.syntax_index(Some(Path::new("a.toml")), "").unwrap();
        assert_eq!(set.syntax(ix).unwrap().name, "My TOML", "later folders win");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn external_theme_is_listed() {
        let dir = temp("theme");
        let theme = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>name</key><string>Mine</string><key>settings</key><array><dict><key>settings</key><dict><key>foreground</key><string>#FFFFFF</string></dict></dict></array></dict></plist>";
        std::fs::write(dir.join("mine.tmTheme"), theme).unwrap();
        let set = GrammarSet::load(&[dir.clone()]);
        assert!(set.themes.contains_key("Mine"), "{:?} {:?}", set.themes.keys().collect::<Vec<_>>(), set.issues);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn highlights_incrementally_and_invalidates() {
        let set = toml_set();
        let ix = set.syntax_index(Some(Path::new("a.toml")), "").unwrap();
        let lines: Vec<String> = (0..200).map(|i| format!("key{i} = \"value\" # note {i}")).collect();
        let text = |i: usize| lines[i].clone();

        let mut doc = DocumentHighlights::new(&set, ix, "base16-ocean.dark");
        assert!(doc.extend_to(&set, 150, lines.len(), &text, Duration::from_secs(5)));
        let spans = doc.spans(&set, 100, 102, lines.len(), &text);
        assert_eq!(spans.len(), 2);
        let first = spans[0].as_ref().unwrap();
        assert!(first.len() > 3, "expected several tokens, got {first:?}");
        assert_eq!(first.iter().map(|s| s.range.len()).sum::<usize>(), lines[100].len());

        doc.invalidate_from(40);
        assert!(doc.covered_lines() <= 64);
        assert!(doc.spans(&set, 150, 151, lines.len(), &text)[0].is_none());
    }
}
