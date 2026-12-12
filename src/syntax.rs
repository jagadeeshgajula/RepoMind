use anyhow::{Context, Result};
use std::{collections::HashMap, path::Path};
use tree_sitter::{Node, Parser};

use crate::{Edge, FileFacts, Symbol};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Language {
    Rust,
    Go,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
}

impl Language {
    fn for_path(path: &str) -> Option<Self> {
        Some(match Path::new(path).extension()?.to_str()? {
            "rs" => Self::Rust,
            "go" => Self::Go,
            "py" | "pyi" => Self::Python,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            _ => return None,
        })
    }

    fn parser(self) -> Result<Parser> {
        let grammar = match self {
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::Go => tree_sitter_go::LANGUAGE,
            Self::Python => tree_sitter_python::LANGUAGE,
            Self::JavaScript => tree_sitter_javascript::LANGUAGE,
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar.into())?;
        Ok(parser)
    }
}

#[derive(Default)]
pub(crate) struct Parsers(HashMap<Language, Parser>);

impl Parsers {
    pub(crate) fn extract(&mut self, path: &str, text: &str) -> Result<FileFacts> {
        use std::collections::hash_map::Entry;
        let mut facts = FileFacts::default();
        let Some(language) = Language::for_path(path) else {
            return Ok(facts);
        };
        let parser = match self.0.entry(language) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(language.parser()?),
        };
        let tree = parser
            .parse(text, None)
            .context("Tree-sitter parse aborted")?;
        let mut cursor = tree.walk();
        loop {
            let node = cursor.node();
            if node.is_named() {
                collect_symbol(node, text, &mut facts);
                collect_dependencies(node, text, language, &mut facts);
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return Ok(facts);
                }
            }
        }
    }
}

fn collect_symbol(node: Node<'_>, text: &str, facts: &mut FileFacts) {
    let kind = match node.kind() {
        "function_item"
        | "function_signature_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "function_signature" => "function",
        "method_definition" | "method_signature" | "method_declaration" => "method",
        "struct_item" => "struct",
        "enum_item" | "enum_declaration" => "enum",
        "trait_item" | "interface_declaration" => "interface",
        "type_item" | "type_alias_declaration" | "type_spec" | "type_alias" => "type",
        "mod_item" | "internal_module" => "module",
        "const_item" | "static_item" => "constant",
        "class_definition" | "class_declaration" | "abstract_class_declaration" => "class",
        "macro_definition" => "macro",
        "variable_declarator"
            if node.child_by_field_name("value").is_some_and(|value| {
                matches!(value.kind(), "arrow_function" | "function_expression")
            }) =>
        {
            "function"
        }
        _ => return,
    };
    if let Some(name) =
        field(node, "name", text).filter(|name| !name.is_empty() && name.len() <= 256)
    {
        facts.symbols.push(Symbol {
            name: name.into(),
            kind: kind.into(),
            first_line: node.start_position().row + 1,
            last_line: node.end_position().row + usize::from(node.end_position().column != 0),
        });
    }
}

fn collect_dependencies(node: Node<'_>, text: &str, language: Language, facts: &mut FileFacts) {
    let mut add = |kind: &str, target: &str| {
        let target = target.trim();
        if !target.is_empty() && target.len() <= 512 && !target.contains(['\n', '\r']) {
            facts.dependencies.push(Edge {
                target: target.into(),
                kind: kind.into(),
                line: node.start_position().row + 1,
                resolved_path: None,
            });
        }
    };
    match (language, node.kind()) {
        (Language::Go, "import_spec") => {
            if let Some(target) = field(node, "path", text).and_then(|path| {
                string_literal(path).or_else(|| path.strip_prefix('\x60')?.strip_suffix('\x60'))
            }) {
                add("go_import", target);
            }
        }
        (Language::Rust, "use_declaration") => {
            if let Some(target) = field(node, "argument", text) {
                add("rust_use", target);
            }
        }
        (Language::Rust, "mod_item") if node.child_by_field_name("body").is_none() => {
            if let Some(target) = field(node, "name", text) {
                add("rust_mod", target);
            }
        }
        (Language::Python, "import_from_statement") => {
            if let Some(target) = field(node, "module_name", text) {
                if target.bytes().all(|byte| byte == b'.') {
                    for name in node.children_by_field_name("name", &mut node.walk()) {
                        let name = if name.kind() == "aliased_import" {
                            field(name, "name", text)
                        } else {
                            name.utf8_text(text.as_bytes()).ok()
                        };
                        if let Some(name) = name {
                            add("python_import", &format!("{target}{name}"));
                        }
                    }
                } else {
                    add("python_import", target);
                }
            }
        }
        (Language::Python, "import_statement") => {
            for name in node.children_by_field_name("name", &mut node.walk()) {
                let target = if name.kind() == "aliased_import" {
                    field(name, "name", text)
                } else {
                    name.utf8_text(text.as_bytes()).ok()
                };
                if let Some(target) = target {
                    add("python_import", target);
                }
            }
        }
        (
            Language::JavaScript | Language::TypeScript | Language::Tsx,
            "import_statement" | "export_statement",
        ) => {
            if let Some(target) = field(node, "source", text).and_then(string_literal) {
                add("js_import", target);
            }
        }
        (Language::JavaScript | Language::TypeScript | Language::Tsx, "call_expression")
            if field(node, "function", text)
                .is_some_and(|name| matches!(name, "require" | "import")) =>
        {
            if let Some(target) = node
                .child_by_field_name("arguments")
                .and_then(|args| args.named_child(0))
                .and_then(|arg| arg.utf8_text(text.as_bytes()).ok())
                .and_then(string_literal)
            {
                add("js_import", target);
            }
        }
        _ => {}
    }
}

