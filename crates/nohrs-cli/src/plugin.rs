//! `plugin`: the terminal side of the plugin system.
//!
//! For Total Commander plugins (P0–P3) [`probe`], [`view`] and [`fs`] load a
//! native plugin through the same bridge the file workspace uses and print
//! what it has to say (the P0 milestone is checked with `probe`).
//!
//! For native WASM plugins (P4) the module also owns the developer workflow
//! on [`Command::New`] / [`Command::Build`] / [`Command::Test`] / [`Command::Dev`]:
//! scaffolding a Rust content plugin from the built-in template
//! ([`scaffold`]), compiling it for `wasm32-wasip2` and loading it through
//! `nohrs_plugin_host` to print its detect string, fields and values
//! ([`component`]). `noh plugin dev` builds the plugin and registers it in
//! `plugins.toml` for the app to load (hot reload is not implemented yet).
//!
//! Installed packages and lightweight repositories live in [`package`]:
//! `install` and `update` accept local `.lfp` files and `https://` URLs
//! (downloaded with the system `curl`), `update --check` reports available
//! versions without writing anything, and `repo` / `search` /
//! `install --repo` use TOML `index.toml` repositories. See
//! `nohrs_plugin_package::{fetch, repository}` for the shared building blocks.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use nohrs_plugins::PluginState;
use nohrs_plugins::content::{
    ContentProvider, FieldDef, FieldKind, FieldResult, FieldValue, SortOrder, Substitute,
};
use nohrs_plugins::pe::{self, Machine};
use nohrs_plugins::tc::{
    TcContentPlugin, TcFsPlugin, TcOptions, TcViewerPlugin, Timeouts, ViewerWindowSetup,
};
use nohrs_plugins::viewer::ViewOptions;

mod component;
mod package;
mod scaffold;

/// What can be asked about a plugin.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Load a content plugin in a bridge process and print its fields and,
    /// for a file, its values.
    Probe(ProbeArgs),
    /// Open a viewer plugin's window for a file in a bridge process (P2).
    View(ViewArgs),
    /// List a directory of a file system plugin in a bridge process (P3-a).
    Fs(FsArgs),
    /// Create a new WASM plugin from the built-in template (P4: Rust content
    /// and viewer templates; `--kind fs` is not available yet).
    New(NewArgs),
    /// Build a WASM plugin with Cargo for `wasm32-wasip2` and copy the
    /// component to `<dir>/dist/<id>.wasm`.
    Build(BuildArgs),
    /// Load a built WASM content plugin the way the app does and print its
    /// detect string, fields and their values for a file.
    Test(TestArgs),
    /// Build a content plugin and register its directory as a `[[wasm]]`
    /// entry in `plugins.toml` for LumaFiles to load.
    Dev(DevArgs),
    /// Build a content plugin and pack `plugin.toml` + `component.wasm` and
    /// friends into a `<id>-<version>.lfp` zip, always with SHA-256 checksums
    /// and optionally signed with `--sign <PRIVATE_KEY>`.
    Pack(PackArgs),
    /// Verify a `.lfp` package's checksums and signature, then install it into
    /// the plugins folder and register it. The package is a local file, an
    /// `https://` URL, or (with `--repo`) a plugin id looked up in a
    /// configured repository.
    Install(InstallArgs),
    /// List the native WASM plugins in `plugins.toml`, with the installed
    /// package metadata (version, source, package SHA-256, signature) for
    /// plugins installed from an `.lfp`.
    List(ListArgs),
    /// Uninstall a plugin that was installed from an `.lfp`: take it out of
    /// `plugins.toml`, remove its managed install folder and metadata, and
    /// keep its data and cache unless `--purge` is given.
    Uninstall(UninstallArgs),
    /// Update an installed plugin to a newer `.lfp` package (from `--from` or
    /// from its recorded local or `https://` source), keeping the replaced
    /// version as one rollback backup. With `--check`, only report which
    /// installed plugins have an update available.
    Update(UpdateArgs),
    /// Roll an installed plugin back to the version kept by its last update.
    Rollback(RollbackArgs),
    /// Manage plugin repositories: add, list, remove and refresh (fetch and
    /// validate) the `index.toml` sources used by `search` and `install
    /// --repo`.
    Repo(RepoArgs),
    /// Search the configured plugin repositories for plugins matching a
    /// query (all entries when no query is given).
    Search(SearchArgs),
    /// Generate an Ed25519 publisher key pair: a private seed file and the
    /// public key file to hand out and trust.
    Keygen(KeygenArgs),
    /// Verify an `.lfp` package's checksums and signature without installing.
    Verify(VerifyArgs),
    /// Trust a publisher's Ed25519 public key in `trusted-keys.toml`.
    Trust(TrustArgs),
    /// Stop trusting a publisher key (fingerprint, unique prefix or name).
    Untrust(UntrustArgs),
    /// List the publisher keys trusted in `trusted-keys.toml`.
    Keys(KeysArgs),
    /// Load a built WASM viewer plugin the way the app does and print the
    /// document it renders for a file.
    TestView(TestArgs),
    /// Load a built WASM filesystem plugin and print its root, capabilities
    /// and a directory listing.
    TestFs(TestFsArgs),
}

/// [`Command::Probe`]'s arguments.
#[derive(Args, Debug)]
pub struct ProbeArgs {
    /// The plugin: a 64-bit Total Commander content plugin (.wdx64).
    #[arg(value_name = "DLL")]
    pub dll: PathBuf,
    /// Also ask for the value of every field for this file.
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    /// The bridge program, when it is not the one beside `noh`.
    #[arg(long, value_name = "EXE")]
    pub bridge: Option<PathBuf>,
    /// Where plugins keep their settings. They are told about
    /// `<DIR>\\wincmd.ini`; by default the config folder's `plugins\\tc`.
    #[arg(long, value_name = "DIR")]
    pub ini_dir: Option<PathBuf>,
    /// End the bridge process once the plugin is loaded, to show it coming
    /// back with a new one on the next call.
    #[arg(long)]
    pub kill_bridge: bool,
}

/// [`Command::View`]'s arguments.
#[derive(Args, Debug)]
pub struct ViewArgs {
    /// The plugin: a 64-bit Total Commander viewer plugin (.wlx64).
    #[arg(value_name = "DLL")]
    pub dll: PathBuf,
    /// The file or folder to show.
    #[arg(long, value_name = "FILE")]
    pub file: PathBuf,
    /// How many seconds to keep the viewer window open before closing it; it
    /// can also be closed by hand at any time. 0 closes it as soon as it
    /// opened (a quick check that a window is made).
    #[arg(long, value_name = "SECONDS", default_value_t = 6)]
    pub seconds: u64,
    /// The window that owns the viewer window (an HWND, decimal), when it
    /// should stay above one.
    #[arg(long, value_name = "HWND")]
    pub owner: Option<u64>,
    /// The bridge program, when it is not the one beside `noh`.
    #[arg(long, value_name = "EXE")]
    pub bridge: Option<PathBuf>,
    /// Where plugins keep their settings. They are told about
    /// `<DIR>\\wincmd.ini`; by default the config folder's `plugins\\tc`.
    #[arg(long, value_name = "DIR")]
    pub ini_dir: Option<PathBuf>,
    /// Ask for the dark theme's show flags (`lcp_darkmode`).
    #[arg(long)]
    pub dark: bool,
}

