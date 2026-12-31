use super::*;

fn entries(program: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = [
        "THIRD_PARTY_NOTICES.md",
        "LICENSE",
        "plank.example.toml",
        "README.txt",
        "THIRD_PARTY_LICENSES.txt",
        "RUST-LIBRARY-COPYRIGHT.html",
    ]
    .into_iter()
    .map(|name| text_entry(name, name.as_bytes().to_vec()))
    .collect();
    entries.push(Entry {
        name: program.to_owned(),
        data: b"program".to_vec(),
        executable: true,
    });
    entries
}

#[test]
fn archive_names_follow_the_system() {
    let linux = Target::from_triple("x86_64-unknown-linux-gnu").unwrap();
    let windows = Target::from_triple("x86_64-pc-windows-msvc").unwrap();
    assert_eq!(linux.archive("1.0.0"), "plank-1.0.0-linux-x86_64.tar.gz");
    assert_eq!(windows.archive("1.0.0"), "plank-1.0.0-windows-x86_64.zip");
    assert!(Target::from_triple("aarch64-apple-darwin").is_err());
}

#[test]
fn only_the_expected_files_are_packed() {
    check_names(&entries("plank"), "plank").unwrap();
    let mut extra = entries("plank");
    extra.push(text_entry("mojang_26.3.jar", Vec::new()));
    assert!(check_names(&extra, "plank").is_err());
    let mut short = entries("plank");
    short.retain(|entry| entry.name != "LICENSE");
    assert!(check_names(&short, "plank").is_err());
}

#[test]
fn a_tar_is_sorted_keeps_the_executable_bit_and_is_the_same_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a.tar.gz"), dir.path().join("b.tar.gz"));
    write_archive(&first, "top", entries("plank"), System::Linux).unwrap();
    let mut reversed = entries("plank");
    reversed.reverse();
    write_archive(&second, "top", reversed, System::Linux).unwrap();
    assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(File::open(&first).unwrap()));
    let listed: Vec<(String, u32, u64)> = tar
        .entries()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let header = entry.header();
            (
                entry.path().unwrap().to_string_lossy().into_owned(),
                header.mode().unwrap(),
                header.mtime().unwrap(),
            )
        })
        .collect();
    let names: Vec<&str> = listed.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "top/LICENSE",
            "top/README.txt",
            "top/RUST-LIBRARY-COPYRIGHT.html",
            "top/THIRD_PARTY_LICENSES.txt",
            "top/THIRD_PARTY_NOTICES.md",
            "top/plank",
            "top/plank.example.toml",
        ]
    );
    assert!(listed.iter().all(|(name, mode, time)| {
        *time == 0 && *mode == if name == "top/plank" { 0o755 } else { 0o644 }
    }));
}

#[test]
fn a_zip_is_sorted_and_is_the_same_twice_and_sums_name_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plank-1.0.0-windows-x86_64.zip");
    write_archive(&path, "top", entries("plank.exe"), System::Windows).unwrap();
    let first = fs::read(&path).unwrap();
    write_archive(&path, "top", entries("plank.exe"), System::Windows).unwrap();
    assert_eq!(first, fs::read(&path).unwrap());
    let mut zip = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
    let names: Vec<String> = (0..zip.len())
        .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    assert!(names.is_sorted(), "{names:?}");
    for i in 0..zip.len() {
        let time = zip.by_index(i).unwrap().last_modified();
        assert_eq!(time, Some(zip::DateTime::default()));
    }
    assert_eq!(names.len(), 7);
    fs::write(dir.path().join("unrelated.zip"), b"x").unwrap();
    let sums = write_sums(dir.path(), "1.0.0").unwrap();
    assert_eq!(sums.lines().count(), 1, "{sums}");
    assert!(
        sums.ends_with("  plank-1.0.0-windows-x86_64.zip\n"),
        "{sums}"
    );
}

fn linked(name: &str, directory: &Path) -> Linked {
    Linked {
        name: name.to_owned(),
        version: "1.2.3".to_owned(),
        licence: "MIT".to_owned(),
        directory: directory.to_path_buf(),
        licence_file: None,
    }
}

