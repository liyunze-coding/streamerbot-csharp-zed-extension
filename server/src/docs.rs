//! Downloads, caches and renders the C# method docs from github.com/Streamerbot/docs.

use std::{
    collections::BTreeMap,
    env, fs,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value as Yaml;

const CONTENTS_URL: &str =
    "https://api.github.com/repos/Streamerbot/docs/contents/streamerbot/3.api/3.csharp";
const TREES_URL: &str = "https://api.github.com/repos/Streamerbot/docs/git/trees";
const RAW_URL: &str =
    "https://raw.githubusercontent.com/Streamerbot/docs/main/streamerbot/3.api/3.csharp";
const SITE_URL: &str = "https://docs.streamer.bot";

const METHODS_DIR: &str = "3.methods";
const PARAMETERS_DIR: &str = ".parameters";

const DOWNLOAD_THREADS: usize = 8;
const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Default, Clone, Serialize, Deserialize)]
struct Cache {
    /// Unix time of the last completed update check.
    checked_at: u64,
    /// Tree SHA of each fully downloaded directory.
    dirs: BTreeMap<String, String>,
    /// Files keyed by path, such as `3.methods/core/try-get-arg.md`.
    files: BTreeMap<String, CachedFile>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedFile {
    sha: String,
    text: String,
}

#[derive(Default)]
struct State {
    cache: Cache,
    methods: Vec<MethodCompletion>,
}

#[derive(Default)]
pub struct Docs {
    state: RwLock<State>,
    started: AtomicBool,
}

#[derive(Deserialize)]
struct ContentItem {
    name: String,
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<TreeItem>,
}

#[derive(Deserialize)]
struct TreeItem {
    path: String,
    sha: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct FrontMatter {
    name: Yaml,
    description: Yaml,
    parameters: Option<Vec<Parameter>>,
    example: Yaml,
    deprecated: Yaml,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodCompletion {
    pub name: String,
    pub path: String,
    pub detail: String,
    pub deprecated: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Parameter {
    name: Yaml,
    import: Option<String>,
    description: Yaml,
}

impl Docs {
    fn set_cache(&self, cache: Cache) {
        let methods = index_methods(&cache);
        *self.state.write().unwrap() = State { cache, methods };
    }

    /// Loads the cached docs, then refreshes them in the background. Only the first call acts.
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some(cache) = cache_file()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            self.set_cache(cache);
        }
        let docs = self.clone();
        thread::spawn(move || {
            if let Err(err) = docs.update() {
                eprintln!("could not update Streamer.bot docs: {err}");
            }
        });
    }

    fn update(&self) -> Result<(), Error> {
        let mut cache = self.state.read().unwrap().cache.clone();
        if now().saturating_sub(cache.checked_at) < CHECK_INTERVAL_SECS {
            return Ok(());
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent("streamerbot-csharp-lsp")
            .build()
            .into();

        let contents: Vec<ContentItem> = serde_json::from_str(&get(&agent, CONTENTS_URL)?)?;
        let mut complete = true;
        for dir in contents
            .iter()
            .filter(|item| [METHODS_DIR, PARAMETERS_DIR].contains(&item.name.as_str()))
        {
            if cache.dirs.get(&dir.name) != Some(&dir.sha) {
                complete &= update_dir(&agent, &mut cache, dir)?;
            }
        }
        if complete {
            cache.checked_at = now();
        }

        self.set_cache(cache.clone());
        if let Some(path) = cache_file() {
            save(&path, &cache)?;
        }
        Ok(())
    }

    /// Markdown documentation for `CPH.<method>`.
    pub fn hover(&self, method: &str) -> Option<String> {
        let state = self.state.read().unwrap();
        let wanted = method.to_lowercase();
        let (path, file) = state.cache.files.iter().find(|(path, _)| {
            path.starts_with(METHODS_DIR) && method_key(path).is_some_and(|key| key == wanted)
        })?;
        Some(render(&state.cache, path, &file.text))
    }

    /// Markdown documentation for a cached doc `path` (e.g. `3.methods/core/actions/action-exists.md`).
    pub fn hover_path(&self, path: &str) -> Option<String> {
        let state = self.state.read().unwrap();
        let file = state.cache.files.get(path)?;
        Some(render(&state.cache, path, &file.text))
    }

    /// All cached `CPH.*` methods for completion.
    pub fn completions(&self) -> Vec<MethodCompletion> {
        self.state.read().unwrap().methods.clone()
    }
}

fn index_methods(cache: &Cache) -> Vec<MethodCompletion> {
    let mut methods: Vec<_> = cache
        .files
        .iter()
        .filter(|(path, _)| path.starts_with(METHODS_DIR) && !path.contains(".navigation"))
        .filter_map(|(path, file)| {
            let (yaml, _) = split_front_matter(path, &file.text);
            let front: FrontMatter = serde_yaml_ng::from_str(&yaml).ok()?;
            let name = yaml_text(&front.name);
            if name.is_empty() {
                return None;
            }
            let params: Vec<_> = front
                .parameters
                .iter()
                .flatten()
                .map(|p| yaml_text(&p.name))
                .filter(|p| !p.is_empty())
                .collect();
            let detail = if !params.is_empty() {
                format!("CPH.{name}({})", params.join(", "))
            } else {
                method_category(path).unwrap_or_else(|| format!("CPH.{name}"))
            };
            let deprecated = match &front.deprecated {
                Yaml::Null => false,
                Yaml::Bool(value) => *value,
                other => !yaml_text(other).is_empty(),
            };
            Some(MethodCompletion {
                name,
                path: path.clone(),
                detail,
                deprecated,
            })
        })
        .collect();
    methods.sort_by(|a, b| a.name.cmp(&b.name));
    methods
}

/// `3.methods/core/actions/action-exists.md` -> `Some("core/actions")`
fn method_category(path: &str) -> Option<String> {
    let rest = path.strip_prefix(METHODS_DIR)?.strip_prefix('/')?;
    let (category, _) = rest.rsplit_once('/')?;
    (!category.is_empty()).then(|| category.to_string())
}

/// Fetches changed files of one directory. Returns whether every download succeeded.
fn update_dir(agent: &ureq::Agent, cache: &mut Cache, dir: &ContentItem) -> Result<bool, Error> {
    let url = format!("{TREES_URL}/{}?recursive=true", dir.sha);
    let tree: Tree = serde_json::from_str(&get(agent, &url)?)?;
    let remote: BTreeMap<String, String> = tree
        .tree
        .into_iter()
        .filter(|item| item.kind == "blob")
        .filter(|item| item.path.ends_with(".md") || item.path.ends_with(".yml"))
        .map(|item| (format!("{}/{}", dir.name, item.path), item.sha))
        .collect();

    let prefix = format!("{}/", dir.name);
    cache
        .files
        .retain(|path, _| !path.starts_with(&prefix) || remote.contains_key(path));

    let queue: Mutex<Vec<_>> = Mutex::new(
        remote
            .iter()
            .filter(|(path, sha)| cache.files.get(*path).is_none_or(|file| file.sha != **sha))
            .collect(),
    );
    let downloaded = Mutex::new(Vec::new());
    let complete = AtomicBool::new(true);
    thread::scope(|scope| {
        for _ in 0..DOWNLOAD_THREADS {
            scope.spawn(|| {
                loop {
                    // Bound separately so the lock is released before downloading.
                    let next = queue.lock().unwrap().pop();
                    let Some((path, sha)) = next else { break };
                    match get(agent, &format!("{RAW_URL}/{path}")) {
                        Ok(text) => downloaded.lock().unwrap().push((
                            path.clone(),
                            CachedFile {
                                sha: sha.clone(),
                                text,
                            },
                        )),
                        Err(err) => {
                            eprintln!("could not download {path}: {err}");
                            complete.store(false, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    cache.files.extend(downloaded.into_inner().unwrap());

    let complete = complete.into_inner();
    if complete {
        cache.dirs.insert(dir.name.clone(), dir.sha.clone());
    }
    Ok(complete)
}

fn get(agent: &ureq::Agent, url: &str) -> Result<String, Error> {
    Ok(agent.get(url).call()?.body_mut().read_to_string()?)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn cache_file() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
    } else if let Some(dir) = env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(dir)
    } else {
        PathBuf::from(env::var_os("HOME")?).join(".cache")
    };
    Some(base.join("streamerbot-csharp-lsp").join("docs.json"))
}

/// Writes through a temporary file so concurrent servers never read a partial cache.
fn save(path: &PathBuf, cache: &Cache) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, serde_json::to_vec(cache)?)?;
    fs::rename(&temp, path)?;
    Ok(())
}

/// `3.methods/core/try-get-arg.md` -> `trygetarg`
fn method_key(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let stem = name.strip_suffix(".md").or(name.strip_suffix(".yml"))?;
    Some(stem.replace('-', ""))
}

fn split_front_matter(path: &str, text: &str) -> (String, String) {
    let text = text.replace("\r\n", "\n");
    if path.ends_with(".yml") {
        return (text, String::new());
    }
    let Some(rest) = text.strip_prefix("---\n") else {
        return (String::new(), text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if matches!(line.trim_end(), "---" | "...") {
            return (
                rest[..offset].to_string(),
                rest[offset + line.len()..].to_string(),
            );
        }
        offset += line.len();
    }
    (rest.to_string(), String::new())
}

fn yaml_text(value: &Yaml) -> String {
    match value {
        Yaml::String(text) => text.trim().to_string(),
        Yaml::Number(number) => number.to_string(),
        Yaml::Bool(value) => value.to_string(),
        _ => String::new(),
    }
}

fn render(cache: &Cache, path: &str, text: &str) -> String {
    let (yaml, body) = split_front_matter(path, text);
    let front: FrontMatter = serde_yaml_ng::from_str(&yaml).unwrap_or_default();
    let mut sections = vec![
        clean_markdown(&yaml_text(&front.description)),
        clean_markdown(&body),
    ];

    let parameters: Vec<_> = front
        .parameters
        .iter()
        .flatten()
        .filter_map(|parameter| {
            let mut description = yaml_text(&parameter.description);
            if description.is_empty() {
                let import = parameter.import.as_ref()?;
                let file = cache.files.get(&format!("{PARAMETERS_DIR}/{import}.yml"))?;
                let imported: Parameter = serde_yaml_ng::from_str(&file.text).ok()?;
                description = yaml_text(&imported.description);
            }
            // Indent continuation lines so that they stay part of the list item.
            let description = clean_markdown(&description).replace('\n', "\n  ");
            let separator = if description.starts_with("- ") {
                "\n  "
            } else {
                " "
            };
            (!description.is_empty()).then(|| {
                format!(
                    "- `{}`:{separator}{description}",
                    yaml_text(&parameter.name)
                )
            })
        })
        .collect();
    if !parameters.is_empty() {
        sections.push(format!("**Parameters**\n\n{}", parameters.join("\n")));
    }

    let example = yaml_text(&front.example);
    if !example.is_empty() {
        sections.push(format!("**Example**\n\n```csharp\n{example}\n```"));
    }

    let page = path
        .trim_start_matches(METHODS_DIR)
        .trim_end_matches(".md")
        .trim_end_matches(".yml");
    sections.push(format!(
        "[Open documentation in browser]({SITE_URL}/api/csharp/methods{page})"
    ));

    sections.retain(|section| !section.is_empty());
    sections.join("\n\n")
}

/// Converts the docs site's Markdown components to plain Markdown.
fn clean_markdown(text: &str) -> String {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ms)^::([a-z][a-z-]*)(\{[^}\n]*\})?[ \t]*\n(.*?)^::[ \t]*$").unwrap()
    });
    static INLINE_BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^::[a-z][a-z-]*(\{[^}\n]*\})?[ \t]*$").unwrap());
    static KBD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#":kbd\{value="?([^"}]+)"?\}"#).unwrap());
    static LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{lang=\w*\}").unwrap());

    let text = BLOCK.replace_all(text, |c: &Captures| {
        let mut lines = vec![format!("**{}**", title(&c[1]))];
        lines.extend(c[3].trim().lines().map(String::from));
        if let Some(link) = c.get(2).and_then(|props| read_more(props.as_str())) {
            lines.push(link);
        }
        // Blank quoted lines keep each source line a separate paragraph or list.
        format!("> {}", lines.join("\n>\n> "))
    });
    let text = INLINE_BLOCK.replace_all(&text, |c: &Captures| {
        c.get(1)
            .and_then(|props| read_more(props.as_str()))
            .unwrap_or_default()
    });
    let text = KBD.replace_all(&text, |c: &Captures| {
        format!("`{}`", c[1].replace("meta", "ctrl").to_uppercase())
    });
    LANG.replace_all(&text, "")
        .replace("<br>", "\n")
        .replace("](/", &format!("]({SITE_URL}/"))
        .trim()
        .to_string()
}

fn title(kind: &str) -> String {
    let words = kind.replace('-', " ");
    words[..1].to_uppercase() + &words[1..]
}

fn read_more(props: &str) -> Option<String> {
    static TO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"to="?([^"}\s]+)"#).unwrap());
    let link = TO.captures(props)?[1].to_string();
    let url = if link.starts_with('/') {
        format!("{SITE_URL}{link}")
    } else {
        link
    };
    Some(format!("[Read more]({url})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn docs(files: &[(&str, &str)]) -> Docs {
        let docs = Docs::default();
        let cache = Cache {
            files: files
                .iter()
                .map(|(path, text)| {
                    let file = CachedFile {
                        sha: String::new(),
                        text: text.to_string(),
                    };
                    (path.to_string(), file)
                })
                .collect(),
            ..Default::default()
        };
        docs.set_cache(cache);
        docs
    }

    #[test]
    fn indexes_method_completions() {
        let docs = docs(&[
            (
                "3.methods/.navigation.yml",
                "title: C# Methods\n",
            ),
            (
                "3.methods/0.index.yml",
                "title: Index\n",
            ),
            (
                "3.methods/core/actions/action-exists.md",
                "---\nname: ActionExists\ndescription: Check if an action exists\n---\n",
            ),
            (
                "3.methods/core/globals/get-user-var.md",
                "---\nname: GetUserVar\ndeprecated: 0.2.0\nparameters:\n  - name: varName\n  - name: persisted\n---\n",
            ),
        ]);
        let completions = docs.completions();
        assert_eq!(
            completions,
            vec![
                MethodCompletion {
                    name: "ActionExists".into(),
                    path: "3.methods/core/actions/action-exists.md".into(),
                    detail: "core/actions".into(),
                    deprecated: false,
                },
                MethodCompletion {
                    name: "GetUserVar".into(),
                    path: "3.methods/core/globals/get-user-var.md".into(),
                    detail: "CPH.GetUserVar(varName, persisted)".into(),
                    deprecated: true,
                },
            ]
        );
        let hover = docs
            .hover_path("3.methods/core/actions/action-exists.md")
            .unwrap();
        assert!(hover.contains("Check if an action exists"));
    }

    #[test]
    fn renders_method_with_imported_parameter() {
        let docs = docs(&[
            (
                "3.methods/core/globals/get-global-var.md",
                "---\r\nname: GetGlobalVar\r\ndescription: Fetch a [global](/guide/variables)\r\n\
                 parameters:\r\n  - name: varName\r\n    import: core/globals/name\r\n  \
                 - name: persisted\r\n    description: |\r\n      - `true`{lang=cs} - Keep\r\n\
                 example: |\r\n  CPH.X();\r\n---\r\n\r\nBody text\r\n",
            ),
            (
                ".parameters/core/globals/name.yml",
                "name: varName\ndescription: The name\n",
            ),
        ]);
        let hover = docs.hover("GetGlobalVar").unwrap();
        assert!(hover.starts_with("Fetch a [global](https://docs.streamer.bot/guide/variables)"));
        assert!(hover.contains("Body text"));
        assert!(hover.contains("- `varName`: The name"));
        assert!(hover.contains("- `persisted`:\n  - `true` - Keep"));
        assert!(hover.contains("```csharp\nCPH.X();\n```"));
        assert!(hover.contains("/api/csharp/methods/core/globals/get-global-var)"));
        assert!(docs.hover("Nope").is_none());
    }

    #[test]
    fn converts_site_components() {
        let text = "Press :kbd{value=\"meta\"}\n\n::read-more{to=\"/x\"}\nFull list\n::\n\n\
                    ::read-more{to=https://a.b/c}\n\nend";
        assert_eq!(
            clean_markdown(text),
            "Press `CTRL`\n\n> **Read more**\n>\n> Full list\n>\n> \
             [Read more](https://docs.streamer.bot/x)\n\n[Read more](https://a.b/c)\n\nend"
        );
    }

    /// Checks the parser against the real docs: `cargo test -- --ignored`
    #[test]
    #[ignore = "needs network access"]
    fn live_docs_parse() {
        let docs = Docs::default();
        docs.update().unwrap();
        let state = docs.state.read().unwrap();
        let cache = &state.cache;
        assert!(cache.files.len() > 200);
        assert!(state.methods.len() > 200);
        let mut failures = Vec::new();
        for (path, file) in &cache.files {
            let (yaml, _) = split_front_matter(path, &file.text);
            if !path.contains(".navigation")
                && let Err(err) = serde_yaml_ng::from_str::<FrontMatter>(&yaml)
            {
                failures.push(format!("{path}: {err}"));
            }
            let rendered = render(cache, path, &file.text);
            if rendered.contains("\n::") || rendered.contains("{lang") {
                failures.push(format!("{path}: leftover component\n{rendered}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