/// [`Command::Fs`]'s arguments.
#[derive(Args, Debug)]
pub struct FsArgs {
    /// The plugin: a 64-bit Total Commander file system plugin (.wfx64).
    #[arg(value_name = "DLL")]
    pub dll: PathBuf,
    /// A directory inside the plugin: `\` for its root, `\Sub` below it. The
    /// plugin's root name is not part of the path.
    #[arg(long, value_name = "PATH", default_value = "\\")]
    pub dir: String,
    /// The bridge program, when it is not the one beside `noh`.
    #[arg(long, value_name = "EXE")]
    pub bridge: Option<PathBuf>,
    /// Where plugins keep their settings. They are told about
    /// `<DIR>\\wincmd.ini`; by default the config folder's `plugins\\tc`.
    #[arg(long, value_name = "DIR")]
    pub ini_dir: Option<PathBuf>,
}

/// The kind of plugin [`Command::New`] should scaffold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum KindArg {
    /// A content plugin: extra columns for files.
    Content,
    /// A viewer plugin: renders special file formats.
    Viewer,
    /// A file system plugin: browses a virtual or remote tree (no template yet).
    Fs,
}

/// The language of the template [`Command::New`] should write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum LangArg {
    /// Rust with wit-bindgen, built for `wasm32-wasip2` (the P4 template).
    Rust,
}

