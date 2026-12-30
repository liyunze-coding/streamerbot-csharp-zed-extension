use std::fs;

use zed_extension_api::{
    self as zed, Architecture, DownloadedFileType, GithubReleaseOptions, LanguageServerId,
    LanguageServerInstallationStatus as Status, Os, Result, serde_json::Value,
    settings::LspSettings,
};

const SERVER: &str = "streamerbot-csharp-lsp";
/// Repository whose releases contain the server built by `.github/workflows/release.yml`.
const REPO: &str = "liyunze-coding/streamerbot-csharp-zed-extension";

struct StreamerBotExtension;

impl StreamerBotExtension {
    /// Downloads the latest released server, or reuses the one already on disk.
    fn install(id: &LanguageServerId) -> Result<String> {
        zed::set_language_server_installation_status(id, &Status::CheckingForUpdate);
        let release = match zed::latest_github_release(
            REPO,
            GithubReleaseOptions {
                require_assets: true,
                pre_release: false,
            },
        ) {
            Ok(release) => release,
            // Stay usable while offline or rate limited.
            Err(err) => {
                return installed_binary().ok_or_else(|| {
                    format!(
                        "could not find a {SERVER} release ({err}). \
                         Install it with `cargo install --path server`, \
                         or set `lsp.{SERVER}.binary.path`"
                    )
                });
            }
        };

        let (os, arch) = zed::current_platform();
        let os_name = match os {
            Os::Windows => "windows",
            Os::Mac => "macos",
            Os::Linux => "linux",
        };
        let arch_name = match arch {
            Architecture::Aarch64 => "aarch64",
            Architecture::X8664 => "x86_64",
            Architecture::X86 => return Err("32-bit platforms are not supported".into()),
        };
        let (extension, file_type) = match os {
            Os::Windows => ("zip", DownloadedFileType::Zip),
            _ => ("tar.gz", DownloadedFileType::GzipTar),
        };

        let dir = format!("{SERVER}-{}", release.version);
        let binary = binary_in(&dir, os);
        if fs::metadata(&binary).is_ok_and(|m| m.is_file()) {
            return Ok(binary);
        }

        let asset_name = format!("{SERVER}-{os_name}-{arch_name}.{extension}");
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| format!("release {} has no asset {asset_name}", release.version))?;

        zed::set_language_server_installation_status(id, &Status::Downloading);
        zed::download_file(&asset.download_url, &dir, file_type)?;
        zed::make_file_executable(&binary)?;
        remove_other_versions(&dir);
        Ok(binary)
    }
}

fn binary_in(dir: &str, os: Os) -> String {
    let suffix = if matches!(os, Os::Windows) {
        ".exe"
    } else {
        ""
    };
    format!("{dir}/{SERVER}{suffix}")
}

fn server_dirs() -> Vec<String> {
    fs::read_dir(".")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(SERVER))
        .collect()
}

fn installed_binary() -> Option<String> {
    let (os, _) = zed::current_platform();
    server_dirs()
        .iter()
        .map(|dir| binary_in(dir, os))
        .find(|path| fs::metadata(path).is_ok_and(|m| m.is_file()))
}

fn remove_other_versions(current: &str) {
    for dir in server_dirs().iter().filter(|dir| *dir != current) {
        // Fails while another Zed window runs that version; retried on the next update.
        fs::remove_dir_all(dir).ok();
    }
}

impl zed::Extension for StreamerBotExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let settings = LspSettings::for_worktree(SERVER, worktree)
            .ok()
            .and_then(|settings| settings.binary);
        let (path, args) = settings
            .map(|binary| (binary.path, binary.arguments))
            .unwrap_or_default();

        let command = match path.or_else(|| worktree.which(SERVER)) {
            Some(path) => path,
            None => Self::install(id).inspect_err(|err| {
                zed::set_language_server_installation_status(id, &Status::Failed(err.clone()));
            })?,
        };
        zed::set_language_server_installation_status(id, &Status::None);

        Ok(zed::Command {
            command,
            args: args.unwrap_or_default(),
            env: worktree.shell_env(),
        })
    }

    fn language_server_initialization_options(
        &mut self,
        _id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<Value>> {
        Ok(LspSettings::for_worktree(SERVER, worktree)?.initialization_options)
    }
}

zed::register_extension!(StreamerBotExtension);
