//! The host-side native-plugin commands: `noh plugin build`, `test` and `dev`.
//!
//! `build` compiles a plugin directory with Cargo for `wasm32-wasip2` and
//! copies the component into `dist/`. `test` loads the component through
//! `nohrs_plugin_host` — the same library the app uses — and prints what it
//! says about one file, using scratch data and cache directories under the
//! plugin's own `target/verify/` so the real LumaFiles profile is never
//! touched.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::{Arc, Mutex};

use nohrs_plugin_host::{
    ContentPlugin, HostError, HostOptions, PluginManifest, ViewerOptions, WasmDocument,
    WasmFieldDef, WasmFieldFlags, WasmFieldResult, WasmFieldValue, WasmFsPlugin, WasmViewer,
};
use nohrs_plugin_package::{
    PackageEntry, SigningKey, unpack_package, verify_package, write_package,
};

use super::package::{
    add_trusted_keys, config_dir, describe_checksums, describe_signature, load_trust,
    refuse_not_trusted, resolve_install_candidate, verify_repository_sha256, warn_untrusted,
    write_download_line,
};
use super::{BuildArgs, DevArgs, InstallArgs, PackArgs, TestArgs, TestFsArgs, full, refused};

/// The file stem Cargo gives the artifact of a package: `-` becomes `_`.
fn artifact_stem(name: &str) -> String {
    name.replace('-', "_")
}

/// The `[package] name` declared in `<dir>/Cargo.toml`, when it can be read.
///
/// The manifest's `id` and the crate's package name are normally the same
/// (the template makes them so), but nothing forces that: a plugin can keep
/// its id while its crate is named differently. Reading the package name
/// lets `build` and `test` find the artifact Cargo actually emits.
fn cargo_package_name(dir: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(dir.join("Cargo.toml"))
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            in_package = header.trim_end_matches(']').trim() == "package";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "name" {
            continue;
        }
        let value = value.trim();
        let name = value.strip_prefix('"')?.split('"').next()?;
        if !name.is_empty() {
            return Some(name.to_owned());
        }
    }
    None
}

/// The directory Cargo writes the release component into.
fn release_dir(dir: &Path) -> PathBuf {
    dir.join("target").join("wasm32-wasip2").join("release")
}

/// Where the `wasm32-wasip2` release build of `dir` is expected: Cargo names
/// the artifact after the package (or `[lib]`) name, with `-` normalised to
/// `_`; the plugin id is tried as well in case the two differ.
fn release_wasm_candidates(dir: &Path, id: &str) -> Vec<PathBuf> {
    let release = release_dir(dir);
    let mut stems: Vec<String> = Vec::new();
    if let Some(package) = cargo_package_name(dir) {
        stems.push(artifact_stem(&package));
    }
    let id_stem = artifact_stem(id);
    if !stems.contains(&id_stem) {
        stems.push(id_stem);
    }
    stems
        .into_iter()
        .map(|stem| release.join(format!("{stem}.wasm")))
        .collect()
}

/// The `.wasm` files directly in the release directory (not in `deps/`).
fn release_wasms(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(release_dir(dir)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "wasm"))
        .collect()
}

/// The component produced by the last build in `dir`.
///
/// Tries the expected artifact names first; a plugin whose `[lib] name`
/// differs from its package name is still found when the release directory
/// holds exactly one `.wasm` at its top level.
fn locate_release_wasm(dir: &Path, id: &str) -> Result<PathBuf, String> {
    let candidates = release_wasm_candidates(dir, id);
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return Ok(found.clone());
    }
    let mut found = release_wasms(dir);
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    let looked = candidates
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "no component was produced for `{id}`: looked for {looked}"
    ))
}

/// The component `noh plugin test` should load: `--wasm` when given (as a
/// path relative to the current directory), otherwise `dist/<id>.wasm`,
/// otherwise the release build in `target/wasm32-wasip2/release/`.
fn locate_component(dir: &Path, id: &str, wasm: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(wasm) = wasm {
        let path = full(wasm);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "the component {} does not exist or is not a file",
            path.display()
        ));
    }
    let dist = dir.join("dist").join(format!("{id}.wasm"));
    if dist.is_file() {
        return Ok(dist);
    }
    match locate_release_wasm(dir, id) {
        Ok(path) => Ok(path),
        Err(error) => Err(format!(
            "{error} (and {} is missing); run `noh plugin build` first or pass --wasm <WASM>",
            dist.display()
        )),
    }
}

/// [`super::Command::Build`]: `cargo build --target wasm32-wasip2 --release`
/// in the plugin directory, then copy the component to `<dir>/dist/<id>.wasm`.
pub(super) fn build(args: &BuildArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dir = full(&args.dir);
    let manifest = match PluginManifest::load(&dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            return refused(
                output,
                &format!("{} is not a plugin directory: {error}", dir.display()),
            );
        }
    };
    let id = manifest.id.clone();
    writeln!(output, "plugin    {id} {}", manifest.version)?;
    writeln!(output, "dir       {}", dir.display())?;
    writeln!(
        output,
        "building  cargo build --target wasm32-wasip2 --release"
    )?;
    // Flush what we printed so far before Cargo writes straight to the
    // terminal (`stdio` is inherited, not captured).
    output.flush()?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = match Process::new(&cargo)
        .args(["build", "--target", "wasm32-wasip2", "--release"])
        .current_dir(&dir)
        .status()
    {
        Ok(status) => status,
        Err(error) => {
            return refused(output, &format!("cargo could not be started: {error}"));
        }
    };
    if !status.success() {
        // Propagate Cargo's exit code so scripts see the same failure.
        writeln!(output, "failed    cargo build {status}")?;
        return Ok(status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .filter(|code| *code != 0)
            .unwrap_or(1));
    }

    let built = match locate_release_wasm(&dir, &id) {
        Ok(path) => path,
        Err(why) => return refused(output, &why),
    };
    let dist_dir = dir.join("dist");
    if let Err(error) = std::fs::create_dir_all(&dist_dir) {
        return refused(
            output,
            &format!("{} cannot be made: {error}", dist_dir.display()),
        );
    }
    let dist = dist_dir.join(format!("{id}.wasm"));
    if let Err(error) = std::fs::copy(&built, &dist) {
        return refused(
            output,
            &format!(
                "{} cannot be copied to {}: {error}",
                built.display(),
                dist.display()
            ),
        );
    }
    let bytes = std::fs::metadata(&dist).map(|meta| meta.len()).unwrap_or(0);
    writeln!(output, "built     {}", built.display())?;
    writeln!(output, "dist      {} ({bytes} bytes)", dist.display())?;
    writeln!(output, "next      noh plugin test --file samples/hello.txt")?;
    Ok(0)
}

