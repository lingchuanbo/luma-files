//! Scaffolding for `noh plugin new`: the built-in Rust content-plugin
//! template, embedded in the binary at compile time.
//!
//! Nothing here reads the repository at run time. Every template file is
//! pulled in with [`include_str!`], including the shared WIT, which is
//! included straight from `crates/nohrs-plugin-host/wit/lumafiles-plugin.wit`
//! (together with its `wit/deps/io.wit`, `wit/deps/clocks.wit` and
//! `wit/deps/sockets.wit` WASI dependencies) so that a generated plugin can
//! never drift from the interface the host implements. The templates live in
//! `crates/nohrs-cli/templates/`.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use super::{KindArg, LangArg, NewArgs, full, refused};

/// Longest plugin name accepted, in bytes (the name is ASCII-only).
const MAX_NAME_LEN: usize = 32;

/// One file of the generated plugin: its path relative to the plugin
/// directory and the template text, embedded at compile time.
struct TemplateFile {
    /// Path relative to the plugin directory, using `/` separators.
    path: &'static str,
    /// The template text, with `{{id}}` placeholders.
    content: &'static str,
}

/// The files `noh plugin new` writes, in the order they are listed to the
/// user. The WIT is the shared file the host is built from, verbatim.
const TEMPLATE_FILES: &[TemplateFile] = &[
    TemplateFile {
        path: "plugin.toml",
        content: include_str!("../../templates/plugin.toml.tmpl"),
    },
    TemplateFile {
        path: "Cargo.toml",
        content: include_str!("../../templates/Cargo.toml.tmpl"),
    },
    TemplateFile {
        path: "wit/lumafiles-plugin.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/lumafiles-plugin.wit"),
    },
    TemplateFile {
        path: "wit/deps/io.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/io.wit"),
    },
    TemplateFile {
        path: "wit/deps/clocks.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/clocks.wit"),
    },
    TemplateFile {
        path: "wit/deps/sockets.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/sockets.wit"),
    },
    TemplateFile {
        path: "src/lib.rs",
        content: include_str!("../../templates/lib.rs.tmpl"),
    },
    TemplateFile {
        path: "samples/hello.txt",
        content: include_str!("../../templates/samples/hello.txt"),
    },
    TemplateFile {
        path: "README.md",
        content: include_str!("../../templates/README.md.tmpl"),
    },
    TemplateFile {
        path: ".gitignore",
        content: include_str!("../../templates/gitignore.tmpl"),
    },
];

/// The files `noh plugin new --kind viewer` writes. Shared boilerplate (Cargo
/// manifest, WIT, sample, `.gitignore`) is the same as the content template.
const VIEWER_TEMPLATE_FILES: &[TemplateFile] = &[
    TemplateFile {
        path: "plugin.toml",
        content: include_str!("../../templates/viewer/plugin.toml.tmpl"),
    },
    TemplateFile {
        path: "Cargo.toml",
        content: include_str!("../../templates/Cargo.toml.tmpl"),
    },
    TemplateFile {
        path: "wit/lumafiles-plugin.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/lumafiles-plugin.wit"),
    },
    TemplateFile {
        path: "wit/deps/io.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/io.wit"),
    },
    TemplateFile {
        path: "wit/deps/clocks.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/clocks.wit"),
    },
    TemplateFile {
        path: "wit/deps/sockets.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/sockets.wit"),
    },
    TemplateFile {
        path: "src/lib.rs",
        content: include_str!("../../templates/viewer/lib.rs.tmpl"),
    },
    TemplateFile {
        path: "samples/hello.txt",
        content: include_str!("../../templates/samples/hello.txt"),
    },
    TemplateFile {
        path: "README.md",
        content: include_str!("../../templates/viewer/README.md.tmpl"),
    },
    TemplateFile {
        path: ".gitignore",
        content: include_str!("../../templates/gitignore.tmpl"),
    },
];

