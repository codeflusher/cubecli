//! clap command tree — the full cubecli surface.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

mod tuning;
pub use tuning::TuneCommand;

#[derive(Debug, Parser)]
#[command(
    name = "cubecli",
    version,
    about = "Create, configure, run, and maintain Minecraft servers"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check the environment: docker, WSL, java, daemon, current project
    Doctor,
    /// Create a new server project in an empty directory (TUI wizard)
    Create {
        /// Project directory (defaults to the current directory)
        path: Option<PathBuf>,
        /// Skip the wizard and accept defaults (non-interactive)
        #[arg(long)]
        yes: bool,
        /// With --yes (or --from-pack): server core (vanilla|paper|purpur|fabric|neoforge|forge)
        #[arg(long)]
        core: Option<String>,
        /// With --yes (or --from-pack): Minecraft version
        #[arg(long)]
        mc_version: Option<String>,
        /// Create from a modpack file (.cubepack.json, CurseForge zip, .mrpack) or a modrinth.com modpack URL — implies --yes
        #[arg(long)]
        from_pack: Option<PathBuf>,
    },
    /// Configure Java runtimes and addon sources
    Setup {
        #[command(subcommand)]
        command: SetupCommand,
    },
    /// Manage the background daemon (backups, restart policies, update checks)
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Manage the server project in the current directory (or nearest parent)
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Serve typed project tools over Model Context Protocol (stdio)
    Mcp {
        /// Root of the server project
        #[arg(long)]
        project: PathBuf,
        /// Expose reviewed tuning commits and project configuration writes
        #[arg(long)]
        allow_write: bool,
        /// Enable a separately scoped optional capability
        #[arg(long, value_enum)]
        allow: Vec<McpScope>,
    },
    /// Utilities that work outside a cubecli project
    Tools {
        #[command(subcommand)]
        command: ToolsCommand,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum McpScope {
    ServerControl,
}

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    /// Export a modlist from the mod jars in the current directory (foreign modpack)
    ExportModlist {
        /// Base64-encode the whole modlist (single line)
        #[arg(long)]
        base64: bool,
        /// Write the modlist to this file instead of stdout
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Exclude client-only mods (server-side metadata from the source)
        #[arg(long)]
        server_only: bool,
        /// Addon source to identify jars against (modrinth|curseforge)
        #[arg(long)]
        mod_source: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SetupCommand {
    /// List discovered Java runtimes (owned, sdkman, system)
    Java {
        #[command(subcommand)]
        command: Option<SetupJavaCommand>,
    },
    /// Store the CurseForge REST API key
    Curseforge {
        /// The key (prompted for interactively when omitted)
        key: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SetupJavaCommand {
    /// Download a JDK (Adoptium Temurin) into ~/.cubecli/jdks/<feature>
    Install {
        /// Java feature version, e.g. 21
        feature: u32,
    },
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Install and start the launchd/systemd user service
    Install,
    /// Stop and remove the service
    Uninstall,
    /// Show whether the daemon is installed and alive
    Status,
    /// Run the daemon in the foreground (this is what the service executes)
    Run {
        /// Tick interval in seconds
        #[arg(long, default_value_t = 30)]
        interval: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Browse and edit mod settings and recipes, or use the JSON subcommands
    Tune {
        /// Open a draft JSON request in the editor
        #[arg(short = 'i', long = "input")]
        input: Option<PathBuf>,
        #[command(subcommand)]
        command: Option<TuneCommand>,
    },
    /// Overview of the project (core, version, runtime state, backups)
    Status,
    /// Start the server
    Start,
    /// Stop the server (always honored, regardless of restart policy)
    Stop,
    /// Restart the server
    Restart,
    /// Print or follow server logs
    Logs {
        #[arg(short = 'f', long)]
        follow: bool,
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
    },
    /// Interactive server console (RCON)
    Console,
    /// List installed addons (plugins + mods)
    AddonList {
        /// Also check the addon source for newer versions
        #[arg(long)]
        outdated: bool,
    },
    /// Install an addon: <mod|plugin|datapack|server-resource-pack>:<slug>[@version].
    /// With no argument, opens the interactive search & install TUI.
    Install {
        /// The addon to install, e.g. `mod:sodium` (omitted: search TUI)
        addon: Option<String>,
        /// Override the source for this install (modrinth|curseforge)
        #[arg(long)]
        source: Option<String>,
    },
    /// Remove an installed addon by slug
    Uninstall { slug: String },
    /// Manage the whitelist (applied live via RCON while the server runs)
    Whitelist {
        #[command(subcommand)]
        command: PlayerListCommand,
    },
    /// Manage operators (ops)
    Op {
        #[command(subcommand)]
        command: PlayerListCommand,
    },
    /// Upgrade the server core to the latest build (optionally bump MC version)
    Upgrade {
        /// Only check whether an upgrade exists
        #[arg(long)]
        check: bool,
        /// Also move to this Minecraft version
        #[arg(long)]
        mc_version: Option<String>,
    },
    /// Get or set project configuration (no argument lists all keys)
    Config {
        /// `key` to read, or `key=value` to set
        key_value: Option<String>,
    },
    /// Manage world saves
    Saves {
        #[command(subcommand)]
        command: SavesCommand,
    },
    /// Export a docker-compose.yaml for this project
    Compose,
    /// Export the installed mods as a portable modlist
    ExportModlist {
        /// Base64-encode the whole modlist (single line)
        #[arg(long)]
        base64: bool,
        /// Write the modlist to this file instead of stdout
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Exclude client-only mods (checks the addon source per mod)
        #[arg(long)]
        server_only: bool,
        /// Source used for the server-side check (modrinth|curseforge)
        #[arg(long)]
        mod_source: Option<String>,
    },
    /// Import mods from a modlist (inline text, or a file path with -i)
    ImportModlist {
        /// Modlist text, a file path with -i (base64 with --base64)
        input: Option<String>,
        /// Treat INPUT as a file path
        #[arg(short = 'i', long)]
        input_file: bool,
        /// Decode INPUT as base64 first
        #[arg(long)]
        base64: bool,
    },
    /// Export the installed mods as a modpack (cubecli JSON or Modrinth .mrpack)
    ExportModpack {
        /// Write to this file (default <slug>.cubepack.json or <slug>.mrpack)
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Pack format: own (cubecli JSON) or mrpack (Modrinth)
        #[arg(long)]
        format: Option<String>,
    },
    /// Update an existing Modrinth pack, including dependencies and server overrides
    UpdateModpack {
        /// New .mrpack or Modrinth modpack URL
        pack: PathBuf,
        /// Original .mrpack for projects created before pack tracking
        #[arg(long)]
        previous: Option<PathBuf>,
        /// Show changes without downloading mods or modifying the project
        #[arg(long)]
        dry_run: bool,
    },
    /// Import a modpack: cubecli JSON, CurseForge zip, Modrinth .mrpack, or a modrinth.com modpack URL
    ImportModpack {
        /// Path to the pack file, or a modrinth.com/modpack/<slug> URL
        pack: PathBuf,
        /// List what would be installed without touching the project (offline)
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum PlayerListCommand {
    /// Add player(s): UUIDs resolve via Mojang, or live via RCON on a
    /// running server
    Add {
        /// Minecraft username(s)
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Remove player(s)
    Remove { names: Vec<String> },
    /// Show the configured players
    List,
}

#[derive(Debug, Subcommand)]
pub enum SavesCommand {
    /// Back up the current server state to backups/<slug>-<timestamp>.zip
    Backup,
    /// List stored backups
    List,
    /// Restore a backup (TUI picker when no id is given)
    Restore {
        /// Backup id (timestamp part of the filename)
        id: Option<String>,
        /// Back up the current state first without asking
        #[arg(long)]
        yes: bool,
    },
}