/// [`super::Command::Test`]: load a built content plugin through the host
/// and print its detect string, its fields and the value of each for a file.
pub(super) fn test(args: &TestArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dir = match &args.dir {
        Some(dir) => full(dir),
        None => std::env::current_dir()?,
    };
    let manifest = match PluginManifest::load(&dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            return refused(
                output,
                &format!("{} is not a plugin directory: {error}", dir.display()),
            );
        }
    };
    let id = manifest.id.clone();
    let wasm = match locate_component(&dir, &id, args.wasm.as_deref()) {
        Ok(path) => path,
        Err(why) => return refused(output, &why),
    };
    let file = full(&args.file);
    if !file.is_file() {
        return refused(
            output,
            &format!("{} does not exist or is not a file", file.display()),
        );
    }

    // Data and cache live under the plugin's own `target/verify/`, never in
    // the user's real LumaFiles profile: `noh plugin test` is a scratch run.
    let scratch = dir.join("target").join("verify").join("p4-data").join(&id);
    let data_dir = scratch.join("data");
    let cache_dir = scratch.join("cache");
    // `[content] detect` in the manifest overrides the component's own
    // detect-string when present and non-empty (SDK guide §2).
    let detect_override = manifest
        .content
        .detect
        .clone()
        .filter(|text| !text.is_empty());

    writeln!(
        output,
        "plugin    {id} {} (api {})",
        manifest.version, manifest.api
    )?;
    writeln!(output, "manifest  {}", dir.join("plugin.toml").display())?;
    writeln!(output, "wasm      {}", wasm.display())?;
    writeln!(output, "file      {}", file.display())?;
    writeln!(output, "data      {}", data_dir.display())?;
    writeln!(output, "cache     {}", cache_dir.display())?;

    let options = HostOptions {
        plugin_id: id.clone(),
        data_dir,
        cache_dir,
        language: "en".to_owned(),
        dark_mode: false,
        // Same 10 s watchdog as the app: a looping guest must not hang the
        // CLI forever either.
        call_timeout: Some(nohrs_plugin_host::DEFAULT_CALL_TIMEOUT),
    };
    let mut plugin = match ContentPlugin::open(manifest, &wasm, options) {
        Ok(plugin) => plugin,
        Err(error) => {
            return refused(
                output,
                &format!("{} could not be loaded: {error}", wasm.display()),
            );
        }
    };

    // An empty `[content] detect` means "no override": fall back to the
    // component's own detect-string rather than to an empty expression.
    let detect = match detect_override {
        Some(text) => text,
        None => match plugin.guest_detect_string() {
            Ok(text) => text,
            Err(error) => {
                return refused(
                    output,
                    &format!("it could not report a detect string: {error}"),
                );
            }
        },
    };
    writeln!(
        output,
        "detect    {}",
        if detect.is_empty() {
            "(none: every file)"
        } else {
            detect.as_str()
        }
    )?;

    let fields = match plugin.fields() {
        Ok(fields) => fields,
        Err(error) => return refused(output, &format!("it could not list its fields: {error}")),
    };
    writeln!(output, "fields    {}", fields.len())?;

    let mut every_value = true;
    for (index, field) in fields.iter().enumerate() {
        describe_field(output, index, field)?;
        let field_index = u32::try_from(index).unwrap_or(u32::MAX);
        // The first unit as it is; any further units by name.
        for unit in 0..field.units.len().max(1) {
            let unit_index = u32::try_from(unit).unwrap_or(u32::MAX);
            let (shown, obtained) = value_of(&mut plugin, &file, field_index, unit_index);
            every_value &= obtained;
            if unit == 0 {
                writeln!(output, "  value   {shown}")?;
            } else {
                let label = field.units.get(unit).map(String::as_str).unwrap_or("?");
                writeln!(output, "  value   [{label}] {shown}")?;
            }
        }
    }
    if !every_value {
        // The plugin loaded and listed its fields, but a value could not be
        // had: the exit code says so, as the help promises.
        return Ok(1);
    }
    Ok(0)
}

/// [`super::Command::Dev`]: builds the content/viewer plugin and registers its
/// directory as a `[[wasm]]` entry. Content columns and F3 read `plugins.toml`
/// (and notice a rebuilt `dist/<id>.wasm` by its mtime) on the next use, so a
/// rebuilt content/viewer plugin is picked up without restarting LumaFiles;
/// WASM filesystem roots are cached until the next settings save/restart.
pub(super) fn dev(args: &DevArgs, output: &mut dyn Write) -> io::Result<u8> {
    use nohrs_plugins::config as plugins_file;

    let dir = args.dir.as_path();
    let manifest = match PluginManifest::load(dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            writeln!(output, "refused   {error}")?;
            return Ok(1);
        }
    };
    if !manifest.has_kind("content") && !manifest.has_kind("viewer") {
        writeln!(
            output,
            "refused   {} is not a content or viewer plugin: the app loads only those worlds so far; try an fs plugin with `noh plugin test-fs`",
            manifest.id
        )?;
        return Ok(1);
    }
    let code = build(
        &BuildArgs {
            dir: dir.to_path_buf(),
        },
        output,
    )?;
    if code != 0 {
        return Ok(code);
    }
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let file_path = args
        .plugins_file
        .clone()
        .unwrap_or_else(nohrs_core::config::paths::plugins_file);
    let mut file = plugins_file::load(&file_path).map_err(io::Error::other)?;
    let id = manifest.id.clone();
    if let Some(existing) = file.wasm.iter_mut().find(|plugin| plugin.id == id) {
        existing.path = absolute.clone();
        existing.enabled = true;
    } else {
        file.wasm.push(plugins_file::WasmPlugin {
            id: id.clone(),
            path: absolute.clone(),
            enabled: true,
        });
    }
    plugins_file::save(&file_path, &file).map_err(io::Error::other)?;
    writeln!(
        output,
        "registered {id} -> {} in {}",
        absolute.display(),
        file_path.display()
    )?;
    writeln!(
        output,
        "note      content columns and F3 viewers pick up rebuilds; a new plugin shows up on the next column refresh, F3 or settings visit; WASM fs roots still need an app restart"
    )?;
    Ok(0)
}