fn field<'a>(node: Node<'_>, name: &str, text: &'a str) -> Option<&'a str> {
    node.child_by_field_name(name)?
        .utf8_text(text.as_bytes())
        .ok()
}

fn string_literal(text: &str) -> Option<&str> {
    let quote = text.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    text.strip_prefix(quote)?.strip_suffix(quote)
}

pub(crate) fn candidates(root: &Path, path: &str, kind: &str, target: &str) -> Vec<String> {
    let (directory, filename) = path.rsplit_once('/').unwrap_or(("", path));
    match kind {
        "go_import" => go_candidates(root, path, target),
        "js_import" if target.starts_with("./") || target.starts_with("../") => {
            let Some(base) = normalize(directory, target) else {
                return Vec::new();
            };
            let mut paths = vec![base.clone()];
            if let Some(stem) = base.strip_suffix(".js") {
                paths.extend(["ts", "tsx"].map(|ext| format!("{stem}.{ext}")));
            }
            for ext in ["ts", "tsx", "js", "jsx", "mjs", "cjs", "json"] {
                paths.push(format!("{base}.{ext}"));
                paths.push(format!("{base}/index.{ext}"));
            }
            paths
        }
        "python_import" => {
            let relative = target.bytes().take_while(|&byte| byte == b'.').count();
            if target[relative..].is_empty() {
                return Vec::new();
            }
            let base = if relative == 0 {
                Some(target.replace('.', "/"))
            } else {
                let suffix = "../".repeat(relative - 1) + &target[relative..].replace('.', "/");
                normalize(directory, &suffix)
            };
            base.map(|base| {
                vec![
                    format!("{base}.py"),
                    format!("{base}/__init__.py"),
                    format!("{base}.pyi"),
                ]
            })
            .unwrap_or_default()
        }
        "rust_mod" => {
            let module_stem = filename.strip_suffix(".rs").unwrap_or(filename);
            let base = if matches!(module_stem, "lib" | "main" | "mod") {
                normalize(directory, target)
            } else {
                normalize(directory, &format!("{module_stem}/{target}"))
            };
            base.map(|base| vec![format!("{base}.rs"), format!("{base}/mod.rs")])
                .unwrap_or_default()
        }
        "rust_use" => {
            let target = target
                .split(['{', '*'])
                .next()
                .unwrap_or(target)
                .trim_end_matches(':');
            let target = target.split(" as ").next().unwrap_or(target);
            let mut module: Vec<_> = directory
                .split('/')
                .filter(|part| !part.is_empty())
                .collect();
            let crate_depth = if matches!(filename, "lib.rs" | "main.rs") {
                module.len()
            } else {
                module
                    .iter()
                    .rposition(|part| *part == "src")
                    .map_or(0, |index| index + 1)
            };
            if !matches!(filename, "lib.rs" | "main.rs" | "mod.rs") {
                module.push(filename.strip_suffix(".rs").unwrap_or(filename));
            }
            let mut parts = target;
            if let Some(rest) = parts.strip_prefix("crate::") {
                module.truncate(crate_depth);
                parts = rest;
            } else if let Some(rest) = parts.strip_prefix("self::") {
                parts = rest;
            } else if parts.starts_with("super::") {
                while let Some(rest) = parts.strip_prefix("super::") {
                    if module.len() <= crate_depth {
                        return Vec::new();
                    }
                    module.pop();
                    parts = rest;
                }
            } else {
                return Vec::new();
            }
            rust_paths(&module.join("/"), parts)
        }
        _ => Vec::new(),
    }
}

fn go_candidates(root: &Path, importer: &str, target: &str) -> Vec<String> {
    use crate::source;
    let Some(importer) = source::path(root, importer) else {
        return Vec::new();
    };
    for directory in importer
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
    {
        let marker = directory.join("go.mod");
        if !source::key(root, &marker)
            .is_some_and(|key| source::visible(root, &key).unwrap_or(false))
        {
            continue;
        }
        let Some(module) = source::small_text(&marker) else {
            continue;
        };
        let module = module.lines().find_map(|line| {
            let mut words = line.split_whitespace();
            (words.next()? == "module").then(|| words.next()).flatten()
        });
        let Some(module) = module else {
            return Vec::new();
        };
        let relative = if target == module {
            ""
        } else if let Some(relative) = target
            .strip_prefix(module)
            .and_then(|tail| tail.strip_prefix('/'))
        {
            relative
        } else {
            return Vec::new();
        };
        let package = directory.join(relative);
        if !relative.is_empty()
            && (relative
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
                || relative.contains(['\\', ':']))
        {
            return Vec::new();
        }
        if !package
            .canonicalize()
            .is_ok_and(|resolved| resolved == package)
        {
            return Vec::new();
        }
        let mut paths = std::fs::read_dir(package)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| source::key(root, &entry.path()))
            .filter(|key| key.ends_with(".go") && !key.ends_with("_test.go"))
            .collect::<Vec<_>>();
        paths.sort_unstable();
        return paths;
    }
    Vec::new()
}

fn rust_paths(base: &str, target: &str) -> Vec<String> {
    let mut components = target.split("::").collect::<Vec<_>>();
    let mut paths = Vec::new();
    while !components.is_empty() {
        if let Some(prefix) = normalize(base, &components.join("/")) {
            paths.extend([format!("{prefix}.rs"), format!("{prefix}/mod.rs")]);
        }
        components.pop();
    }
    paths
}

fn normalize(base: &str, suffix: &str) -> Option<String> {
    let mut parts = base
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for part in suffix.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
