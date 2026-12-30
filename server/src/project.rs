//! Streamer.bot project files, C# file templates and install detection.

use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

use regex::{Captures, Regex};

const PROJECT_TEMPLATE: &str = include_str!("../templates/StreamerBot.csproj.xml");
const INTERFACE_DLL: &str = "Streamer.bot.Plugin.Interface.dll";

static PATH_ELEMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(<StreamerBotPath[^>]*>)([^<]*)(</StreamerBotPath>)").unwrap());

type Result<T> = std::result::Result<T, String>;

fn csproj_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("csproj"))
        })
        .collect();
    files.sort();
    files
}

pub fn has_csproj(root: &Path) -> bool {
    !csproj_files(root).is_empty()
}

/// Finds the project file in `root` that has a `<StreamerBotPath>` element.
pub fn find(root: &Path) -> Option<PathBuf> {
    csproj_files(root)
        .into_iter()
        .find(|path| fs::read_to_string(path).is_ok_and(|text| PATH_ELEMENT.is_match(&text)))
}

/// Whether the project's `<StreamerBotPath>` points at an existing install.
pub fn has_valid_path(project: &Path) -> bool {
    let Ok(text) = fs::read_to_string(project) else {
        return false;
    };
    PATH_ELEMENT
        .captures(&text)
        .is_some_and(|c| is_install(Path::new(&xml_unescape(c[2].trim()))))
}

pub fn is_install(dir: &Path) -> bool {
    dir.is_absolute() && dir.join(INTERFACE_DLL).is_file()
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&amp;", "&")
}

fn with_path(project_text: &str, install: &Path) -> String {
    let path = xml_escape(&install.to_string_lossy().replace('\\', "/"));
    PATH_ELEMENT
        .replace(project_text, |c: &Captures| {
            format!("{}{path}{}", &c[1], &c[3])
        })
        .into_owned()
}

pub fn create(dir: &Path, install: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    if has_csproj(dir) {
        return Err(format!("{} already contains a .csproj file", dir.display()));
    }
    let absolute = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let name = absolute
        .file_name()
        .map_or("StreamerBot".into(), |name| name.to_string_lossy());
    let file = absolute.join(format!("{name}.csproj"));
    write(&file, &with_path(PROJECT_TEMPLATE, install))?;
    Ok(file)
}

pub fn set_path(project: &Path, install: &Path) -> Result<()> {
    let text = fs::read_to_string(project)
        .map_err(|e| format!("could not read {}: {e}", project.display()))?;
    write(project, &with_path(&text, install))
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Turns a file name into a PascalCase C# class name: `my new-action` -> `MyNewAction`.
pub fn class_name(stem: &str) -> String {
    let mut name = String::new();
    for word in stem.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.extend(first.to_uppercase());
            name.push_str(chars.as_str());
        }
    }
    if name.is_empty() {
        return "MyAction".into();
    }
    if name.starts_with(|c: char| c.is_numeric()) {
        name.insert(0, '_');
    }
    name
}

pub fn file_template(class: &str) -> String {
    format!(
        "using System;

#if EXTERNAL_EDITOR
public class {class} : CPHInlineBase
#else
public class CPHInline
#endif
{{
    public bool Execute()
    {{
        // Add your code here
        return true;
    }}
}}
"
    )
}

/// Creates a C# file from the template. `name` is relative to `new_file_dir`,
/// or to the project root when it starts with a slash.
pub fn new_file(root: &Path, new_file_dir: &str, name: &str) -> Result<PathBuf> {
    let name = name.trim().replace('\\', "/");
    let relative = match name.strip_prefix('/') {
        Some(from_root) => PathBuf::from(from_root),
        None => Path::new(new_file_dir).join(&name),
    };
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err("the file must be inside the project".into());
    }
    let file_name = relative
        .file_name()
        .filter(|_| !name.is_empty() && !name.ends_with('/'))
        .ok_or("enter a file name")?
        .to_string_lossy();
    let class = class_name(file_name.strip_suffix(".cs").unwrap_or(&file_name));
    let path = root.join(&relative).with_file_name(format!("{class}.cs"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write(&path, &file_template(&class))?;
    Ok(path)
}

/// Looks for Streamer.bot installs: running process, taskbar and Start menu shortcuts.
pub fn detect() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
(Get-Process -Name 'Streamer.bot').Path
$shell = New-Object -ComObject WScript.Shell
$dirs = "$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar",
        "$env:APPDATA\Microsoft\Windows\Start Menu\Programs"
foreach ($dir in $dirs) {
    foreach ($name in 'Streamer.bot.lnk', 'Streamer.lnk') {
        $link = Join-Path $dir $name
        if (Test-Path -LiteralPath $link) { $shell.CreateShortcut($link).TargetPath }
    }
}
(Get-StartApps | Where-Object { $_.Name -eq 'Streamer.bot' }).AppID
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .output();
    let mut installs = Vec::new();
    if let Ok(output) = output {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let exe = Path::new(line.trim());
            let is_exe = exe
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Streamer.bot.exe"));
            if let Some(dir) = exe.parent().filter(|dir| is_exe && is_install(dir))
                && !installs.iter().any(|known| known == dir)
            {
                installs.push(dir.to_path_buf());
            }
        }
    }
    installs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sb-lsp-{}-{name}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn class_names_are_valid_identifiers() {
        assert_eq!(class_name("my new-action"), "MyNewAction");
        assert_eq!(class_name("AlreadyGood_1"), "AlreadyGood_1");
        assert_eq!(class_name("2fast"), "_2fast");
        assert_eq!(class_name("--"), "MyAction");
    }

    #[test]
    fn creates_and_updates_project() {
        let dir = temp_dir("project");
        let project = create(&dir, Path::new("C:\\A & B\\$1")).unwrap();
        let text = fs::read_to_string(&project).unwrap();
        assert!(text.contains("<StreamerBotPath>C:/A &amp; B/$1</StreamerBotPath>"));
        assert_eq!(find(&dir), Some(project.clone()));
        assert!(create(&dir, Path::new("x")).is_err(), "must not overwrite");

        fs::write(
            &project,
            "<P><StreamerBotPath Condition=\"a\">old</StreamerBotPath></P>",
        )
        .unwrap();
        set_path(&project, Path::new("/new")).unwrap();
        assert_eq!(
            fs::read_to_string(&project).unwrap(),
            "<P><StreamerBotPath Condition=\"a\">/new</StreamerBotPath></P>"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recognises_valid_install() {
        let dir = temp_dir("a & b");
        let project = create(&dir, &dir).unwrap();
        assert!(!has_valid_path(&project));
        fs::write(dir.join(INTERFACE_DLL), "").unwrap();
        assert!(has_valid_path(&project));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_files_stay_in_project() {
        let dir = temp_dir("files");
        let path = new_file(&dir, "src", "sub dir/my action.cs").unwrap();
        assert_eq!(path, dir.join("src/sub dir/MyAction.cs"));
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("class MyAction :")
        );
        assert!(new_file(&dir, "src", "sub dir/MyAction").is_err());
        assert_eq!(new_file(&dir, "src", "/top").unwrap(), dir.join("Top.cs"));
        assert!(new_file(&dir, "src", "../../escape").is_err());
        assert!(new_file(&dir, "src", "folder/").is_err());
        assert!(new_file(&dir, "src", "").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