/// [`super::Command::Pack`]: build (unless `--no-build`) and write a `.lfp`
/// zip with `plugin.toml`, `component.wasm`, and the optional README, LICENSE,
/// icon and `i18n/*.toml`. The shared package writer always adds
/// `META-INF/checksums.sha256`; `--sign <PRIVATE_KEY>` also adds the Ed25519
/// signature and the signer's public key.
pub(super) fn pack(args: &PackArgs, output: &mut dyn Write) -> io::Result<u8> {
    use std::io::Read as _;

    let dir = args.dir.as_path();
    let manifest = match PluginManifest::load(dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            writeln!(output, "refused   {error}")?;
            return Ok(1);
        }
    };
    if !args.no_build {
        let code = build(
            &BuildArgs {
                dir: dir.to_path_buf(),
            },
            output,
        )?;
        if code != 0 {
            return Ok(code);
        }
    }
    let wasm = dir
        .join("dist")
        .join(format!("{}.wasm", manifest.id.replace('-', "_")));
    if !wasm.is_file() {
        writeln!(
            output,
            "refused   {}: no built component; run `noh plugin build` first",
            wasm.display()
        )?;
        return Ok(1);
    }
    let signing_key = match &args.sign {
        Some(path) => {
            let path = full(path);
            match SigningKey::from_file(&path) {
                Ok(key) => Some(key),
                Err(error) => {
                    writeln!(output, "refused   {error}")?;
                    return Ok(1);
                }
            }
        }
        None => None,
    };
    let read_entry = |archive_name: &str, source: &Path| -> io::Result<PackageEntry> {
        let mut bytes = Vec::new();
        std::fs::File::open(source)?.read_to_end(&mut bytes)?;
        Ok(PackageEntry::new(archive_name, bytes))
    };
    let mut entries = vec![
        read_entry("plugin.toml", &dir.join("plugin.toml"))?,
        read_entry("component.wasm", &wasm)?,
    ];
    for optional in ["README.md", "LICENSE", "icon.png"] {
        let source = dir.join(optional);
        if source.is_file() {
            entries.push(read_entry(optional, &source)?);
        }
    }
    let i18n = dir.join("i18n");
    if i18n.is_dir() {
        let mut names: Vec<_> = std::fs::read_dir(&i18n)?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "toml")
            })
            .collect();
        names.sort();
        for source in names {
            let Some(name) = source.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            entries.push(read_entry(&format!("i18n/{name}"), &source)?);
        }
    }
    let out_dir = args.out.clone().unwrap_or_else(|| PathBuf::from("."));
    let package = out_dir.join(format!("{}-{}.lfp", manifest.id, manifest.version));
    let packed = match write_package(&package, &entries, signing_key.as_ref()) {
        Ok(packed) => packed,
        Err(error) => {
            writeln!(output, "refused   {error}")?;
            return Ok(1);
        }
    };
    writeln!(
        output,
        "packed    {} ({} bytes)",
        packed.path.display(),
        packed.size
    )?;
    writeln!(output, "entries   {}", packed.entries.join(", "))?;
    writeln!(
        output,
        "checksums {} files -> META-INF/checksums.sha256",
        packed.checksums.len()
    )?;
    match &packed.signer {
        Some(public) => writeln!(
            output,
            "signed    {} (Ed25519; v{})",
            public.fingerprint(),
            nohrs_plugin_package::PACKAGE_FORMAT_VERSION
        )?,
        None => writeln!(
            output,
            "unsigned  no publisher signature (pass --sign <PRIVATE_KEY> to sign)"
        )?,
    }
    Ok(0)
}

