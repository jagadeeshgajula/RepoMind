use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use jsonc_parser::{
    ParseOptions,
    cst::{CstInputValue, CstObject, CstObjectProp, CstRootNode},
};
use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use toml_edit::{Array, DocumentMut, Item, Table, Value};

const SERVER: &str = "repomind";
const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Client {
    VsCode,
    Cursor,
    ClaudeCode,
    Codex,
}

enum Format {
    Json(&'static str),
    Toml,
}

struct Config {
    path: &'static str,
    format: Format,
    clients: &'static [Client],
}

const CONFIGS: &[Config] = &[
    Config {
        path: ".mcp.json",
        format: Format::Json("mcpServers"),
        clients: &[Client::VsCode, Client::ClaudeCode],
    },
    Config {
        path: ".vscode/mcp.json",
        format: Format::Json("servers"),
        clients: &[Client::VsCode],
    },
    Config {
        path: ".cursor/mcp.json",
        format: Format::Json("mcpServers"),
        clients: &[Client::Cursor],
    },
    Config {
        path: ".codex/config.toml",
        format: Format::Toml,
        clients: &[Client::Codex],
    },
];

struct Launch<'a> {
    command: &'a str,
    args: [&'a str; 3],
}

struct Edit {
    path: &'static str,
    before: Option<String>,
    after: Option<String>,
}

pub(crate) fn run(repo: &Path, clients: &[Client], replace: bool, dry_run: bool) -> Result<()> {
    let root = dunce::canonicalize(repo).context("resolve worktree root")?;
    ensure!(root.is_dir(), "worktree root must be a directory");
    let executable =
        dunce::canonicalize(env::current_exe()?).context("resolve RepoMind executable")?;
    let launch = Launch {
        command: executable
            .to_str()
            .context("executable path must be Unicode")?,
        args: [
            "serve",
            "--repo",
            root.to_str().context("worktree path must be Unicode")?,
        ],
    };
    // Validate every selected file before applying any of the edits.
    let edits = CONFIGS
        .iter()
        .filter(|config| {
            clients.is_empty() || config.clients.iter().any(|client| clients.contains(client))
        })
        .map(|config| {
            plan(&root, config, &launch, replace)
                .with_context(|| format!("configure {}", config.path))
        })
        .collect::<Result<Vec<_>>>()?;
    for edit in edits {
        match (dry_run, edit.after.is_some(), edit.before.is_some()) {
            (_, false, _) => println!("Already configured {}", edit.path),
            (true, true, false) => println!("Would create {}", edit.path),
            (true, true, true) => println!("Would update {}", edit.path),
            (false, true, exists) => {
                apply(&root, &edit).with_context(|| format!("write {}", edit.path))?;
                let action = if exists { "Updated" } else { "Created" };
                println!("{action} {}", edit.path);
            }
        }
    }
    Ok(())
}

fn plan(root: &Path, config: &Config, launch: &Launch<'_>, replace: bool) -> Result<Edit> {
    let path = root.join(config.path);
    check_directory(root, path.parent().unwrap())?;
    let before = read_config(&path)?;
    let text = before.as_deref().unwrap_or_default();
    let input = text.strip_prefix('\u{feff}').unwrap_or(text);
    let after = match config.format {
        Format::Json(key) => json_config(input, key, launch, replace)?,
        Format::Toml => toml_config(input, launch, replace)?,
    }
    .map(|mut updated| {
        if text.len() != input.len() {
            updated.insert(0, '\u{feff}');
        }
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated
    });
    Ok(Edit {
        path: config.path,
        before,
        after,
    })
}

fn unique_property(object: &CstObject, key: &str) -> Result<Option<CstObjectProp>> {
    let mut matching = object.properties().into_iter().filter(|property| {
        property
            .name()
            .and_then(|name| name.decoded_value().ok())
            .as_deref()
            == Some(key)
    });
    let first = matching.next();
    ensure!(matching.next().is_none(), "duplicate {key} key");
    Ok(first)
}

fn json_config(
    text: &str,
    key: &str,
    launch: &Launch<'_>,
    replace: bool,
) -> Result<Option<String>> {
    let options = ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_loose_object_property_names: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    };
    let doc = CstRootNode::parse(text, &options)
        .map_err(|_| anyhow::anyhow!("invalid JSON configuration"))?;
    let root = doc
        .object_value_or_create()
        .context("configuration must be an object")?;
    unique_property(&root, key)?;
    let servers = root
        .object_value_or_create(key)
        .with_context(|| format!("{key} must be an object"))?;
    let existing = unique_property(&servers, SERVER)?;
    if let Some(existing) = &existing {
        if let Some(object) = existing.object_value() {
            let command = json_string(unique_property(&object, "command")?);
            let transport = unique_property(&object, "type")?;
            let args = unique_property(&object, "args")?
                .and_then(|prop| prop.value())
                .and_then(|node| node.as_array())
                .map(|array| {
                    array
                        .elements()
                        .into_iter()
                        .map(|node| {
                            node.as_string_lit()
                                .and_then(|literal| literal.decoded_value().ok())
                        })
                        .collect::<Vec<_>>()
                });
            let is_stdio =
                transport.is_none() || json_string(transport).as_deref() == Some("stdio");
            if is_stdio
                && unique_property(&object, "url")?.is_none()
                && command.as_deref() == Some(launch.command)
                && args
                    .as_deref()
                    .is_some_and(|args| args.iter().map(Option::as_deref).eq(launch.args.map(Some)))
            {
                return Ok(None);
            }
        }
        ensure!(
            replace,
            "a different repomind entry exists; use --replace to update it"
        );
    }
    let entry = CstInputValue::Object(vec![
        ("type".into(), "stdio".into()),
        ("command".into(), launch.command.into()),
        (
            "args".into(),
            CstInputValue::Array(launch.args.into_iter().map(Into::into).collect()),
        ),
    ]);
    if let Some(existing) = existing {
        existing.set_value(entry);
    } else {
        servers.append(SERVER, entry);
    }
    Ok(Some(doc.to_string()))
}