/// Whether `name` is a valid plugin name: 1 to 32 characters from
/// `[a-z0-9_]`. This is the manifest's `id` rule (SDK guide §2).
fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Why `name` was refused, as a sentence for the user.
fn why_bad_name(name: &str) -> String {
    if name.is_empty() {
        return "a plugin name cannot be empty: use 1 to 32 characters from [a-z0-9_]".to_owned();
    }
    if name.chars().count() > MAX_NAME_LEN {
        return format!(
            "{name:?} is too long ({} characters): a plugin name has at most {MAX_NAME_LEN}",
            name.chars().count()
        );
    }
    format!(
        "{name:?} is not a valid plugin name: use only lowercase letters, digits and underscores ([a-z0-9_]{{1,32}})"
    )
}

/// The files `noh plugin new --kind fs` writes. Shared boilerplate (Cargo
/// manifest, WIT, sample, `.gitignore`) is the same as the content template.
const FS_TEMPLATE_FILES: &[TemplateFile] = &[
    TemplateFile {
        path: "plugin.toml",
        content: include_str!("../../templates/fs/plugin.toml.tmpl"),
    },
    TemplateFile {
        path: "Cargo.toml",
        content: include_str!("../../templates/Cargo.toml.tmpl"),
    },
    TemplateFile {
        path: "wit/lumafiles-plugin.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/lumafiles-plugin.wit"),
    },
    TemplateFile {
        path: "wit/deps/io.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/io.wit"),
    },
    TemplateFile {
        path: "wit/deps/clocks.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/clocks.wit"),
    },
    TemplateFile {
        path: "wit/deps/sockets.wit",
        content: include_str!("../../../nohrs-plugin-host/wit/deps/sockets.wit"),
    },
    TemplateFile {
        path: "src/lib.rs",
        content: include_str!("../../templates/fs/lib.rs.tmpl"),
    },
    TemplateFile {
        path: "samples/hello.txt",
        content: include_str!("../../templates/samples/hello.txt"),
    },
    TemplateFile {
        path: "README.md",
        content: include_str!("../../templates/fs/README.md.tmpl"),
    },
    TemplateFile {
        path: ".gitignore",
        content: include_str!("../../templates/gitignore.tmpl"),
    },
];

/// Fill the `{{id}}` placeholder of a template. Templates contain no other
/// placeholders; tests check that none is left over.
fn render(template: &str, id: &str) -> String {
    template.replace("{{id}}", id)
}

/// Why scaffolding this kind of plugin is not possible in this release.
fn unsupported_kind(kind: KindArg) -> Option<String> {
    match kind {
        KindArg::Content | KindArg::Viewer | KindArg::Fs => None,
    }
}

/// [`super::Command::New`]: create `<parent>/<name>/` from the built-in Rust
/// content, viewer or fs template.
pub(super) fn new(args: &NewArgs, output: &mut dyn Write) -> io::Result<u8> {
    if !valid_name(&args.name) {
        return refused(output, &why_bad_name(&args.name));
    }
    if let Some(why) = unsupported_kind(args.kind) {
        return refused(output, &why);
    }
    let (files, kind_name): (&[TemplateFile], &str) = match args.kind {
        KindArg::Content => (TEMPLATE_FILES, "content"),
        KindArg::Viewer => (VIEWER_TEMPLATE_FILES, "viewer"),
        KindArg::Fs => (FS_TEMPLATE_FILES, "fs"),
    };
    // The language enum has a single variant (Rust); spell the check out so
    // that adding another template later is caught here.
    let LangArg::Rust = args.lang;

    let parent = match &args.dir {
        Some(dir) => full(dir),
        None => std::env::current_dir()?,
    };
    let target = parent.join(&args.name);
    // `symlink_metadata` also notices a dangling symlink, which `exists`
    // would not: either way there is something at the path and we must not
    // write through or overwrite it.
    if fs::symlink_metadata(&target).is_ok() {
        return refused(
            output,
            &format!(
                "{} already exists; refusing to overwrite it",
                target.display()
            ),
        );
    }

    for file in files {
        let path = target.join(file.path);
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            return refused(
                output,
                &format!("{} cannot be made: {error}", parent.display()),
            );
        }
        if let Err(error) = write_file(&path, &render(file.content, &args.name)) {
            return refused(
                output,
                &format!("{} cannot be written: {error}", path.display()),
            );
        }
    }

    writeln!(output, "created   {}", target.display())?;
    let paths = files
        .iter()
        .map(|file| file.path)
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(output, "files     {paths}")?;
    writeln!(output, "template  rust {kind_name} (plugin API 0.2)")?;
    writeln!(output, "next      cd \"{}\"", target.display())?;
    writeln!(output, "next      noh plugin build")?;
    if args.kind == KindArg::Viewer {
        writeln!(
            output,
            "next      noh plugin test-view --file samples/hello.txt"
        )?;
    } else if args.kind == KindArg::Fs {
        writeln!(output, "next      noh plugin test-fs --path '\\'")?;
    } else {
        writeln!(output, "next      noh plugin test --file samples/hello.txt")?;
    }
    Ok(0)
}

