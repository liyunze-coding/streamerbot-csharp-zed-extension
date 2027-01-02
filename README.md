# Streamer.bot C# for Zed

![Rust](https://img.shields.io/badge/rust-%23000000.svg?style=for-the-badge&logo=rust&logoColor=white)
![Zed](https://img.shields.io/badge/zed-%23FFFFFF.svg?style=for-the-badge&logo=zedindustries&logoColor=black)
![C#](https://img.shields.io/badge/c%23-%239179E4.svg?style=for-the-badge)
![Streamer.Bot](https://img.shields.io/badge/streamer.bot-%239D5DE6.svg?style=for-the-badge)

A [Zed](https://zed.dev) extension for writing [Streamer.bot](https://streamer.bot) C# actions with hover documentation, snippets, project scaffolding, file templates, and preprocessor folding.

It runs alongside Zed's official **C#** extension (Roslyn), which provides C# IntelliSense and autocomplete against your local Streamer.bot DLLs.

## Demo

![Zed extension demo](./media/sb-zed-demo.gif)

## Features

- **CPH Hover Documentation** — Downloads and caches C# method docs from [Streamerbot/docs](https://github.com/Streamerbot/docs) (refreshed daily) and shows descriptions, parameters, examples, and browser links when hovering over `CPH.*` methods.
- **Snippets** — 14 Streamer.bot C# snippets for arguments, global variables, logging, random numbers, Twitch chat, and action templates.
- **Project & File Scaffolding** — Create a `.csproj` referencing your local Streamer.bot installation, update `<StreamerBotPath>`, and generate C# action files via LSP code actions or the bundled CLI.
- **Preprocessor Folding** — Provides folding ranges for the `#if EXTERNAL_EDITOR` / `#else` / `#endif` blocks so files stay clean in Zed while remaining copy-pasteable into Streamer.bot.

## Requirements

- [Zed](https://zed.dev) with the **C#** extension installed (for Roslyn IntelliSense)
- [.NET SDK](https://dotnet.microsoft.com/download)
- [Rust](https://www.rust-lang.org/tools/install) (via `rustup`) if compiling from source
- A local [Streamer.bot](https://streamer.bot) installation

## Compiling and Installing in Zed

This repository contains two Rust crates:

- Root crate (`src/lib.rs`) — the Zed extension, compiled to WebAssembly (`wasm32-wasip2`).
- `server/` (`streamerbot-csharp-lsp`) — the native language server and CLI binary.

### 1. Build and install the language server

From the repository root, install the server onto your `PATH`:

```sh
cargo install --path server
```

Alternatively, build a release binary without installing it globally:

```sh
cargo build --release -p streamerbot-csharp-lsp
```

If you build without `cargo install`, point Zed at the compiled binary in your `settings.json` (see [Configuration](#configuration)).

> **Note:** To verify the WebAssembly extension builds on its own:
> ```sh
> rustup target add wasm32-wasip2
> cargo build --release --target wasm32-wasip2
> ```
> Zed compiles the WASM extension automatically when you install it as a dev extension.

### 2. Install the dev extension in Zed

1. Open Zed and run `zed: install dev extension` from the command palette (or open the Extensions view and click **Install Dev Extension**).
2. Select this repository's root folder (the folder containing `extension.toml`).

## Usage in Zed

### Creating a Streamer.bot C# project

You can initialize a `.csproj` referencing your Streamer.bot installation in either of two ways:

- **In Zed:** Open a `.cs` file in a folder without a `.csproj`, trigger code actions (`editor: toggle code actions`), and choose **Streamer.bot: Create C# project in this workspace**.
- **From the terminal:**
  ```sh
  streamerbot-csharp-lsp new-project [DIR] [--streamerbot PATH]
  ```

On Windows, the server automatically detects Streamer.bot if it is running or pinned to the Start menu / taskbar. If it cannot be detected, pass `--streamerbot PATH` (the folder containing `Streamer.bot.exe`) or set `streamerBotPath` in Zed's settings.

After creating or updating a `.csproj`, run **`editor: restart language server`** in Zed so Roslyn loads the new references.

### Creating a new C# action file

- **In Zed (code action):** Create an empty `.cs` file (e.g. `src/MyAction.cs`), open code actions, and choose **Streamer.bot: Insert C# action template**.
- **In Zed (snippet):** Type `streamer.bot-file-template` in any `.cs` file.
- **From the terminal:**
  ```sh
  streamerbot-csharp-lsp new-file "My Action" [--dir src]
  ```
  Names are converted to PascalCase class/file names (e.g. `src/MyAction.cs`). Prefix the name with `/` (e.g. `/MyAction`) to place it at the project root instead of `src/`.

### Updating the Streamer.bot install location

- **In Zed:** Open your `.csproj` file (or a `.cs` file when the path is invalid), open code actions, and select **Streamer.bot: Update referenced install location**. Save the `.csproj` first if it has unsaved changes.
- **From the terminal:**
  ```sh
  streamerbot-csharp-lsp set-path [--streamerbot PATH]
  ```

### Enabling preprocessor folding

Zed disables LSP folding ranges by default. To fold the `#if EXTERNAL_EDITOR` template blocks, add this to your Zed `settings.json`:

```json
{
  "document_folding_ranges": "on"
}
```

### Snippets

Available in C# files (`snippets/csharp.json`):

| Prefix | Description |
|---|---|
| `streamer.bot-file-template` | New Execute C# Sub-Action template |
| `init` | Add `Init()` method |
| `dispose` | Add `Dispose()` method |
| `try-get-argument` | `CPH.TryGetArg(...)` |
| `if-get-argument` | `if (CPH.TryGetArg(...))` block |
| `set-argument` | `CPH.SetArgument(...)` |
| `get-global` | `CPH.GetGlobalVar<T>(...)` |
| `set-global` | `CPH.SetGlobalVar(...)` |
| `log` | `CPH.LogDebug/Error/Warn/Info/Verbose(...)` |
| `prepended-log-methods` | Helper logging methods prefixed with class name |
| `random-int` | `CPH.Between(min, max)` |
| `random-double` | `CPH.NextDouble()` |
| `twitch-announce` | `CPH.TwitchAnnounce(...)` |
| `twitch-message` | `CPH.SendMessage(...)` |

## Configuration

All settings are optional and go in Zed's `settings.json` (`zed: open settings`):

```json
{
  "document_folding_ranges": "on",
  "lsp": {
    "streamerbot-csharp-lsp": {
      "binary": {
        "path": "C:/path/to/streamerbot-csharp-lsp.exe"
      },
      "initialization_options": {
        "streamerBotPath": "C:/path/to/Streamer.bot"
      }
    }
  }
}
```

- `binary.path` — Explicit path to `streamerbot-csharp-lsp` if it is not on your `PATH`.
- `initialization_options.streamerBotPath` — Folder containing `Streamer.bot.exe`, overriding automatic detection.

## Development & Testing

```sh
# Run unit tests
cargo test -p streamerbot-csharp-lsp

# Also test parsing against live Streamer.bot docs (requires network)
cargo test -p streamerbot-csharp-lsp -- --include-ignored

# Lint both crates
cargo clippy --target wasm32-wasip2
cargo clippy -p streamerbot-csharp-lsp --all-targets
```

GitHub release binaries for `streamerbot-csharp-lsp` are built automatically by `.github/workflows/release.yml` when pushing a `v*` tag.

## Credits

Inspired by and adapted from [FajitaOfTreason/streamer-bot-csharp](https://github.com/FajitaOfTreason/streamer-bot-csharp/) (the Streamer.bot C# extension for Visual Studio Code), including its project template, snippets, and C# documentation hover workflow.