/// [`super::Command::Install`]: verify a `.lfp` package (checksums, and the
/// publisher signature when present), unpack it into the plugins folder and
/// register its directory as `[[wasm]]`.
///
/// Unsigned and untrusted packages still install by default, with their
/// trust status printed; `--require-signature` refuses them. A tampered or
/// malformed package is refused before anything is written, and the previous
/// plugin is left untouched.
///
/// The package may be a local `.lfp` file, an `https://` URL downloaded to a
/// temporary file through the system `curl`, or — with `--repo <NAME>` — a
/// plugin id looked up in a configured repository. A downloaded package goes
/// through exactly the same verification as a local one; the registry records
/// the URL as its `source`, and the temporary download is deleted when the
/// command returns. When the repository index lists a `sha256`, the package
/// bytes must hash to it before verification/unpacking.
pub(super) fn install(args: &InstallArgs, output: &mut dyn Write) -> io::Result<u8> {
    use nohrs_plugin_package::{
        InstalledPlugin, InstalledRegistry, backup_dir, installed_registry_path, now_unix_seconds,
        sha256_file,
    };
    use nohrs_plugins::config as plugins_file;

    let config = config_dir(args.config_dir.as_deref());
    // Resolve the package first: local path, https URL, or repository entry.
    // A remote package is downloaded into a temporary file owned by the
    // candidate, so every error path below drops it and leaves no bytes.
    let resolved = match resolve_install_candidate(args) {
        Ok(resolved) => resolved,
        Err(why) => return refused(output, &why),
    };
    let candidate = resolved.candidate;
    let repo = resolved.repo;
    if let Some(selection) = &repo {
        writeln!(
            output,
            "repo      {} {}",
            selection.repo_name, selection.repo_source
        )?;
        writeln!(
            output,
            "entry     {} {}  {}",
            selection.entry_id, selection.entry_version, selection.resolved
        )?;
    }
    write_download_line(output, &candidate)?;
    if let Some(selection) = &repo {
        match verify_repository_sha256(&candidate, selection) {
            Ok(Some(sha256)) => {
                writeln!(output, "sha256    {sha256} (matches repository index)")?;
            }
            Ok(None) => {
                writeln!(
                    output,
                    "warning   the repository index lists no sha256 for {}; the package's own checksums and signature are still verified",
                    selection.entry_id
                )?;
            }
            Err(why) => return refused(output, &why),
        }
    }

    // Trusted keys come from the profile's `trusted-keys.toml`; `--trusted-key`
    // adds keys for this install only and never writes the store.
    let mut trust = match load_trust(&config) {
        Ok(trust) => trust,
        Err(error) => return refused(output, &error),
    };
    if let Err(error) = add_trusted_keys(&mut trust, &args.trusted_key) {
        return refused(output, &error);
    }

    let summary = match verify_package(candidate.path(), &trust) {
        Ok(summary) => summary,
        Err(error) => return refused(output, &error.to_string()),
    };
    writeln!(output, "package   {}", candidate.source())?;
    writeln!(
        output,
        "plugin    {} {} (api {}; kinds: {})",
        summary.manifest.id,
        summary.manifest.version,
        summary.manifest.api,
        summary.manifest.kinds.join(", ")
    )?;
    writeln!(output, "checksums {}", describe_checksums(&summary))?;
    writeln!(output, "signature {}", describe_signature(&summary.status))?;
    warn_untrusted(output, &summary.status)?;
    if args.require_signature && !summary.status.is_trusted() {
        return refuse_not_trusted(output, &summary.status);
    }

    let install_root = full(
        &args
            .install_dir
            .clone()
            .unwrap_or_else(|| config.join("plugins").join("wasm")),
    );
    let registry_path = installed_registry_path(&install_root);
    // Read (and validate) the installed registry before touching the install
    // folder: a corrupt registry refuses the install rather than leaving a
    // plugin on disk that no command can manage. The package hash is taken
    // from the same file that was just verified, before anything is unpacked.
    let mut registry = match InstalledRegistry::load(&install_root) {
        Ok(registry) => registry,
        Err(error) => return refused(output, &error.to_string()),
    };
    let package_sha256 = match sha256_file(candidate.path()) {
        Ok(sha256) => sha256,
        Err(error) => return refused(output, &error.to_string()),
    };
    // `unpack_package` verifies again from the same bytes it writes, stages
    // beside the destination and swaps with a backup, so a failure leaves an
    // installed plugin exactly as it was.
    let installed = match unpack_package(candidate.path(), &install_root, &trust) {
        Ok(installed) => installed,
        Err(error) => return refused(output, &error.to_string()),
    };
    let final_dir = installed.final_dir;
    let manifest = installed.summary.manifest;
    let status = installed.summary.status;
    let plugins_path = args
        .plugins_file
        .clone()
        .unwrap_or_else(|| config.join("plugins.toml"));
    let mut plugins = plugins_file::load(&plugins_path).map_err(io::Error::other)?;
    if let Some(existing) = plugins
        .wasm
        .iter_mut()
        .find(|plugin| plugin.id == manifest.id)
    {
        existing.path = final_dir.clone();
        existing.enabled = true;
    } else {
        plugins.wasm.push(plugins_file::WasmPlugin {
            id: manifest.id.clone(),
            path: final_dir.clone(),
            enabled: true,
        });
    }
    plugins_file::save(&plugins_path, &plugins).map_err(io::Error::other)?;
    // Record installed-package metadata after unpack + registration. A
    // reinstall is a fresh install, not an update: any rollback point from an
    // earlier update is dropped and its backup folder removed below.
    let stale_backup = registry
        .get(&manifest.id)
        .and_then(|old| old.previous.as_ref())
        .and_then(|_| backup_dir(&install_root, &manifest.id));
    let record = InstalledPlugin::from_verified(
        &manifest.id,
        &manifest.version,
        &status,
        &final_dir,
        candidate.source().to_owned(),
        package_sha256,
        now_unix_seconds(),
    );
    registry.upsert(record);
    if let Err(error) = registry.save(&install_root) {
        writeln!(
            output,
            "refused   the plugin was unpacked and registered, but its metadata could not be recorded: {error}"
        )?;
        return Ok(1);
    }
    if let Some(path) = stale_backup {
        let _ = std::fs::remove_dir_all(path);
    }
    writeln!(
        output,
        "installed {} {} -> {}",
        manifest.id,
        manifest.version,
        final_dir.display()
    )?;
    writeln!(
        output,
        "registered {} in {}",
        manifest.id,
        plugins_path.display()
    )?;
    writeln!(
        output,
        "recorded  {} in {}",
        manifest.id,
        registry_path.display()
    )?;
    writeln!(
        output,
        "note      content columns and F3 viewers pick up the installed plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart"
    )?;
    Ok(0)
}

/// What the guest reported during one `test-fs` transfer: how many
/// `progress.report` calls it made and its last cumulative `(done, total)`.
#[derive(Default)]
struct TransferReports {
    calls: u64,
    done: u64,
    total: Option<u64>,
}

/// The progress reporter for `test-fs` transfers: records the guest's reports
/// for the summary line and never cancels (the command has no Cancel button).
fn record_reports(
    reports: &Arc<Mutex<TransferReports>>,
) -> impl FnMut(u64, Option<u64>) -> bool + Send + 'static {
    let reports = Arc::clone(reports);
    move |done, total| {
        if let Ok(mut seen) = reports.lock() {
            seen.calls += 1;
            seen.done = done;
            seen.total = total;
        }
        true
    }
}