#[test]
fn a_crate_without_a_licence_text_fails_unless_one_was_reviewed() {
    let dir = tempfile::tempdir().unwrap();
    let reviewed = dir.path().join("reviewed");
    let with = dir.path().join("with");
    let without = dir.path().join("without");
    for path in [&reviewed, &with.join("vendored"), &without.join("src")] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(with.join("LICENSE-MIT"), "outer text\r\n").unwrap();
    fs::write(with.join("vendored/COPYING"), "inner text").unwrap();
    // A source file is no licence text.
    fs::write(without.join("src/license.rs"), "code").unwrap();
    let crates = [linked("with", &with), linked("without", &without)];
    let error = licence_document(&crates, &reviewed, "triple").unwrap_err();
    assert!(error.to_string().contains("without 1.2.3"), "{error}");
    assert!(!error.to_string().contains("with 1.2.3"), "{error}");

    fs::write(reviewed.join("without-1.2.3.txt"), "standard text").unwrap();
    let document = licence_document(&crates, &reviewed, "triple").unwrap();
    for part in [
        "with 1.2.3\nLicence: MIT",
        "--- LICENSE-MIT ---\n\nouter text\n",
        "--- vendored/COPYING ---\n\ninner text\n",
        "standard text",
    ] {
        assert!(document.contains(part), "{part:?} in {document}");
    }
    assert!(!document.contains('\r'));
}

#[test]
fn every_file_of_a_licence_folder_is_a_text_and_a_reviewed_one_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let reviewed = dir.path().join("reviewed");
    let root = dir.path().join("crate");
    for path in [
        &reviewed,
        &root.join(".licenses"),
        &root.join("src/licenses"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(root.join("LICENSE"), "see .licenses").unwrap();
    fs::write(root.join(".licenses/Someone-MIT"), "someone's terms").unwrap();
    fs::write(root.join(".licenses/Other-Apache"), "other terms").unwrap();
    fs::write(root.join("src/licenses/mod.rs"), "code").unwrap();
    fs::write(reviewed.join("crate-1.2.3.txt"), "added by review").unwrap();
    let crates = [linked("crate", &root)];
    let document = licence_document(&crates, &reviewed, "triple").unwrap();
    for part in [
        "see .licenses",
        "--- .licenses/Someone-MIT ---\n\nsomeone's terms\n",
        "--- .licenses/Other-Apache ---\n\nother terms\n",
        "added by review",
    ] {
        assert!(document.contains(part), "{part:?} in {document}");
    }
    assert!(!document.contains("mod.rs"), "{document}");

    fs::write(root.join(".licenses/Empty-MIT"), " \n").unwrap();
    let error = licence_document(&crates, &reviewed, "triple").unwrap_err();
    assert!(error.to_string().contains("Empty-MIT"), "{error}");
}

/// The workspace's own tree: procedural macros and build dependencies are not linked in.
#[test]
fn only_what_the_program_links_is_listed() {
    let root = util::workspace_root();
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(&root)
        .other_options(vec!["--locked".to_owned()])
        .exec()
        .unwrap();
    let target = Target::from_triple("x86_64-unknown-linux-gnu").unwrap();
    let crates = linked_crates(&root, &metadata, &target).unwrap();
    let has = |name: &str| crates.iter().any(|linked| linked.name == name);
    assert!(has("serde") && has("tokio"));
    // `serde_derive` is a procedural macro, `syn` its dependency and `cc` a build dependency.
    for name in ["serde_derive", "syn", "cc", "tempfile"] {
        assert!(!has(name), "{name} is listed");
    }
}

#[test]
fn a_flag_with_a_space_stays_one_shell_word() {
    assert_eq!(shell_quoted("a b=c"), "'a b=c'");
    assert_eq!(shell_quoted("it's"), r"'it'\''s'");
}

#[test]
fn a_build_directory_in_the_program_is_found() {
    let remaps = [Remap {
        from: PathBuf::from("/home/builder"),
        to: "/build-home",
    }];
    check_paths(
        b"\0/cargo/registry/src/x.rs\0/home/build\0",
        &remaps,
        System::Linux,
    )
    .unwrap();
    let error =
        check_paths(b"\0\x01/home/builder/.cargo/x.rs\0", &remaps, System::Linux).unwrap_err();
    assert!(
        error.to_string().contains("/home/builder/.cargo/x.rs"),
        "{error}"
    );

    let remaps = [Remap {
        from: PathBuf::from(r"C:\Users\builder"),
        to: "/build-home",
    }];
    for program in [&br"..c:\users\BUILDER\a.rs"[..], b"..C:/Users/builder/a.rs"] {
        assert!(check_paths(program, &remaps, System::Windows).is_err());
    }
}

#[test]
fn the_search_finds_the_first_place() {
    assert_eq!(find(b"aaab", b"aab", false), Some(1));
    assert_eq!(find(b"abc", b"abcd", false), None);
    assert_eq!(find(b"abc", b"", false), None);
    assert_eq!(find(b"xABc", b"abc", true), Some(1));
    assert_eq!(find(b"xABc", b"abc", false), None);
}

#[test]
fn the_most_specific_directory_is_remapped_last() {
    let remaps = remaps(
        Path::new("/a/repository"),
        Path::new("/a/repository/target"),
    );
    let lengths: Vec<usize> = remaps.iter().map(|r| r.from.as_os_str().len()).collect();
    assert!(lengths.is_sorted(), "{remaps:?}");
    assert!(remaps.iter().any(|r| r.to == "/plank"));
}

#[test]
fn a_dll_of_the_visual_cpp_runtime_is_refused() {
    check_no_vc_runtime(b"KERNEL32.dll\0ntdll.dll\0").unwrap();
    for dll in ["VCRUNTIME140.dll", "vcruntime140_1.dll", "MSVCP140.dll"] {
        assert!(check_no_vc_runtime(dll.as_bytes()).is_err(), "{dll}");
    }
}

/// The test binary is itself a glibc program.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn the_glibc_version_is_read_from_the_elf_file() {
    let program = fs::read(std::env::current_exe().unwrap()).unwrap();
    let version = highest_glibc(&program).unwrap();
    assert!(version.starts_with("2."), "{version}");
    assert!(highest_glibc(b"MZ").is_err());
}

