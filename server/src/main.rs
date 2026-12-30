mod docs;
mod lsp;
mod project;

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "\
Usage: streamerbot-csharp-lsp [COMMAND]

Without a command, runs the language server over stdio.

Commands:
  new-project [DIR] [--streamerbot PATH]  Create a Streamer.bot C# project (default: .)
  new-file NAME [--dir DIR]               Create a C# file from the template (default dir: src)
  set-path [--streamerbot PATH]           Update the project's Streamer.bot location

PATH is the folder containing Streamer.bot.exe. It is detected when omitted.";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("--stdio") => lsp::run().map_err(|err| err.to_string()),
        Some(command) => cli(command, &args[1..]).map(|message| println!("{message}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cli(command: &str, args: &[String]) -> Result<String, String> {
    let root = env::current_dir().map_err(|err| err.to_string())?;
    match command {
        "new-project" => {
            let (dir, install) = parse(args, "--streamerbot")?;
            let install = find_install(install)?;
            let file = project::create(Path::new(dir.unwrap_or(".")), &install)?;
            Ok(format!(
                "Created {} using {}",
                file.display(),
                install.display()
            ))
        }
        "new-file" => {
            let (name, dir) = parse(args, "--dir")?;
            let name = name.ok_or("enter a file name")?;
            let file = project::new_file(&root, dir.unwrap_or("src"), name)?;
            Ok(format!("Created {}", file.display()))
        }
        "set-path" => {
            let (extra, install) = parse(args, "--streamerbot")?;
            if let Some(extra) = extra {
                return Err(format!("unexpected argument {extra}\n\n{USAGE}"));
            }
            let file = project::find(&root).ok_or("no Streamer.bot project in this directory")?;
            let install = find_install(install)?;
            project::set_path(&file, &install)?;
            Ok(format!(
                "Updated {} to use {}",
                file.display(),
                install.display()
            ))
        }
        "help" | "--help" | "-h" => Ok(USAGE.into()),
        "--version" | "-V" => Ok(env!("CARGO_PKG_VERSION").into()),
        _ => Err(format!("unknown command {command}\n\n{USAGE}")),
    }
}

/// Parses at most one positional argument and the value of one `flag`.
fn parse<'a>(args: &'a [String], flag: &str) -> Result<(Option<&'a str>, Option<&'a str>), String> {
    let (mut positional, mut value) = (None, None);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if arg == flag {
            value = Some(args.next().ok_or(format!("{flag} needs a value"))?);
        } else if arg.starts_with('-') || positional.is_some() {
            return Err(format!("unexpected argument {arg}\n\n{USAGE}"));
        } else {
            positional = Some(arg);
        }
    }
    Ok((positional, value))
}

fn find_install(given: Option<&str>) -> Result<PathBuf, String> {
    if let Some(given) = given {
        let path = std::path::absolute(given).map_err(|err| err.to_string())?;
        return if project::is_install(&path) {
            Ok(path)
        } else {
            Err(format!("{given} is not a Streamer.bot install"))
        };
    }
    let mut installs = project::detect();
    match installs.len() {
        0 => Err("Streamer.bot was not found; pass --streamerbot PATH".into()),
        1 => Ok(installs.remove(0)),
        _ => {
            let list: Vec<_> = installs.iter().map(|p| p.display().to_string()).collect();
            Err(format!(
                "found several Streamer.bot installs; pass one with --streamerbot:\n  {}",
                list.join("\n  ")
            ))
        }
    }
}
