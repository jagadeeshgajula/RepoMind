use anyhow::{Context, Result};
use std::{collections::HashMap, path::Path};
use tree_sitter::{Node, Parser};

use crate::{Edge, FileFacts, Symbol};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Language {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
}

impl Language {
    fn for_path(path: &str) -> Option<Self> {
        Some(match Path::new(path).extension()?.to_str()? {
            "rs" => Self::Rust,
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
        "method_definition" | "method_signature" => "method",
        "struct_item" => "struct",
        "enum_item" | "enum_declaration" => "enum",
        "trait_item" | "interface_declaration" => "interface",
        "type_item" | "type_alias_declaration" => "type",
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
        (Language::Rust, "use_declaration") => {
            if let Some(target) = field(node, "argument", text) {
                add(
                    "rust_use",
                    &target.split_whitespace().collect::<Vec<_>>().join(" "),
                );
            }
        }
        (Language::Rust, "mod_item") if node.child_by_field_name("body").is_none() => {
            if let Some(target) = field(node, "name", text) {
                add("rust_mod", target);
            }
        }
        (Language::Python, "import_from_statement") => {
            if let Some(target) = field(node, "module_name", text) {
                add("python_import", target);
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

pub(crate) fn candidates(path: &str, kind: &str, target: &str) -> Vec<String> {
    let (directory, filename) = path.rsplit_once('/').unwrap_or(("", path));
    match kind {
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
            let mut base = directory;
            let parts = if let Some(rest) = target.strip_prefix("crate::") {
                let mut ancestors = directory.split('/').collect::<Vec<_>>();
                base = if let Some(index) = ancestors.iter().rposition(|part| *part == "src") {
                    ancestors.truncate(index + 1);
                    return rust_paths(&ancestors.join("/"), rest);
                } else {
                    ""
                };
                rest
            } else if let Some(rest) = target.strip_prefix("self::") {
                rest
            } else if let Some(rest) = target.strip_prefix("super::") {
                base = directory.rsplit_once('/').map_or("", |(parent, _)| parent);
                rest
            } else {
                return Vec::new();
            };
            rust_paths(base, parts)
        }
        _ => Vec::new(),
    }
}

/// Candidate lists for each module an edge names; a Rust use group names several.
pub(crate) fn targets(path: &str, kind: &str, target: &str) -> Vec<Vec<String>> {
    if kind == "rust_use"
        && let Some((prefix, group)) = target.split_once('{')
    {
        let group = group.trim_end();
        let group = group.strip_suffix('}').unwrap_or(group);
        return split_group(group)
            .into_iter()
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .flat_map(|item| {
                let full = if item == "self" {
                    prefix.trim_end_matches(':').to_owned()
                } else {
                    format!("{prefix}{item}")
                };
                targets(path, kind, &full)
            })
            .filter(|paths| !paths.is_empty())
            .collect();
    }
    vec![candidates(path, kind, target)]
}

fn split_group(group: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (index, ch) in group.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(&group[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(&group[start..]);
    items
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