/// [`Command::New`]'s arguments.
#[derive(Args, Debug)]
pub struct NewArgs {
    /// Name of the plugin, also its directory and manifest id:
    /// 1 to 32 characters from `[a-z0-9_]`.
    #[arg(value_name = "NAME")]
    pub name: String,
    /// Which kind of plugin to scaffold. P4 ships only `content`.
    #[arg(long, value_enum, value_name = "KIND", default_value_t = KindArg::Content)]
    pub kind: KindArg,
    /// Language of the template. P4 ships only Rust.
    #[arg(long, value_enum, value_name = "LANG", default_value_t = LangArg::Rust)]
    pub lang: LangArg,
    /// Parent directory in which `<NAME>/` is created; default: the current
    /// directory. An existing directory is never overwritten.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}

/// [`Command::Build`]'s arguments.
#[derive(Args, Debug)]
pub struct BuildArgs {
    /// The plugin directory (the one holding `plugin.toml`); default: the
    /// current directory.
    #[arg(value_name = "DIR", default_value = ".")]
    pub dir: PathBuf,
}

/// [`Command::Test`]'s arguments.
#[derive(Args, Debug)]
pub struct TestArgs {
    /// The file to print the plugin's field values for.
    #[arg(long, value_name = "FILE")]
    pub file: PathBuf,
    /// The plugin directory (the one holding `plugin.toml`); default: the
    /// current directory.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// The component to load instead of the plugin's `dist/<id>.wasm` or
    /// release build.
    #[arg(long, value_name = "WASM")]
    pub wasm: Option<PathBuf>,
}

/// [`Command::Dev`]'s arguments.
#[derive(Args, Debug)]
pub struct DevArgs {
    /// The plugin directory (the one holding `plugin.toml`); default: the
    /// current directory.
    #[arg(value_name = "DIR", default_value = ".")]
    pub dir: PathBuf,
    /// The `plugins.toml` to register the plugin in; default: the active
    /// LumaFiles profile's file.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
}

/// [`Command::Pack`]'s arguments.
#[derive(Args, Debug)]
pub struct PackArgs {
    /// The plugin directory (the one holding `plugin.toml`); default: the
    /// current directory.
    #[arg(value_name = "DIR", default_value = ".")]
    pub dir: PathBuf,
    /// Directory to write `<id>-<version>.lfp` into; default: the current
    /// directory.
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
    /// Use the existing `dist/<id>.wasm` instead of building first.
    #[arg(long)]
    pub no_build: bool,
    /// Sign the package with this Ed25519 private key file (written by
    /// `noh plugin keygen`). The public key is embedded in the package.
    #[arg(long, value_name = "PRIVATE_KEY")]
    pub sign: Option<PathBuf>,
}

/// [`Command::Install`]'s arguments.
#[derive(Args, Debug)]
pub struct InstallArgs {
    /// The `.lfp` package to install: a local file, an `https://` URL, or —
    /// with `--repo <NAME>` — the id of the plugin to install from that
    /// repository.
    #[arg(value_name = "FILE_OR_ID")]
    pub file: PathBuf,
    /// Install the plugin with this id from the named configured repository
    /// (see `noh plugin repo add`) instead of from a file or URL.
    #[arg(long, value_name = "NAME")]
    pub repo: Option<String>,
    /// Where plugin packages are unpacked; default: the active profile's
    /// plugins folder.
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<PathBuf>,
    /// The `plugins.toml` to register the plugin in; default: the active
    /// profile's file.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
    /// Refuse packages that are unsigned, whose publisher key is not trusted,
    /// or whose checksums or signature do not verify.
    #[arg(long)]
    pub require_signature: bool,
    /// Trust this Ed25519 public key file for this install only; repeatable.
    /// To trust a publisher permanently use `noh plugin trust`.
    #[arg(long = "trusted-key", value_name = "PUBLIC_KEY")]
    pub trusted_key: Vec<PathBuf>,
    /// Profile config directory: `trusted-keys.toml` is read from here, and
    /// the default plugins folder and `plugins.toml` are under it. Default:
    /// the active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::List`]'s arguments.
#[derive(Args, Debug)]
pub struct ListArgs {
    /// Profile config directory: the default install folder and `plugins.toml`
    /// are under it. Default: the active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Where packages are installed; default: `<config dir>/plugins/wasm`.
    /// The installed registry is `<DIR>/installed.toml`.
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<PathBuf>,
    /// The `plugins.toml` to read; default: `<config dir>/plugins.toml`.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
}

/// [`Command::Uninstall`]'s arguments.
#[derive(Args, Debug)]
pub struct UninstallArgs {
    /// Id of the managed plugin to uninstall (as shown by `noh plugin list`).
    #[arg(value_name = "ID")]
    pub id: String,
    /// Also delete the plugin's `data/<id>` and `cache/<id>` folders; default:
    /// keep them so re-installing keeps the plugin's data.
    #[arg(long)]
    pub purge: bool,
    /// Profile config directory: the default install folder and `plugins.toml`
    /// are under it. Default: the active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Where packages are installed; default: `<config dir>/plugins/wasm`.
    /// The installed registry is `<DIR>/installed.toml`.
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<PathBuf>,
    /// The `plugins.toml` to unregister from; default:
    /// `<config dir>/plugins.toml`.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
}

/// [`Command::Update`]'s arguments.
#[derive(Args, Debug)]
pub struct UpdateArgs {
    /// Id of the installed plugin to update; with `--check` it may be omitted
    /// to check every managed plugin.
    #[arg(value_name = "ID", required_unless_present = "check")]
    pub id: Option<String>,
    /// Newer `.lfp` package to install: a local file or an `https://` URL;
    /// default: the local `.lfp` path (or `settings:<path>`) or `https://` URL
    /// recorded when the plugin was installed.
    #[arg(long, value_name = "FILE_OR_URL")]
    pub from: Option<PathBuf>,
    /// Check for an available update without installing or changing anything
    /// (no downloads are kept, the registry and install folders are not
    /// written). With `--from`, compare that local package or URL instead of
    /// the recorded source. Exits 0 when every selected plugin was checked,
    /// even if updates are available; exits 1 when any check failed.
    #[arg(long)]
    pub check: bool,
    /// Refuse packages that are unsigned, whose publisher key is not trusted,
    /// or whose checksums or signature do not verify.
    #[arg(long)]
    pub require_signature: bool,
    /// Trust this Ed25519 public key file for this update only; repeatable.
    /// To trust a publisher permanently use `noh plugin trust`.
    #[arg(long = "trusted-key", value_name = "PUBLIC_KEY")]
    pub trusted_key: Vec<PathBuf>,
    /// Profile config directory: `trusted-keys.toml` is read from here, and
    /// the default install folder and `plugins.toml` are under it. Default:
    /// the active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Where packages are installed; default: `<config dir>/plugins/wasm`.
    /// The installed registry is `<DIR>/installed.toml`.
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<PathBuf>,
    /// The `plugins.toml` whose entry (when present) must point at the managed
    /// install folder; default: `<config dir>/plugins.toml`.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
}

/// [`Command::Repo`]'s arguments.
#[derive(Args, Debug)]
pub struct RepoArgs {
    /// The repository action to run.
    #[command(subcommand)]
    pub command: RepoCommand,
}

/// Repository subcommands.
#[derive(Subcommand, Debug)]
pub enum RepoCommand {
    /// Add a repository: an `https://…/index.toml` URL, a local `index.toml`,
    /// or a directory containing `index.toml`. Names are unique; an existing
    /// name is refused until it is removed.
    Add(RepoAddArgs),
    /// List the configured repositories.
    List(RepoListArgs),
    /// Remove a configured repository by name.
    Remove(RepoRemoveArgs),
    /// Fetch and parse the configured repository indexes (or one named
    /// repository) without installing anything; exits 1 if any index cannot
    /// be loaded.
    Refresh(RepoRefreshArgs),
}

/// [`RepoCommand::Add`]'s arguments.
#[derive(Args, Debug)]
pub struct RepoAddArgs {
    /// Name to use with `--repo`, `repo remove` and `repo refresh`: 1 to 32
    /// characters from `[A-Za-z0-9_-]`, starting with a letter or digit.
    #[arg(value_name = "NAME")]
    pub name: String,
    /// An `https://…/index.toml` URL, or a local `index.toml` file or a
    /// directory that contains `index.toml`.
    #[arg(value_name = "SOURCE")]
    pub source: String,
    /// Profile config directory; the repository list is
    /// `<DIR>/plugins/repositories.toml`. Default: the active LumaFiles
    /// profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`RepoCommand::List`]'s arguments.
#[derive(Args, Debug)]
pub struct RepoListArgs {
    /// Profile config directory; the repository list is
    /// `<DIR>/plugins/repositories.toml`. Default: the active LumaFiles
    /// profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`RepoCommand::Remove`]'s arguments.
#[derive(Args, Debug)]
pub struct RepoRemoveArgs {
    /// Name of the configured repository to remove.
    #[arg(value_name = "NAME")]
    pub name: String,
    /// Profile config directory; the repository list is
    /// `<DIR>/plugins/repositories.toml`. Default: the active LumaFiles
    /// profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`RepoCommand::Refresh`]'s arguments.
#[derive(Args, Debug)]
pub struct RepoRefreshArgs {
    /// Only refresh this repository; default: every configured repository.
    #[arg(value_name = "NAME")]
    pub name: Option<String>,
    /// Profile config directory; the repository list is
    /// `<DIR>/plugins/repositories.toml`. Default: the active LumaFiles
    /// profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::Search`]'s arguments.
#[derive(Args, Debug)]
pub struct SearchArgs {
    /// Words to look for in plugin ids, names and descriptions (all words must
    /// match, case-insensitively); default: list every entry.
    #[arg(value_name = "QUERY")]
    pub query: Option<String>,
    /// Search only this configured repository.
    #[arg(long, value_name = "NAME")]
    pub repo: Option<String>,
    /// Profile config directory; the repository list is
    /// `<DIR>/plugins/repositories.toml`. Default: the active LumaFiles
    /// profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::Rollback`]'s arguments.
#[derive(Args, Debug)]
pub struct RollbackArgs {
    /// Id of the installed plugin to roll back.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Profile config directory: the default install folder and `plugins.toml`
    /// are under it. Default: the active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Where packages are installed; default: `<config dir>/plugins/wasm`.
    /// The installed registry is `<DIR>/installed.toml`.
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<PathBuf>,
    /// The `plugins.toml` whose entry (when present) must point at the managed
    /// install folder; default: `<config dir>/plugins.toml`.
    #[arg(long, value_name = "FILE")]
    pub plugins_file: Option<PathBuf>,
}

/// [`Command::Keygen`]'s arguments.
#[derive(Args, Debug)]
pub struct KeygenArgs {
    /// Where to write the private key file; the public key is written beside
    /// it with a `.pub` extension. Default: `plugin-signing.key` in the
    /// current directory.
    #[arg(long, value_name = "PRIVATE_KEY")]
    pub out: Option<PathBuf>,
    /// Overwrite an existing private/public key file.
    #[arg(long)]
    pub force: bool,
}

/// [`Command::Verify`]'s arguments.
#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// The `.lfp` package to verify.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
    /// Trust this Ed25519 public key file for this check only; repeatable.
    #[arg(long = "trusted-key", value_name = "PUBLIC_KEY")]
    pub trusted_key: Vec<PathBuf>,
    /// Profile config directory holding `trusted-keys.toml`; default: the
    /// active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Exit non-zero unless the package is signed by a trusted key.
    #[arg(long)]
    pub require_signature: bool,
}

/// [`Command::Trust`]'s arguments.
#[derive(Args, Debug)]
pub struct TrustArgs {
    /// The publisher's public key file (64 hex characters, written by
    /// `noh plugin keygen`).
    #[arg(value_name = "PUBLIC_KEY")]
    pub public_key: PathBuf,
    /// Name shown when a package signed by this key is installed; default:
    /// the public key file's stem.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Profile config directory holding `trusted-keys.toml`; default: the
    /// active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::Untrust`]'s arguments.
#[derive(Args, Debug)]
pub struct UntrustArgs {
    /// Full fingerprint, an unambiguous fingerprint prefix (at least 8 hex
    /// characters), or the exact trusted publisher name.
    #[arg(value_name = "FINGERPRINT")]
    pub fingerprint: String,
    /// Profile config directory holding `trusted-keys.toml`; default: the
    /// active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::Keys`]'s arguments.
#[derive(Args, Debug)]
pub struct KeysArgs {
    /// Profile config directory holding `trusted-keys.toml`; default: the
    /// active LumaFiles profile.
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
}

/// [`Command::TestFs`]'s arguments.
#[derive(Args, Debug)]
pub struct TestFsArgs {
    /// The plugin directory (the one holding `plugin.toml`); default: the
    /// current directory.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// The component to load instead of the plugin's `dist/<id>.wasm` or
    /// release build.
    #[arg(long, value_name = "WASM")]
    pub wasm: Option<PathBuf>,
    /// Plugin-internal path to list (`\` is the root).
    #[arg(long, value_name = "PATH", default_value = "\\")]
    pub path: String,
    /// Maximum entries per `listing.next` batch.
    #[arg(long, value_name = "N", default_value_t = 8)]
    pub max: u32,
    /// Upload a local file to this plugin-internal path with `put-file`
    /// before listing (combine with `--input`).
    #[arg(long, value_name = "PATH")]
    pub put: Option<String>,
    /// Local file whose bytes `--put` uploads.
    #[arg(long, value_name = "FILE")]
    pub input: Option<PathBuf>,
    /// Allow `--put` to replace an existing guest file (resume at `--offset`
    /// works without it).
    #[arg(long)]
    pub overwrite: bool,
    /// Download this plugin-internal path with `get-file` (after listing).
    #[arg(long, value_name = "PATH")]
    pub get: Option<String>,
    /// Where `--get` writes the downloaded bytes; without it only the size is
    /// reported.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Byte offset for `--get`/`--put` transfers (resume; default 0).
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub offset: u64,
}

/// Run a `plugin` command against the real plugin host.
pub fn run(command: &Command, output: &mut dyn Write) -> io::Result<u8> {
    match command {
        Command::Probe(args) => probe(args, output),
        Command::View(args) => view(args, output),
        Command::Fs(args) => fs(args, output),
        Command::New(args) => scaffold::new(args, output),
        Command::Build(args) => component::build(args, output),
        Command::Test(args) => component::test(args, output),
        Command::Dev(args) => component::dev(args, output),
        Command::Pack(args) => component::pack(args, output),
        Command::Install(args) => component::install(args, output),
        Command::List(args) => package::list(args, output),
        Command::Uninstall(args) => package::uninstall(args, output),
        Command::Update(args) => package::update(args, output),
        Command::Rollback(args) => package::rollback(args, output),
        Command::Repo(args) => package::repo(args, output),
        Command::Search(args) => package::search(args, output),
        Command::Keygen(args) => package::keygen(args, output),
        Command::Verify(args) => package::verify(args, output),
        Command::Trust(args) => package::trust(args, output),
        Command::Untrust(args) => package::untrust(args, output),
        Command::Keys(args) => package::keys(args, output),
        Command::TestView(args) => component::test_view(args, output),
        Command::TestFs(args) => component::test_fs(args, output),
    }
}

/// [`Command::Probe`]: what the plugin is, what it offers, and what it says
/// about a file.
pub fn probe(args: &ProbeArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dll = full(&args.dll);
    writeln!(output, "plugin    {}", dll.display())?;
    let machine = match pe::machine(&dll) {
        Ok(machine) => machine,
        Err(error) => return refused(output, &why_not_a_plugin(&error)),
    };
    writeln!(output, "built for {}", built_for(machine))?;
    if !machine.is_x64() {
        let ask = if machine == Machine::X86 {
            "; ask the plugin's author for a 64-bit build"
        } else {
            ""
        };
        return refused(output, &format!("only 64-bit plugins can be loaded{ask}"));
    }
    if !cfg!(windows) {
        return refused(output, "Total Commander plugins are loaded on Windows only");
    }
    let settings = match &args.ini_dir {
        Some(dir) => full(dir),
        None => nohrs_core::config::paths::active_config_dir()
            .join("plugins")
            .join("tc"),
    };
    if let Err(error) = std::fs::create_dir_all(&settings) {
        return refused(
            output,
            &format!("{} cannot be made: {error}", settings.display()),
        );
    }
    let plugin = TcContentPlugin::open(
        &dll,
        TcOptions {
            ini_name: settings.join("wincmd.ini"),
            bridge: args.bridge.as_deref().map(full),
            timeouts: Timeouts::default(),
        },
    );
    let plugin = match plugin {
        Ok(plugin) => plugin,
        Err(error) => return refused(output, &error.to_string()),
    };
    let started = Instant::now();
    let fields = match plugin.fields() {
        Ok(fields) => fields,
        Err(error) => return refused(output, &format!("it could not be loaded: {error}")),
    };
    writeln!(output, "loaded    in {} ms", started.elapsed().as_millis())?;
    describe_bridge(output, plugin.pid(), plugin.plugin_state())?;
    writeln!(output, "settings  {}", settings.display())?;
    writeln!(
        output,
        "detect    {}",
        plugin
            .detect_string()
            .as_deref()
            .unwrap_or("(none: every file)")
    )?;
    writeln!(output, "fields    {}", fields.len())?;
    for (index, field) in fields.iter().enumerate() {
        writeln!(output, "{}", describe_field(index, field))?;
    }

    if args.kill_bridge {
        let Some(ended) = plugin.pid() else {
            return refused(output, "there is no bridge process to end");
        };
        let status = match plugin.kill_bridge() {
            Some(status) => status,
            None => return refused(output, &format!("process {ended} was already gone")),
        };
        writeln!(
            output,
            "ended     pid {ended} ({status}), as if it had crashed"
        )?;
        describe_bridge(output, plugin.pid(), plugin.plugin_state())?;
        // The crash is booked as any other, so nothing is left of what the
        // plugin said: the fields come from the new bridge or not at all.
        let restarted = Instant::now();
        let fields = match plugin.fields() {
            Ok(fields) => fields,
            Err(error) => return refused(output, &format!("it did not come back: {error}")),
        };
        let Some(pid) = plugin.pid() else {
            return refused(output, "it answered, but there is no bridge process");
        };
        // Windows hands ids of ended processes out again at once, so this can
        // happen; it just means the restart is not shown.
        if pid == ended {
            return refused(
                output,
                "the new bridge got the same process id as the old one",
            );
        }
        writeln!(
            output,
            "restarted pid {pid} in place of pid {ended}, in {} ms, with {} fields again",
            restarted.elapsed().as_millis(),
            fields.len()
        )?;
    }

    if let Some(file) = &args.file {
        let file = full(file);
        writeln!(output, "values of {}", file.display())?;
        let mut every_value = true;
        for (index, field) in fields.iter().enumerate() {
            // The first unit as it is; the others by name, when there are any.
            let (mut shown, obtained) = value_of(&plugin, &file, index, 0);
            every_value &= obtained;
            for (unit, name) in field.units.iter().enumerate().skip(1) {
                let unit = u16::try_from(unit).unwrap_or(u16::MAX);
                let (value, obtained) = value_of(&plugin, &file, index, unit);
                every_value &= obtained;
                shown.push_str(&format!(" ; {name}: {value}"));
            }
            writeln!(
                output,
                "{}",
                format!("  {index:>3} {:<20} {shown}", field.name).trim_end()
            )?;
        }
        if !every_value {
            // The plugin loaded, but not every value could be had: the exit
            // code says so, as the help promises.
            return Ok(1);
        }
    }
    Ok(0)
}

/// The value of one field for one file, asked for the way the file workspace
/// asks: quickly first, and with time when the plugin asks to be asked again.
/// The flag says whether the value was actually obtained.
fn value_of(plugin: &TcContentPlugin, file: &Path, field: usize, unit: u16) -> (String, bool) {
    let field = u16::try_from(field).unwrap_or(u16::MAX);
    let quick = plugin.value(file, field, unit, false);
    match quick {
        FieldResult::Delayed | FieldResult::OnDemand => {
            let slow = plugin.value(file, field, unit, true);
            let shown = format!("{} -> {}", show(&quick), show(&slow));
            (shown, obtained(&slow))
        }
        other => {
            let ok = obtained(&other);
            (show(&other), ok)
        }
    }
}

/// Whether an answer is a value rather than the absence of one.
fn obtained(result: &FieldResult) -> bool {
    !matches!(
        result,
        FieldResult::Err(_)
            | FieldResult::FileError
            | FieldResult::NoSuchField
            | FieldResult::NotSupported
    )
}

fn refused(output: &mut dyn Write, why: &str) -> io::Result<u8> {
    writeln!(output, "refused   {why}")?;
    Ok(1)
}

/// Why a file's header could not be read as that of a plugin.
fn why_not_a_plugin(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => "it is too short to be a plugin".to_owned(),
        io::ErrorKind::InvalidData => "it is not a Windows executable, so not a plugin".to_owned(),
        _ => format!("it cannot be read as a plugin: {error}"),
    }
}

/// `path` as a full one, for whatever is handed to another process or written
/// out; a path that cannot be made full is written as it was given.
fn full(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A `FILETIME` — the 100-nanosecond ticks since 1601-01-01 that a plugin
/// returns for a date-time field — as a date and time in UTC.
fn file_time(ticks: u64) -> String {
    // The seconds from 1601-01-01 to 1970-01-01.
    const TO_UNIX: u64 = 11_644_473_600;
    let Some(seconds) = (ticks / 10_000_000).checked_sub(TO_UNIX) else {
        return format!("{ticks} ticks");
    };
    let (year, month, day) = civil_from_days(i64::try_from(seconds / 86_400).unwrap_or(i64::MAX));
    let clock = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        clock / 3600,
        (clock % 3600) / 60,
        clock % 60
    )
}

/// The date of a day counted from 1970-01-01, as year, month and day.
/// <http://howardhinnant.github.io/date_algorithms.html#civil.from.days>
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let counted = days + 719_468;
    let era = counted.div_euclid(146_097);
    let day_of_era = counted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_pointer = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_pointer + 2) / 5 + 1).unwrap_or(u32::MAX);
    let month = if month_pointer < 10 {
        month_pointer + 3
    } else {
        month_pointer - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        u32::try_from(month).unwrap_or(u32::MAX),
        day,
    )
}

fn built_for(machine: Machine) -> String {
    match machine {
        Machine::X64 => "x64".to_owned(),
        Machine::X86 => "x86 (32-bit)".to_owned(),
        Machine::Other(code) => format!("another architecture (machine {code:#06x})"),
    }
}

fn describe_bridge(output: &mut dyn Write, pid: Option<u32>, state: PluginState) -> io::Result<()> {
    let state = match (pid, state) {
        (Some(pid), PluginState::Ready) => format!("pid {pid}, ready"),
        (_, PluginState::Crashed { count, .. }) => {
            let times = if count == 1 { "time" } else { "times" };
            format!("none; ended unexpectedly {count} {times}")
        }
        (_, state) => format!("none; {state:?}"),
    };
    writeln!(output, "bridge    {state}")
}

/// [`Command::View`]: load a viewer plugin in a bridge process, have it open
/// its window for a file, keep the window for a while and close it.
pub fn view(args: &ViewArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dll = full(&args.dll);
    let file = full(&args.file);
    writeln!(output, "plugin    {}", dll.display())?;
    let machine = match pe::machine(&dll) {
        Ok(machine) => machine,
        Err(error) => return refused(output, &why_not_a_plugin(&error)),
    };
    writeln!(output, "built for {}", built_for(machine))?;
    if !machine.is_x64() {
        let ask = if machine == Machine::X86 {
            "; ask the plugin's author for a 64-bit build"
        } else {
            ""
        };
        return refused(output, &format!("only 64-bit plugins can be loaded{ask}"));
    }
    if !cfg!(windows) {
        return refused(output, "Total Commander plugins are loaded on Windows only");
    }
    writeln!(output, "file      {}", file.display())?;
    let settings = match &args.ini_dir {
        Some(dir) => full(dir),
        None => nohrs_core::config::paths::active_config_dir()
            .join("plugins")
            .join("tc"),
    };
    if let Err(error) = std::fs::create_dir_all(&settings) {
        return refused(
            output,
            &format!("{} cannot be made: {error}", settings.display()),
        );
    }
    let plugin = TcViewerPlugin::open(
        &dll,
        TcOptions {
            ini_name: settings.join("wincmd.ini"),
            bridge: args.bridge.as_deref().map(full),
            timeouts: Timeouts::default(),
        },
    );
    let plugin = match plugin {
        Ok(plugin) => plugin,
        Err(error) => return refused(output, &error.to_string()),
    };
    let started = Instant::now();
    // A ping starts the bridge and has it load the plugin (`LoadViewer`), so
    // a plugin that cannot be loaded is reported here rather than looking
    // like one with no detect string.
    if let Err(error) = plugin.ping() {
        return refused(output, &format!("it could not be loaded: {error}"));
    }
    writeln!(output, "loaded    in {} ms", started.elapsed().as_millis())?;
    describe_bridge(output, plugin.pid(), plugin.plugin_state())?;
    writeln!(output, "settings  {}", settings.display())?;
    writeln!(
        output,
        "detect    {}",
        plugin
            .detect_string()
            .as_deref()
            .unwrap_or("(none: every file)")
    )?;
    let options = ViewOptions {
        dark: args.dark,
        ..ViewOptions::default()
    };
    let opened = match plugin.open_window(
        &file,
        options,
        args.owner.map(|h| h as isize),
        ViewerWindowSetup::default(),
    ) {
        Ok(opened) => opened,
        Err(error) => return refused(output, &format!("it could not open a window: {error}")),
    };
    writeln!(
        output,
        "window    opened \"{}\" (hwnd {}), for {} s",
        opened.title, opened.window, args.seconds
    )?;
    output.flush()?;
    sleep_seconds(args.seconds);
    match plugin.close_window() {
        Ok(()) => writeln!(output, "window    closed")?,
        Err(error) => {
            writeln!(output, "window    could not be closed: {error}")?;
            return Ok(1);
        }
    }
    Ok(0)
}

/// [`Command::Fs`]: load a file system plugin in a bridge process, print the
/// root name it suggests and list one of its directories.
pub fn fs(args: &FsArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dll = full(&args.dll);
    let dir = if args.dir.is_empty() {
        "\\".to_owned()
    } else {
        args.dir.clone()
    };
    writeln!(output, "plugin    {}", dll.display())?;
    let machine = match pe::machine(&dll) {
        Ok(machine) => machine,
        Err(error) => return refused(output, &why_not_a_plugin(&error)),
    };
    writeln!(output, "built for {}", built_for(machine))?;
    if !machine.is_x64() {
        let ask = if machine == Machine::X86 {
            "; ask the plugin's author for a 64-bit build"
        } else {
            ""
        };
        return refused(output, &format!("only 64-bit plugins can be loaded{ask}"));
    }
    if !cfg!(windows) {
        return refused(output, "Total Commander plugins are loaded on Windows only");
    }
    writeln!(output, "listing   {dir:?}")?;
    let settings = match &args.ini_dir {
        Some(dir) => full(dir),
        None => nohrs_core::config::paths::active_config_dir()
            .join("plugins")
            .join("tc"),
    };
    if let Err(error) = std::fs::create_dir_all(&settings) {
        return refused(
            output,
            &format!("{} cannot be made: {error}", settings.display()),
        );
    }
    let plugin = TcFsPlugin::open(
        &dll,
        TcOptions {
            ini_name: settings.join("wincmd.ini"),
            bridge: args.bridge.as_deref().map(full),
            timeouts: Timeouts::default(),
        },
    );
    let plugin = match plugin {
        Ok(plugin) => plugin,
        Err(error) => return refused(output, &error.to_string()),
    };
    let started = Instant::now();
    let root = match plugin.root_name() {
        Ok(root) => root,
        Err(error) => return refused(output, &format!("it could not be loaded: {error}")),
    };
    writeln!(output, "loaded    in {} ms", started.elapsed().as_millis())?;
    describe_bridge(output, plugin.pid(), plugin.plugin_state())?;
    writeln!(output, "settings  {}", settings.display())?;
    writeln!(output, "root      {root}")?;
    let entries = match plugin.list(&dir) {
        Ok(entries) => entries,
        Err(error) => return refused(output, &format!("it could not list {dir:?}: {error}")),
    };
    writeln!(output, "entries   {}", entries.len())?;
    for entry in entries {
        let kind = if entry.attributes & 0x10 != 0 {
            "dir "
        } else {
            "file"
        };
        writeln!(output, "{kind} {:>12}  {}", entry.size, entry.name)?;
    }
    Ok(0)
}

/// Sleeps for `seconds`, in short naps: the viewer window keeps running on
/// its own thread in the bridge process meanwhile.
fn sleep_seconds(seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn describe_field(index: usize, field: &FieldDef) -> String {
    let kind = match field.kind {
        FieldKind::Int32 => "int32",
        FieldKind::Int64 => "int64",
        FieldKind::Float => "float",
        FieldKind::Date => "date",
        FieldKind::Time => "time",
        FieldKind::DateTime => "datetime",
        FieldKind::Bool => "bool",
        FieldKind::Choice => "choice",
        FieldKind::Text => "text",
        FieldKind::FullText => "fulltext",
    };
    let list = if field.kind == FieldKind::Choice {
        &field.choices
    } else {
        &field.units
    };
    // Units are padded so that what else there is to say lines up.
    let mut line = format!(
        "  {index:>3} {:<20} {kind:<10} {:<30}",
        field.name,
        list.join("|")
    );
    let flags = &field.flags;
    let mut marks = Vec::new();
    if flags.edit {
        marks.push("edit".to_owned());
    }
    if flags.field_edit {
        marks.push("field-edit".to_owned());
    }
    if flags.field_search {
        marks.push("field-search".to_owned());
    }
    if flags.search_page_only {
        marks.push("search-only".to_owned());
    }
    if let Some(substitute) = flags.substitute {
        let instead = match substitute {
            Substitute::Size => "size",
            Substitute::SizePassThrough => "size-through-plugin",
            Substitute::DateTime => "date-time",
            Substitute::Date => "date",
            Substitute::Time => "time",
            Substitute::Attributes => "attributes",
            Substitute::AttributesText => "attributes-as-text",
        };
        marks.push(format!("instead of {instead}"));
    }
    if field.sort_order == SortOrder::Descending {
        marks.push("descending".to_owned());
    }
    if !marks.is_empty() {
        line.push_str(&format!("({})", marks.join(", ")));
    }
    line.trim_end().to_owned()
}

/// One answer to a value call, in a line.
fn show(result: &FieldResult) -> String {
    match result {
        FieldResult::Value(FieldValue::Text(text) | FieldValue::FullText(text)) => text.clone(),
        FieldResult::Value(FieldValue::Float {
            value,
            text: Some(text),
        }) => {
            format!("{value} ({text})")
        }
        FieldResult::Value(FieldValue::Float { value, text: None }) => value.to_string(),
        FieldResult::Value(FieldValue::Date { year, month, day }) => {
            format!("{year:04}-{month:02}-{day:02}")
        }
        FieldResult::Value(FieldValue::Time {
            hour,
            minute,
            second,
        }) => format!("{hour:02}:{minute:02}:{second:02}"),
        FieldResult::Value(FieldValue::DateTime(ticks)) => file_time(*ticks),
        FieldResult::Value(FieldValue::Int32(value)) => value.to_string(),
        FieldResult::Value(FieldValue::Int64(value)) => value.to_string(),
        FieldResult::Value(FieldValue::Bool(value)) => value.to_string(),
        FieldResult::Empty => "(empty)".to_owned(),
        FieldResult::Delayed => "delayed".to_owned(),
        FieldResult::OnDemand => "on demand".to_owned(),
        FieldResult::NoSuchField => "no such field".to_owned(),
        FieldResult::FileError => "file error".to_owned(),
        FieldResult::NotSupported => "not supported".to_owned(),
        FieldResult::Err(error) => format!("error: {error}"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn probe_takes_a_plugin_a_file_and_where_things_are() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "probe",
                "size.wdx64",
                "--file",
                "note.txt",
                "--bridge",
                "bridge.exe",
                "--ini-dir",
                "cfg",
                "--kill-bridge",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Probe(args)),
        }) = invocation
        else {
            panic!("not a plugin probe");
        };
        assert_eq!(args.dll, PathBuf::from("size.wdx64"));
        assert_eq!(args.file.as_deref(), Some(Path::new("note.txt")));
        assert_eq!(args.bridge.as_deref(), Some(Path::new("bridge.exe")));
        assert_eq!(args.ini_dir.as_deref(), Some(Path::new("cfg")));
        assert!(args.kill_bridge);
    }