fn json_string(property: Option<CstObjectProp>) -> Option<String> {
    property?.value()?.as_string_lit()?.decoded_value().ok()
}

fn toml_config(text: &str, launch: &Launch<'_>, replace: bool) -> Result<Option<String>> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| anyhow::anyhow!("invalid TOML configuration"))?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .context("mcp_servers must be a table")?;
    if let Some(existing) = servers.get(SERVER) {
        if let Some(entry) = existing.as_table_like() {
            let matches = entry.get("command").and_then(Item::as_str) == Some(launch.command)
                && entry.get("url").is_none()
                && entry
                    .get("args")
                    .and_then(Item::as_array)
                    .is_some_and(|array| array.iter().map(Value::as_str).eq(launch.args.map(Some)));
            if matches {
                return Ok(None);
            }
        }
        ensure!(
            replace,
            "a different repomind entry exists; use --replace to update it"
        );
    }
    let mut entry = Table::new();
    entry.insert("command", toml_edit::value(launch.command));
    entry.insert(
        "args",
        toml_edit::value(launch.args.into_iter().collect::<Array>()),
    );
    servers.insert(SERVER, Item::Table(entry));
    Ok(Some(doc.to_string()))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reparse points include directory junctions as well as symbolic links.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn check_directory(root: &Path, directory: &Path) -> Result<()> {
    if directory == root {
        return Ok(());
    }
    match fs::symlink_metadata(directory) {
        Ok(metadata) => ensure!(
            metadata.is_dir() && !is_link(&metadata),
            "configuration directory must be a regular directory"
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn read_config(path: &Path) -> Result<Option<String>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file() && !is_link(&metadata),
        "configuration file must be a regular file"
    );
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= MAX_CONFIG_BYTES,
        "configuration exceeds 2 MiB"
    );
    Ok(Some(text))
}

fn apply(root: &Path, edit: &Edit) -> Result<()> {
    let path = root.join(edit.path);
    let directory = path.parent().unwrap();
    check_directory(root, directory)?;
    fs::create_dir_all(directory)?;
    check_directory(root, directory)?;
    ensure!(
        read_config(&path)? == edit.before,
        "configuration changed during setup; run setup again"
    );
    let mut temporary = NamedTempFile::new_in(directory)?;
    if edit.before.is_some() {
        let permissions = fs::symlink_metadata(&path)?.permissions();
        ensure!(!permissions.readonly(), "configuration file is read-only");
        temporary.as_file().set_permissions(permissions)?;
    }
    temporary.write_all(edit.after.as_ref().unwrap().as_bytes())?;
    temporary.as_file().sync_all()?;
    if edit.before.is_some() {
        temporary.persist(&path).map_err(|error| error.error)?;
    } else {
        temporary
            .persist_noclobber(&path)
            .map_err(|error| error.error)?;
    }
    Ok(())
}