#[test]
fn the_tag_is_the_version_with_a_v() {
    check_tag("v1.0.0", "1.0.0").unwrap();
    assert!(check_tag("1.0.0", "1.0.0").is_err());
    assert!(check_tag("v1.0.1", "1.0.0").is_err());
}

#[test]
fn the_packed_readme_has_no_placeholder_left() {
    let template = fs::read_to_string(util::workspace_root().join("packaging/README.txt")).unwrap();
    for program in ["plank", "plank.exe"] {
        let text = readme(&template, "1.0.0", "Some system.", program).unwrap();
        assert!(text.contains("1.0.0") && text.contains("Some system."));
    }
    assert!(readme("{unknown}", "1.0.0", "x", "plank").is_err());
}

#[test]
fn the_commit_is_nine_digits_and_says_when_the_tree_changed() {
    let head = "0123456789abcdef0123456789abcdef01234567\n";
    assert_eq!(commit_name(head, ""), "012345678");
    assert_eq!(commit_name(head, " M Cargo.toml\n"), "012345678-dirty");
}

#[test]
fn a_source_archive_has_no_commit_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let named = std::env::var("PLANK_COMMIT")
        .ok()
        .filter(|commit| !commit.is_empty());
    assert_eq!(source_commit(dir.path()).unwrap(), named);
}

#[test]
fn without_a_profile_the_compiler_flags_are_those_of_the_release() {
    let remaps = [Remap {
        from: PathBuf::from("/src"),
        to: "/plank",
    }];
    let flags = |system, pgo| -> Vec<String> {
        rustflags(system, &remaps, pgo)
            .into_iter()
            .map(|flag| flag.into_string().unwrap())
            .collect()
    };
    let linux = ["--remap-path-prefix=/src=/plank"];
    assert_eq!(flags(System::Linux, Pgo::Off), linux);
    assert_eq!(
        flags(System::Windows, Pgo::Off),
        [
            linux[0],
            "-Ctarget-feature=+crt-static",
            "-Clink-arg=/PDBALTPATH:%_PDB%"
        ]
    );
    assert_eq!(
        flags(System::Linux, Pgo::Generate(Path::new("/counts"))),
        [linux[0], "-Cprofile-generate=/counts"]
    );
    assert_eq!(
        flags(System::Linux, Pgo::Use(Path::new("/a.profdata"), 1)),
        [
            linux[0],
            "-Cprofile-use=/a.profdata",
            "-Cllvm-args=-pgo-warn-missing-function"
        ]
    );
}