/// Prints what a guest reported while moving a file, e.g.
/// `progress  put \big.bin: 65 reports, 1048576/1048576 bytes`.
fn write_transfer_reports(
    output: &mut dyn Write,
    verb: &str,
    remote: &str,
    reports: &Mutex<TransferReports>,
) -> io::Result<()> {
    let Ok(seen) = reports.lock() else {
        return Ok(());
    };
    let total = seen
        .total
        .map(|total| format!("/{total}"))
        .unwrap_or_default();
    writeln!(
        output,
        "progress  {verb} {remote}: {} reports, {}{total} bytes",
        seen.calls, seen.done
    )
}

/// [`super::Command::TestFs`]: load a built filesystem plugin through the
/// host and print its root name, capabilities and one listing. With `--put`
/// / `--get` it also exercises WASI-stream file transfer: `--put` uploads a
/// local file before the listing (so the uploaded entry shows up in it) and
/// `--get` downloads a guest file after the listing, optionally writing it to
/// `--out`. Transfers go through the host's progress-reporting API and print
/// a `progress` summary of the guest's byte reports after the `put` / `get`
/// line.
pub(super) fn test_fs(args: &TestFsArgs, output: &mut dyn Write) -> io::Result<u8> {
    if args.put.is_some() && args.input.is_none() {
        return refused(output, "--put needs --input <FILE>");
    }
    if args.input.is_some() && args.put.is_none() {
        return refused(output, "--input is only used with --put <PATH>");
    }
    if args.out.is_some() && args.get.is_none() {
        return refused(output, "--out is only used with --get <PATH>");
    }
    let dir = match &args.dir {
        Some(dir) => full(dir),
        None => std::env::current_dir()?,
    };
    let manifest = match PluginManifest::load(&dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            return refused(
                output,
                &format!("{} is not a plugin directory: {error}", dir.display()),
            );
        }
    };
    if !manifest.has_kind("fs") {
        return refused(
            output,
            &format!(
                "{} is not a filesystem plugin (kinds: {:?})",
                manifest.id, manifest.kinds
            ),
        );
    }
    let id = manifest.id.clone();
    let socket_rules: Vec<String> = manifest
        .permissions
        .sockets
        .iter()
        .map(ToString::to_string)
        .collect();
    let wasm = match locate_component(&dir, &id, args.wasm.as_deref()) {
        Ok(path) => path,
        Err(why) => return refused(output, &why),
    };
    let scratch = dir.join("target").join("verify").join("p4-data").join(&id);
    let mut plugin = match WasmFsPlugin::open(
        manifest,
        &wasm,
        HostOptions::new(&id, scratch.join("data"), scratch.join("cache")),
    ) {
        Ok(plugin) => plugin,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    writeln!(output, "plugin    {id} (fs)")?;
    writeln!(output, "manifest  {}", dir.join("plugin.toml").display())?;
    writeln!(output, "wasm      {}", wasm.display())?;
    writeln!(
        output,
        "sockets   {}",
        if socket_rules.is_empty() {
            "(none)".to_owned()
        } else {
            socket_rules.join(", ")
        }
    )?;
    let root = match plugin.root_name() {
        Ok(root) => root,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    writeln!(output, "root      {root}")?;
    let caps = match plugin.capabilities() {
        Ok(caps) => caps,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    let names = [
        ("get", caps.get),
        ("put", caps.put),
        ("rename", caps.rename),
        ("copy-within", caps.copy_within),
        ("delete", caps.delete),
        ("make-dir", caps.make_dir),
        ("remove-dir", caps.remove_dir),
        ("set-attrs", caps.set_attrs),
        ("set-times", caps.set_times),
        ("execute", caps.execute),
        ("resume", caps.resume),
        ("preview", caps.preview),
        ("icons", caps.icons),
    ];
    let list: Vec<&str> = names
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect();
    writeln!(
        output,
        "caps      {}",
        if list.is_empty() {
            "(none)".to_owned()
        } else {
            list.join(", ")
        }
    )?;

    // Upload first so the listing below reflects the new file. Each `noh
    // plugin test-fs` run opens a fresh guest instance, so the guest's
    // in-memory state does not outlive this command; combine `--put` and
    // `--get` in one run to see the uploaded bytes come back.
    if let Some(remote) = &args.put {
        let Some(input) = &args.input else {
            return refused(output, "--put needs --input <FILE>");
        };
        let input = full(input);
        let data = match std::fs::File::open(&input).and_then(|mut file| {
            use std::io::Read as _;
            let mut data = Vec::new();
            file.read_to_end(&mut data).map(|_| data)
        }) {
            Ok(data) => data,
            Err(error) => {
                writeln!(
                    output,
                    "error     {} cannot be read: {error}",
                    input.display()
                )?;
                return Ok(1);
            }
        };
        let reports = Arc::new(Mutex::new(TransferReports::default()));
        match plugin.put_file_with_progress(
            remote,
            &data,
            args.overwrite,
            args.offset,
            record_reports(&reports),
        ) {
            Ok(()) => {
                writeln!(
                    output,
                    "put       {remote} <- {} bytes from {} (overwrite={}, offset={})",
                    data.len(),
                    input.display(),
                    args.overwrite,
                    args.offset
                )?;
                write_transfer_reports(output, "put", remote, &reports)?;
            }
            Err(error) => {
                writeln!(output, "error     put {remote}: {error}")?;
                return Ok(1);
            }
        }
    }

    let entries = match plugin.list(&args.path, args.max) {
        Ok(entries) => entries,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    writeln!(output, "path      {}", args.path)?;
    writeln!(
        output,
        "entries   {} (batch max {})",
        entries.len(),
        args.max
    )?;
    for entry in &entries {
        let mut flags = String::new();
        let a = entry.attrs;
        if a.directory {
            flags.push('D');
        }
        if a.readonly {
            flags.push('R');
        }
        if a.hidden {
            flags.push('H');
        }
        if a.system {
            flags.push('S');
        }
        if a.archive {
            flags.push('A');
        }
        if a.symlink {
            flags.push('L');
        }
        if a.executable {
            flags.push('X');
        }
        let kind = if a.directory { "dir " } else { "file" };
        let size = entry
            .size
            .map(|size| format!("{size} B"))
            .unwrap_or_else(|| "-".to_owned());
        let modified = entry
            .modified
            .map(|timestamp| format!("modified {}", timestamp.seconds))
            .unwrap_or_default();
        writeln!(
            output,
            "  {kind} {:<16} {size:>8}  attrs {:<4} {modified}  {}",
            entry.name,
            if flags.is_empty() { "-" } else { &flags },
            entry.link_target.clone().unwrap_or_default()
        )?;
    }
    let parent = if args.path.ends_with('\\') {
        args.path.clone()
    } else {
        format!("{}\\", args.path)
    };
    let file = entries
        .iter()
        .find(|entry| !entry.is_dir())
        .map(|entry| format!("{parent}{}", entry.name));
    if let Some(path) = file {
        match plugin.execute(&path, nohrs_plugin_host::WasmFsVerb::Open) {
            Ok(result) => writeln!(output, "open      {path} -> {result:?}")?,
            Err(error) => writeln!(output, "open      {path} -> error: {error}")?,
        }
        if let Ok(Some(image)) = plugin.preview(&path, 2, 2) {
            writeln!(
                output,
                "preview   {path} -> {}x{} ({} rgba bytes)",
                image.width,
                image.height,
                image.rgba.len()
            )?;
        }
    }
    if let Ok(Some(image)) = plugin.icon("\\docs", 16) {
        writeln!(
            output,
            "icon      \\docs -> {}x{} ({} rgba bytes)",
            image.width,
            image.height,
            image.rgba.len()
        )?;
    }

    // Download after the listing so a `--get` of a default file observes the
    // same tree the listing printed.
    if let Some(remote) = &args.get {
        let reports = Arc::new(Mutex::new(TransferReports::default()));
        match plugin.get_file_with_progress(remote, args.offset, record_reports(&reports)) {
            Ok(bytes) => {
                writeln!(output, "get       {remote} -> {} bytes", bytes.len())?;
                write_transfer_reports(output, "get", remote, &reports)?;
                if let Some(out) = &args.out {
                    let out = full(out);
                    if let Some(parent) = out.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)?;
                    }
                    if let Err(error) =
                        std::fs::File::create(&out).and_then(|mut file| file.write_all(&bytes))
                    {
                        writeln!(
                            output,
                            "error     {} cannot be written: {error}",
                            out.display()
                        )?;
                        return Ok(1);
                    }
                    writeln!(
                        output,
                        "out       {} ({} bytes)",
                        out.display(),
                        bytes.len()
                    )?;
                }
            }
            Err(error) => {
                writeln!(output, "error     get {remote}: {error}")?;
                return Ok(1);
            }
        }
    }

    plugin.disconnect(&root).ok();
    plugin.shutdown();
    Ok(0)
}

/// [`super::Command::TestView`]: load a built viewer plugin through the host
/// and print the document it renders for a file.
pub(super) fn test_view(args: &TestArgs, output: &mut dyn Write) -> io::Result<u8> {
    let dir = match &args.dir {
        Some(dir) => full(dir),
        None => std::env::current_dir()?,
    };
    let manifest = match PluginManifest::load(&dir) {
        Ok(manifest) => manifest,
        Err(error) => {
            return refused(
                output,
                &format!("{} is not a plugin directory: {error}", dir.display()),
            );
        }
    };
    if !manifest.has_kind("viewer") {
        return refused(
            output,
            &format!(
                "{} is not a viewer plugin (kinds: {:?})",
                manifest.id, manifest.kinds
            ),
        );
    }
    let id = manifest.id.clone();
    let wasm = match locate_component(&dir, &id, args.wasm.as_deref()) {
        Ok(path) => path,
        Err(why) => return refused(output, &why),
    };
    let file = full(&args.file);
    if !file.is_file() {
        return refused(
            output,
            &format!("{} does not exist or is not a file", file.display()),
        );
    }
    let scratch = dir.join("target").join("verify").join("p4-data").join(&id);
    let mut viewer = match WasmViewer::open(
        manifest,
        &wasm,
        HostOptions::new(&id, scratch.join("data"), scratch.join("cache")),
    ) {
        Ok(viewer) => viewer,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    writeln!(output, "plugin    {id} (viewer)")?;
    writeln!(output, "manifest  {}", dir.join("plugin.toml").display())?;
    writeln!(output, "wasm      {}", wasm.display())?;
    writeln!(output, "file      {}", file.display())?;
    match viewer.detect_string() {
        Ok(detect) => writeln!(output, "detect    {detect}")?,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    }
    let document = match viewer.open_file(&file, ViewerOptions::default()) {
        Ok(document) => document,
        Err(error) => {
            writeln!(output, "error     {error}")?;
            return Ok(1);
        }
    };
    match &document {
        WasmDocument::Text {
            text,
            monospace,
            syntax,
        } => {
            writeln!(
                output,
                "document  text ({} lines, monospace={monospace}, syntax={})",
                text.lines().count(),
                syntax.as_deref().unwrap_or("none")
            )?;
            for line in text.lines() {
                writeln!(output, "  | {line}")?;
            }
        }
        WasmDocument::Image(image) => {
            writeln!(
                output,
                "document  image {}x{} ({} rgba bytes)",
                image.width,
                image.height,
                image.rgba.len()
            )?;
        }
        WasmDocument::Table {
            columns,
            rows,
            total_rows,
        } => {
            writeln!(
                output,
                "document  table {} columns, {} rows of {total_rows}",
                columns.len(),
                rows.len()
            )?;
            writeln!(output, "columns   {}", columns.join(" | "))?;
            for row in rows {
                writeln!(output, "  | {}", row.join(" | "))?;
            }
        }
        WasmDocument::Paged {
            page_count,
            page_width,
            page_height,
        } => {
            writeln!(
                output,
                "document  paged {page_count} pages, {page_width}x{page_height}"
            )?;
        }
    }
    viewer.shutdown();
    Ok(0)
}

/// Print the definition of one field: index, name, kind, units, choices,
/// flags and default sort order, one labelled line each.
fn describe_field(output: &mut dyn Write, index: usize, field: &WasmFieldDef) -> io::Result<()> {
    writeln!(output, "field     {index}")?;
    writeln!(output, "  name    {}", field.name)?;
    writeln!(output, "  kind    {}", field.kind.as_str())?;
    writeln!(output, "  units   {}", list_or_none(&field.units))?;
    writeln!(output, "  choices {}", list_or_none(&field.choices))?;
    writeln!(output, "  flags   {}", describe_flags(&field.flags))?;
    writeln!(
        output,
        "  sort    {}",
        if field.sort_descending {
            "descending"
        } else {
            "ascending"
        }
    )?;
    Ok(())
}

/// A list as one line, or `(none)` when it is empty.
fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".to_owned()
    } else {
        items.join(" | ")
    }
}