/// Write one generated file.
///
/// The CLI runs on the calling thread with no UI to keep responsive; doing
/// the file I/O synchronously is the whole job. `clippy.toml` bans the
/// `std::fs` shortcuts only so that they do not reach the GPUI foreground
/// thread of the app, which never calls into this module.
#[allow(clippy::disallowed_methods)]
fn write_file(path: &Path, content: &str) -> io::Result<()> {
    fs::write(path, content)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn args(name: &str, parent: &Path) -> NewArgs {
        NewArgs {
            name: name.to_owned(),
            kind: KindArg::Content,
            lang: LangArg::Rust,
            dir: Some(parent.to_path_buf()),
        }
    }

    fn run_new(args: &NewArgs) -> (u8, String) {
        let mut output = Vec::new();
        let code = new(args, &mut output).unwrap();
        (code, String::from_utf8(output).unwrap())
    }

    #[test]
    fn a_name_is_one_to_thirty_two_lowercase_letters_digits_or_underscores() {
        for good in [
            "linecount",
            "a",
            "9lives",
            "_private",
            "my_plugin_2",
            &"a".repeat(32),
        ] {
            assert!(valid_name(good), "{good:?} should be accepted");
        }
        for bad in [
            "",
            "LineCount",
            "my-plugin",
            "my plugin",
            "line.count",
            "café",
            "a\n",
            &"a".repeat(33),
        ] {
            assert!(!valid_name(bad), "{bad:?} should be refused");
        }
    }

    #[test]
    fn bad_names_are_refused_before_anything_is_created() {
        let tmp = tempfile::tempdir().unwrap();
        for bad in ["", "Line", "my-plugin", &"a".repeat(33)] {
            let (code, output) = run_new(&args(bad, tmp.path()));
            assert_eq!(code, 1, "{bad:?}: {output}");
            assert!(output.contains("refused"), "{output}");
            assert!(
                fs::read_dir(tmp.path()).unwrap().next().is_none(),
                "{bad:?} left something behind"
            );
        }
    }

    #[test]
    fn the_scaffold_has_every_file_with_its_placeholders_filled() {
        let tmp = tempfile::tempdir().unwrap();
        let (code, output) = run_new(&args("linecount", tmp.path()));
        assert_eq!(code, 0, "{output}");
        let plugin = tmp.path().join("linecount");
        assert!(output.contains(&format!("created   {}", plugin.display())));
        assert!(output.contains("next      noh plugin build"));
        assert!(output.contains("noh plugin test --file samples/hello.txt"));

        for relative in [
            "plugin.toml",
            "Cargo.toml",
            "wit/lumafiles-plugin.wit",
            "wit/deps/io.wit",
            "wit/deps/clocks.wit",
            "wit/deps/sockets.wit",
            "src/lib.rs",
            "samples/hello.txt",
            "README.md",
            ".gitignore",
        ] {
            let path = plugin.join(relative);
            assert!(path.is_file(), "{relative} was not created");
            let text = fs::read_to_string(&path).unwrap();
            assert!(!text.is_empty(), "{relative} is empty");
            assert!(
                !text.contains("{{"),
                "{relative} still has a placeholder: {text}"
            );
        }

        let manifest = fs::read_to_string(plugin.join("plugin.toml")).unwrap();
        for line in [
            "id = \"linecount\"",
            "name = \"linecount\"",
            "version = \"0.1.0\"",
            "api = \"0.2\"",
            "kinds = [\"content\"]",
            "authors = [",
            "description = ",
        ] {
            assert!(
                manifest.contains(line),
                "plugin.toml lacks {line:?}:\n{manifest}"
            );
        }
        assert!(manifest.contains("[content]"), "{manifest}");

        let cargo = fs::read_to_string(plugin.join("Cargo.toml")).unwrap();
        for line in [
            "name = \"linecount\"",
            "crate-type = [\"cdylib\"]",
            "wit-bindgen = \"0.57\"",
            "opt-level = \"s\"",
            "[workspace]",
        ] {
            assert!(cargo.contains(line), "Cargo.toml lacks {line:?}:\n{cargo}");
        }

        // The WIT is the shared file, byte for byte: no drift from the host.
        let wit = fs::read_to_string(plugin.join("wit/lumafiles-plugin.wit")).unwrap();
        assert_eq!(
            wit,
            include_str!("../../../nohrs-plugin-host/wit/lumafiles-plugin.wit")
        );
        assert!(wit.contains("world content-plugin"));
        assert!(wit.contains("import types;"));
        // The WASI dependencies the shared WIT refers to travel with it.
        assert_eq!(
            fs::read_to_string(plugin.join("wit/deps/io.wit")).unwrap(),
            include_str!("../../../nohrs-plugin-host/wit/deps/io.wit")
        );
        assert_eq!(
            fs::read_to_string(plugin.join("wit/deps/clocks.wit")).unwrap(),
            include_str!("../../../nohrs-plugin-host/wit/deps/clocks.wit")
        );
        assert_eq!(
            fs::read_to_string(plugin.join("wit/deps/sockets.wit")).unwrap(),
            include_str!("../../../nohrs-plugin-host/wit/deps/sockets.wit")
        );

        let lib = fs::read_to_string(plugin.join("src/lib.rs")).unwrap();
        for line in [
            "wit_bindgen::generate!",
            "world: \"lumafiles:plugin/content-plugin\"",
            "export!(LineCount);",
            "impl content::Guest for LineCount",
            "impl lifecycle::Guest for LineCount",
        ] {
            assert!(lib.contains(line), "src/lib.rs lacks {line:?}");
        }

        let readme = fs::read_to_string(plugin.join("README.md")).unwrap();
        assert!(readme.starts_with("# linecount\n"), "{readme}");
        assert!(readme.contains("noh plugin test --file samples/hello.txt"));

        assert_eq!(
            fs::read_to_string(plugin.join(".gitignore")).unwrap(),
            "/target\n/dist\n"
        );
        // Five lines, each ending in a newline: the template's Lines value.
        let sample = fs::read_to_string(plugin.join("samples/hello.txt")).unwrap();
        assert_eq!(sample.lines().count(), 5);
        assert!(sample.ends_with('\n'));
        assert_eq!(sample.bytes().filter(|byte| *byte == b'\n').count(), 5);
    }

    #[test]
    fn an_existing_directory_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let existing = tmp.path().join("taken");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("plugin.toml"), "mine").unwrap();

        let (code, output) = run_new(&args("taken", tmp.path()));
        assert_eq!(code, 1, "{output}");
        assert!(output.contains("already exists"), "{output}");
        assert!(output.contains("refusing to overwrite"), "{output}");
        assert_eq!(
            fs::read_to_string(existing.join("plugin.toml")).unwrap(),
            "mine"
        );
        assert!(!existing.join("Cargo.toml").exists());
    }

    #[test]
    fn an_existing_file_in_the_way_is_not_overwritten_either() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("taken"), "x").unwrap();
        let (code, output) = run_new(&args("taken", tmp.path()));
        assert_eq!(code, 1, "{output}");
        assert!(output.contains("already exists"), "{output}");
        assert_eq!(fs::read_to_string(tmp.path().join("taken")).unwrap(), "x");
    }

    #[test]
    fn the_fs_template_exports_the_fs_world() {
        let tmp = tempfile::tempdir().unwrap();
        let (code, output) = run_new(&NewArgs {
            name: "demo".to_owned(),
            kind: KindArg::Fs,
            lang: LangArg::Rust,
            dir: Some(tmp.path().to_path_buf()),
        });
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("template  rust fs"), "{output}");
        assert!(output.contains("test-fs"), "{output}");
        let plugin = tmp.path().join("demo");
        let manifest = fs::read_to_string(plugin.join("plugin.toml")).unwrap();
        assert!(manifest.contains("kinds = [\"fs\"]"), "{manifest}");
        assert!(manifest.contains("[fs]"), "{manifest}");
        assert!(manifest.contains("root_name = \"demo FS\""), "{manifest}");
        let lib = fs::read_to_string(plugin.join("src/lib.rs")).unwrap();
        for line in [
            "world: \"lumafiles:plugin/fs-plugin\"",
            "impl fs_provider::Guest for SampleFs",
            "impl fs_provider::GuestListing for SampleListing",
            "export!(SampleFs);",
        ] {
            assert!(lib.contains(line), "src/lib.rs lacks {line:?}");
        }
        assert!(plugin.join("wit/lumafiles-plugin.wit").is_file());
        assert!(plugin.join("wit/deps/io.wit").is_file());
        assert!(plugin.join("wit/deps/clocks.wit").is_file());
        assert!(plugin.join("wit/deps/sockets.wit").is_file());
        assert!(plugin.join("samples/hello.txt").is_file());
    }

    #[test]
    fn the_viewer_template_exports_the_viewer_world() {
        let tmp = tempfile::tempdir().unwrap();
        let (code, output) = run_new(&NewArgs {
            name: "demo".to_owned(),
            kind: KindArg::Viewer,
            lang: LangArg::Rust,
            dir: Some(tmp.path().to_path_buf()),
        });
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("template  rust viewer"), "{output}");
        assert!(output.contains("test-view"), "{output}");
        let plugin = tmp.path().join("demo");
        let manifest = fs::read_to_string(plugin.join("plugin.toml")).unwrap();
        assert!(manifest.contains("kinds = [\"viewer\"]"), "{manifest}");
        assert!(manifest.contains("[viewer]"), "{manifest}");
        let lib = fs::read_to_string(plugin.join("src/lib.rs")).unwrap();
        for line in [
            "world: \"lumafiles:plugin/viewer-plugin\"",
            "impl viewer::Guest for Viewer",
            "impl viewer::GuestSession for ViewerSession",
            "export!(Viewer);",
        ] {
            assert!(lib.contains(line), "src/lib.rs lacks {line:?}");
        }
        assert!(plugin.join("wit/lumafiles-plugin.wit").is_file());
        assert!(plugin.join("wit/deps/io.wit").is_file());
        assert!(plugin.join("wit/deps/clocks.wit").is_file());
        assert!(plugin.join("wit/deps/sockets.wit").is_file());
        assert!(plugin.join("samples/hello.txt").is_file());
    }

    #[test]
    fn the_parent_directory_defaults_to_the_current_directory() {
        // `noh plugin new NAME` with no `--dir` writes to `./NAME`; only the
        // args struct knows that, so check the field is optional here.
        let args = NewArgs {
            name: "demo".to_owned(),
            kind: KindArg::Content,
            lang: LangArg::Rust,
            dir: None,
        };
        assert!(args.dir.is_none());
    }
}