    #[test]
    fn view_takes_a_plugin_a_file_and_how_long_to_show_it() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "view",
                "charts.wlx64",
                "--file",
                "D:\\folder",
                "--seconds",
                "3",
                "--owner",
                "1234",
                "--dark",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::View(args)),
        }) = invocation
        else {
            panic!("not a plugin view");
        };
        assert_eq!(args.dll, PathBuf::from("charts.wlx64"));
        assert_eq!(args.file, PathBuf::from("D:\\folder"));
        assert_eq!(args.seconds, 3);
        assert_eq!(args.owner, Some(1234));
        assert!(args.dark);
    }

    #[test]
    fn fs_takes_a_plugin_and_a_directory_inside_it() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "fs",
                "Uninstaller64.wfx64",
                "--dir",
                "\\Programs",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Fs(args)),
        }) = invocation
        else {
            panic!("not a plugin fs");
        };
        assert_eq!(args.dll, PathBuf::from("Uninstaller64.wfx64"));
        assert_eq!(args.dir, "\\Programs");
        assert!(args.bridge.is_none());

        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "fs", "davplug.wfx64"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Fs(args)),
        }) = invocation
        else {
            panic!("not a plugin fs");
        };
        assert_eq!(args.dir, "\\");
    }

    #[test]
    fn fields_are_described_with_what_can_be_asked_of_them() {
        let field = FieldDef {
            name: "size".into(),
            kind: FieldKind::Int64,
            units: vec!["bytes".into(), "kbytes".into()],
            choices: Vec::new(),
            flags: nohrs_plugins::content::FieldFlags::default(),
            sort_order: SortOrder::Descending,
        };
        assert_eq!(
            describe_field(0, &field),
            "    0 size                 int64      bytes|kbytes                  (descending)"
        );
        // A choice lists what may be chosen, and nothing trails the line.
        assert_eq!(
            describe_field(
                12,
                &FieldDef {
                    name: "kind".into(),
                    kind: FieldKind::Choice,
                    units: Vec::new(),
                    choices: vec!["File".into(), "Folder".into()],
                    sort_order: SortOrder::Ascending,
                    ..field
                }
            ),
            "   12 kind                 choice     File|Folder"
        );
    }

    #[test]
    fn a_date_time_is_shown_as_a_date_and_time() {
        assert_eq!(
            file_time(116_444_736_000_000_000),
            "1970-01-01 00:00:00 UTC"
        );
        assert_eq!(
            file_time(130_000_000_000_000_000),
            "2012-12-14 23:06:40 UTC"
        );
        assert_eq!(
            file_time(132_962_880_000_000_000),
            "2022-05-06 05:20:00 UTC"
        );
        assert_eq!(
            file_time(133_513_920_000_000_000),
            "2024-02-03 00:00:00 UTC"
        );
        // Before 1970 there is no count of seconds to go by here.
        assert_eq!(file_time(0), "0 ticks");
    }

    #[test]
    fn a_value_is_not_obtained_when_the_plugin_refuses_it() {
        assert!(obtained(&FieldResult::Empty));
        assert!(obtained(&FieldResult::Value(FieldValue::Int64(7))));
        assert!(!obtained(&FieldResult::FileError));
        assert!(!obtained(&FieldResult::NotSupported));
        assert!(!obtained(&FieldResult::NoSuchField));
        assert!(!obtained(&FieldResult::Err(
            nohrs_plugins::PluginError::Crashed
        )));
    }

    #[test]
    fn new_takes_a_name_and_optional_kind_language_and_parent() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "new",
                "linecount",
                "--kind",
                "viewer",
                "--lang",
                "rust",
                "--dir",
                "plugins",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::New(args)),
        }) = invocation
        else {
            panic!("not a plugin new");
        };
        assert_eq!(args.name, "linecount");
        assert_eq!(args.kind, KindArg::Viewer);
        assert_eq!(args.lang, LangArg::Rust);
        assert_eq!(args.dir.as_deref(), Some(Path::new("plugins")));
    }

    #[test]
    fn new_defaults_to_a_rust_content_plugin_in_the_current_directory() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation =
            Invocation::try_parse_from(["noh", "plugin", "new", "linecount"].map(OsString::from))
                .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::New(args)),
        }) = invocation
        else {
            panic!("not a plugin new");
        };
        assert_eq!(args.name, "linecount");
        assert_eq!(args.kind, KindArg::Content);
        assert_eq!(args.lang, LangArg::Rust);
        assert!(args.dir.is_none());

        // Only the Rust template exists in P4; anything else is a usage error.
        assert!(
            Invocation::try_parse_from(
                ["noh", "plugin", "new", "demo", "--lang", "typescript"].map(OsString::from)
            )
            .is_err()
        );
        // Every kind is a valid flag value; `new` refuses viewer/fs itself
        // with a message instead of clap's generic list of values.
        for kind in ["content", "viewer", "fs"] {
            assert!(
                Invocation::try_parse_from(
                    ["noh", "plugin", "new", "demo", "--kind", kind].map(OsString::from)
                )
                .is_ok(),
                "--kind {kind} did not parse"
            );
        }
    }

    #[test]
    fn build_takes_an_optional_directory() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation =
            Invocation::try_parse_from(["noh", "plugin", "build"].map(OsString::from)).unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Build(args)),
        }) = invocation
        else {
            panic!("not a plugin build");
        };
        assert_eq!(args.dir, PathBuf::from("."));

        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "build", "plugins/linecount"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Build(args)),
        }) = invocation
        else {
            panic!("not a plugin build");
        };
        assert_eq!(args.dir, PathBuf::from("plugins/linecount"));
    }

    #[test]
    fn test_takes_a_file_and_optional_directory_and_component() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "test",
                "--file",
                "samples/hello.txt",
                "--dir",
                "plugins/linecount",
                "--wasm",
                "dist/linecount.wasm",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Test(args)),
        }) = invocation
        else {
            panic!("not a plugin test");
        };
        assert_eq!(args.file, PathBuf::from("samples/hello.txt"));
        assert_eq!(args.dir.as_deref(), Some(Path::new("plugins/linecount")));
        assert_eq!(args.wasm.as_deref(), Some(Path::new("dist/linecount.wasm")));

        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "test", "--file", "a.txt"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Test(args)),
        }) = invocation
        else {
            panic!("not a plugin test");
        };
        assert_eq!(args.file, PathBuf::from("a.txt"));
        assert!(args.dir.is_none());
        assert!(args.wasm.is_none());

        // `--file` is required.
        assert!(Invocation::try_parse_from(["noh", "plugin", "test"].map(OsString::from)).is_err());
    }

    #[test]
    fn dev_is_a_known_subcommand() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation =
            Invocation::try_parse_from(["noh", "plugin", "dev", "myplugin"].map(OsString::from))
                .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Dev(args)),
        }) = invocation
        else {
            panic!("not a plugin dev");
        };
        assert_eq!(args.dir, PathBuf::from("myplugin"));
        assert!(args.plugins_file.is_none());
    }

    #[test]
    fn installed_package_commands_take_their_documented_flags() {
        use crate::{Cli, Command as Top, Invocation};

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "list",
                "--config-dir",
                "cfg",
                "--install-dir",
                "root",
                "--plugins-file",
                "p.toml",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::List(args)),
        }) = invocation
        else {
            panic!("not a plugin list");
        };
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));
        assert_eq!(args.install_dir.as_deref(), Some(Path::new("root")));
        assert_eq!(args.plugins_file.as_deref(), Some(Path::new("p.toml")));

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "uninstall",
                "linecount",
                "--purge",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Uninstall(args)),
        }) = invocation
        else {
            panic!("not a plugin uninstall");
        };
        assert_eq!(args.id, "linecount");
        assert!(args.purge);
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));
        assert!(args.install_dir.is_none());
        assert!(args.plugins_file.is_none());

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "update",
                "linecount",
                "--from",
                "new.lfp",
                "--require-signature",
                "--trusted-key",
                "a.pub",
                "--trusted-key",
                "b.pub",
                "--config-dir",
                "cfg",
                "--install-dir",
                "root",
                "--plugins-file",
                "p.toml",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Update(args)),
        }) = invocation
        else {
            panic!("not a plugin update");
        };
        assert_eq!(args.id.as_deref(), Some("linecount"));
        assert!(!args.check);
        assert_eq!(args.from.as_deref(), Some(Path::new("new.lfp")));
        assert!(args.require_signature);
        assert_eq!(
            args.trusted_key,
            [PathBuf::from("a.pub"), PathBuf::from("b.pub")]
        );
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));
        assert_eq!(args.install_dir.as_deref(), Some(Path::new("root")));
        assert_eq!(args.plugins_file.as_deref(), Some(Path::new("p.toml")));

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "rollback",
                "linecount",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Rollback(args)),
        }) = invocation
        else {
            panic!("not a plugin rollback");
        };
        assert_eq!(args.id, "linecount");
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));
        assert!(args.install_dir.is_none());
        assert!(args.plugins_file.is_none());

        // Every one of the installed-package commands requires an id.
        for subcommand in ["uninstall", "update", "rollback"] {
            assert!(
                Invocation::try_parse_from(["noh", "plugin", subcommand].map(OsString::from))
                    .is_err(),
                "{subcommand} parsed without an id"
            );
        }
    }

    #[test]
    fn remote_install_update_check_repo_and_search_parse_their_flags() {
        use crate::{Cli, Command as Top, Invocation};

        // `install` accepts a repo lookup alongside the positional package.
        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "install",
                "linecount",
                "--repo",
                "local",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Install(args)),
        }) = invocation
        else {
            panic!("not a plugin install");
        };
        assert_eq!(args.file, PathBuf::from("linecount"));
        assert_eq!(args.repo.as_deref(), Some("local"));
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));
        assert!(!args.require_signature);

        // A plain install has no repo.
        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "install",
                "https://example.invalid/linecount-0.2.0.lfp",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Install(args)),
        }) = invocation
        else {
            panic!("not a plugin install");
        };
        assert_eq!(
            args.file,
            PathBuf::from("https://example.invalid/linecount-0.2.0.lfp")
        );
        assert!(args.repo.is_none());

        // `--check` may omit the id (check every managed plugin) and may be
        // combined with `--from`, `--require-signature` and `--trusted-key`.
        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "update", "--check", "--config-dir", "cfg"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Update(args)),
        }) = invocation
        else {
            panic!("not a plugin update --check");
        };
        assert!(args.check);
        assert!(args.id.is_none());
        assert!(args.from.is_none());
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "update",
                "linecount",
                "--check",
                "--from",
                "https://example.invalid/linecount-0.2.0.lfp",
                "--require-signature",
                "--trusted-key",
                "a.pub",
                "--install-dir",
                "root",
                "--plugins-file",
                "p.toml",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Update(args)),
        }) = invocation
        else {
            panic!("not a plugin update --check --from");
        };
        assert_eq!(args.id.as_deref(), Some("linecount"));
        assert!(args.check);
        assert_eq!(
            args.from.as_deref(),
            Some(Path::new("https://example.invalid/linecount-0.2.0.lfp"))
        );
        assert!(args.require_signature);
        assert_eq!(args.trusted_key, [PathBuf::from("a.pub")]);
        assert_eq!(args.install_dir.as_deref(), Some(Path::new("root")));
        assert_eq!(args.plugins_file.as_deref(), Some(Path::new("p.toml")));

        // Without `--check` the id is still required.
        assert!(
            Invocation::try_parse_from(["noh", "plugin", "update"].map(OsString::from)).is_err()
        );
        // `update`'s id is positional; `--check` is a flag, not a value.
        assert!(
            Invocation::try_parse_from(
                ["noh", "plugin", "update", "linecount", "--check=yes"].map(OsString::from)
            )
            .is_err()
        );

        // `repo add NAME SOURCE --config-dir DIR`.
        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "repo",
                "add",
                "local",
                "D:\\repo",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Repo(args)),
        }) = invocation
        else {
            panic!("not a plugin repo add");
        };
        let RepoCommand::Add(add) = args.command else {
            panic!("not a repo add");
        };
        assert_eq!(add.name, "local");
        assert_eq!(add.source, "D:\\repo");
        assert_eq!(add.config_dir.as_deref(), Some(Path::new("cfg")));

        // `repo list`, `repo remove NAME`, `repo refresh [NAME]`.
        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "repo", "list", "--config-dir", "cfg"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Repo(args)),
        }) = invocation
        else {
            panic!("not a plugin repo list");
        };
        let RepoCommand::List(list) = args.command else {
            panic!("not a repo list");
        };
        assert_eq!(list.config_dir.as_deref(), Some(Path::new("cfg")));

        let invocation = Invocation::try_parse_from(
            ["noh", "plugin", "repo", "remove", "local"].map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Repo(args)),
        }) = invocation
        else {
            panic!("not a plugin repo remove");
        };
        let RepoCommand::Remove(remove) = args.command else {
            panic!("not a repo remove");
        };
        assert_eq!(remove.name, "local");
        assert!(remove.config_dir.is_none());

        let invocation =
            Invocation::try_parse_from(["noh", "plugin", "repo", "refresh"].map(OsString::from))
                .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Repo(args)),
        }) = invocation
        else {
            panic!("not a plugin repo refresh");
        };
        let RepoCommand::Refresh(refresh) = args.command else {
            panic!("not a repo refresh");
        };
        assert!(refresh.name.is_none());
        assert!(refresh.config_dir.is_none());

        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "repo",
                "refresh",
                "local",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Repo(args)),
        }) = invocation
        else {
            panic!("not a plugin repo refresh NAME");
        };
        let RepoCommand::Refresh(refresh) = args.command else {
            panic!("not a repo refresh");
        };
        assert_eq!(refresh.name.as_deref(), Some("local"));
        assert_eq!(refresh.config_dir.as_deref(), Some(Path::new("cfg")));
        // Unknown repo subcommands and missing required arguments are usage errors.
        assert!(
            Invocation::try_parse_from(["noh", "plugin", "repo", "bogus"].map(OsString::from))
                .is_err()
        );
        assert!(
            Invocation::try_parse_from(
                ["noh", "plugin", "repo", "add", "onlyname"].map(OsString::from)
            )
            .is_err()
        );
        assert!(
            Invocation::try_parse_from(["noh", "plugin", "repo", "remove"].map(OsString::from))
                .is_err()
        );

        // `search [QUERY] [--repo NAME] [--config-dir DIR]`.
        let invocation = Invocation::try_parse_from(
            [
                "noh",
                "plugin",
                "search",
                "count line",
                "--repo",
                "local",
                "--config-dir",
                "cfg",
            ]
            .map(OsString::from),
        )
        .unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Search(args)),
        }) = invocation
        else {
            panic!("not a plugin search");
        };
        assert_eq!(args.query.as_deref(), Some("count line"));
        assert_eq!(args.repo.as_deref(), Some("local"));
        assert_eq!(args.config_dir.as_deref(), Some(Path::new("cfg")));

        let invocation =
            Invocation::try_parse_from(["noh", "plugin", "search"].map(OsString::from)).unwrap();
        let Invocation::Direct(Cli {
            command: Top::Plugin(Command::Search(args)),
        }) = invocation
        else {
            panic!("not a plugin search");
        };
        assert!(args.query.is_none());
        assert!(args.repo.is_none());
        assert!(args.config_dir.is_none());
    }
}