/// The flags of a field by their WIT names, or `(none)`.
fn describe_flags(flags: &WasmFieldFlags) -> String {
    let mut names = Vec::new();
    if flags.editable {
        names.push("editable");
    }
    if flags.slow {
        names.push("slow");
    }
    if flags.on_demand {
        names.push("on-demand");
    }
    if names.is_empty() {
        "(none)".to_owned()
    } else {
        names.join(", ")
    }
}

/// The value of one field for one file, asked for the way the file workspace
/// asks: quickly first, and with time when the plugin says the quick answer
/// would be slow or on demand. The flag says whether a value was obtained.
fn value_of(plugin: &mut ContentPlugin, file: &Path, field: u32, unit: u32) -> (String, bool) {
    let quick = plugin.get(file, field, unit, false);
    match &quick {
        Ok(WasmFieldResult::Slow | WasmFieldResult::OnDemand) => {
            let first = show_get(&quick);
            let slow = plugin.get(file, field, unit, true);
            match &slow {
                Ok(WasmFieldResult::Value(value)) => (format!("{first} -> {value}"), true),
                other => (format!("{first} -> {}", show_get(other)), obtained(other)),
            }
        }
        other => (show_get(other), obtained(other)),
    }
}

/// Whether an answer is a value (or a valid "this file has none").
fn obtained(result: &Result<WasmFieldResult, HostError>) -> bool {
    matches!(
        result,
        Ok(WasmFieldResult::Value(_) | WasmFieldResult::Empty)
    )
}

/// One answer to a `get` call, in a line.
fn show_get(result: &Result<WasmFieldResult, HostError>) -> String {
    match result {
        Ok(WasmFieldResult::Value(value)) => show_value(value),
        Ok(WasmFieldResult::Empty) => "(empty)".to_owned(),
        Ok(WasmFieldResult::Slow) => "slow".to_owned(),
        Ok(WasmFieldResult::OnDemand) => "on demand".to_owned(),
        Ok(WasmFieldResult::Unsupported) => "unsupported".to_owned(),
        Err(error) => format!("error: {error}"),
    }
}

/// A field value in a line. `WasmFieldValue` already prints ints, floats,
/// booleans, text, dates (`YYYY-MM-DD`), times (`HH:MM:SS`), UTC datetimes
/// (`YYYY-MM-DDTHH:MM:SSZ`) and choices (their index).
fn show_value(value: &WasmFieldValue) -> String {
    value.to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use nohrs_plugin_host::WasmFieldKind;

    /// A plugin directory with a Cargo.toml, for path-resolution tests.
    fn plugin_dir(tmp: &tempfile::TempDir, cargo: &str) -> PathBuf {
        let dir = tmp.path().join("linecount");
        std::fs::create_dir_all(dir.join("target/wasm32-wasip2/release")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), cargo).unwrap();
        dir
    }

    fn release_wasm(dir: &Path, stem: &str) -> PathBuf {
        let path = release_dir(dir).join(format!("{stem}.wasm"));
        std::fs::write(&path, b"wasm").unwrap();
        path
    }

    #[test]
    fn cargo_normalises_hyphens_in_artifact_names() {
        assert_eq!(artifact_stem("linecount"), "linecount");
        assert_eq!(artifact_stem("my-plugin"), "my_plugin");
    }

    #[test]
    fn the_package_name_is_read_from_the_package_table_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(
            &tmp,
            "[package]\nname = \"my-plugin\"\n\n[lib]\nname = \"ignored\"\n",
        );
        assert_eq!(cargo_package_name(&dir).as_deref(), Some("my-plugin"));
        // A `name` outside `[package]` is not the package name.
        let dir = plugin_dir(&tmp, "[lib]\nname = \"nope\"\n");
        assert_eq!(cargo_package_name(&dir), None);
    }

    #[test]
    fn test_prefers_dist_then_the_release_build() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(&tmp, "[package]\nname = \"linecount\"\n");

        // Nothing built yet: no component, and the error says where we looked.
        let error = locate_component(&dir, "linecount", None).unwrap_err();
        assert!(error.contains("dist"), "{error}");
        assert!(error.contains("linecount.wasm"), "{error}");

        // A release build is used when dist/ is missing.
        let released = release_wasm(&dir, "linecount");
        assert_eq!(locate_component(&dir, "linecount", None).unwrap(), released);

        // dist/<id>.wasm wins over the release build.
        std::fs::create_dir_all(dir.join("dist")).unwrap();
        let dist = dir.join("dist/linecount.wasm");
        std::fs::write(&dist, b"dist").unwrap();
        assert_eq!(locate_component(&dir, "linecount", None).unwrap(), dist);

        // --wasm wins over both, and is taken as given (relative to cwd).
        let other = tmp.path().join("other.wasm");
        std::fs::write(&other, b"other").unwrap();
        assert_eq!(
            locate_component(&dir, "linecount", Some(&other)).unwrap(),
            other
        );
    }

    #[test]
    fn a_missing_explicit_wasm_is_an_error_not_a_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(&tmp, "[package]\nname = \"linecount\"\n");
        release_wasm(&dir, "linecount");
        let missing = tmp.path().join("nope.wasm");
        let error = locate_component(&dir, "linecount", Some(&missing)).unwrap_err();
        assert!(error.contains("nope.wasm"), "{error}");
        assert!(error.contains("does not exist"), "{error}");
    }

    #[test]
    fn a_package_named_differently_from_the_id_is_still_found() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(&tmp, "[package]\nname = \"my-plugin\"\n");
        let released = release_wasm(&dir, "my_plugin");
        assert_eq!(locate_release_wasm(&dir, "linecount").unwrap(), released);
        assert_eq!(locate_component(&dir, "linecount", None).unwrap(), released);
    }

    #[test]
    fn a_single_unexpected_wasm_in_release_is_still_found() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(
            &tmp,
            "[package]\nname = \"demo\"\n[lib]\nname = \"custom\"\n",
        );
        let released = release_wasm(&dir, "custom");
        assert_eq!(locate_release_wasm(&dir, "linecount").unwrap(), released);
    }

    #[test]
    fn several_unexpected_wasms_are_refused_with_what_was_looked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = plugin_dir(&tmp, "[package]\nname = \"demo\"\n");
        release_wasm(&dir, "one");
        release_wasm(&dir, "two");
        let error = locate_release_wasm(&dir, "linecount").unwrap_err();
        assert!(error.contains("no component was produced"), "{error}");
        assert!(error.contains("linecount.wasm"), "{error}");
    }

    fn sample_field() -> WasmFieldDef {
        WasmFieldDef {
            name: "Lines".into(),
            kind: WasmFieldKind::Int64,
            units: Vec::new(),
            choices: Vec::new(),
            flags: WasmFieldFlags {
                editable: false,
                slow: true,
                on_demand: false,
            },
            sort_descending: true,
        }
    }

    #[test]
    fn a_field_is_described_with_index_name_kind_units_choices_flags_and_sort() {
        let mut output = Vec::new();
        describe_field(&mut output, 0, &sample_field()).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(
            text,
            "field     0\n  name    Lines\n  kind    int64\n  units   (none)\n  choices (none)\n  flags   slow\n  sort    descending\n"
        );

        let choice = WasmFieldDef {
            name: "Kind".into(),
            kind: WasmFieldKind::Choice,
            units: vec!["bytes".into(), "kbytes".into()],
            choices: vec!["File".into(), "Folder".into()],
            flags: WasmFieldFlags::default(),
            sort_descending: false,
        };
        let mut output = Vec::new();
        describe_field(&mut output, 12, &choice).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("field     12\n"), "{text}");
        assert!(text.contains("  kind    choice\n"), "{text}");
        assert!(text.contains("  units   bytes | kbytes\n"), "{text}");
        assert!(text.contains("  choices File | Folder\n"), "{text}");
        assert!(text.contains("  flags   (none)\n"), "{text}");
        assert!(text.contains("  sort    ascending\n"), "{text}");
    }

    #[test]
    fn flags_are_named_as_in_the_wit() {
        assert_eq!(describe_flags(&WasmFieldFlags::default()), "(none)");
        let all = WasmFieldFlags {
            editable: true,
            slow: true,
            on_demand: true,
        };
        assert_eq!(describe_flags(&all), "editable, slow, on-demand");
        let slow = WasmFieldFlags {
            slow: true,
            ..WasmFieldFlags::default()
        };
        assert_eq!(describe_flags(&slow), "slow");
    }

    #[test]
    fn each_kind_has_its_wit_name() {
        for (kind, name) in [
            (WasmFieldKind::Int32, "int32"),
            (WasmFieldKind::Int64, "int64"),
            (WasmFieldKind::Float, "float"),
            (WasmFieldKind::Date, "date"),
            (WasmFieldKind::Time, "time"),
            (WasmFieldKind::DateTime, "datetime"),
            (WasmFieldKind::Boolean, "boolean"),
            (WasmFieldKind::Choice, "choice"),
            (WasmFieldKind::Text, "text"),
            (WasmFieldKind::FullText, "fulltext"),
        ] {
            assert_eq!(kind.as_str(), name);
        }
    }

    #[test]
    fn a_value_answer_is_shown_as_the_value_or_as_why_there_is_none() {
        assert_eq!(show_value(&WasmFieldValue::Int(5)), "5");
        assert_eq!(show_value(&WasmFieldValue::Text("hi".into())), "hi");
        assert_eq!(show_value(&WasmFieldValue::Boolean(true)), "true");
        assert_eq!(show_value(&WasmFieldValue::Choice(2)), "2");
        assert_eq!(
            show_get(&Ok(WasmFieldResult::Value(WasmFieldValue::Int(5)))),
            "5"
        );
        assert_eq!(show_get(&Ok(WasmFieldResult::Empty)), "(empty)");
        assert_eq!(show_get(&Ok(WasmFieldResult::Slow)), "slow");
        assert_eq!(show_get(&Ok(WasmFieldResult::OnDemand)), "on demand");
        assert_eq!(show_get(&Ok(WasmFieldResult::Unsupported)), "unsupported");
        let error = Err(HostError::Plugin("boom".into()));
        // `HostError` displays its kind first: a guest error reads
        // `error: plugin error: boom`.
        assert_eq!(show_get(&error), "error: plugin error: boom");
    }

    #[test]
    fn only_a_value_or_an_empty_answer_counts_as_obtained() {
        assert!(obtained(&Ok(WasmFieldResult::Value(WasmFieldValue::Int(
            1
        )))));
        assert!(obtained(&Ok(WasmFieldResult::Empty)));
        assert!(!obtained(&Ok(WasmFieldResult::Slow)));
        assert!(!obtained(&Ok(WasmFieldResult::OnDemand)));
        assert!(!obtained(&Ok(WasmFieldResult::Unsupported)));
        assert!(!obtained(&Err(HostError::Plugin("boom".into()))));
    }

    #[test]
    fn dev_refuses_a_missing_plugin_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let mut output = Vec::new();
        let code = dev(
            &DevArgs {
                dir: scratch.path().join("nope"),
                plugins_file: None,
            },
            &mut output,
        )
        .unwrap();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(code, 1);
        assert!(text.contains("refused"), "{text}");
    }
}
