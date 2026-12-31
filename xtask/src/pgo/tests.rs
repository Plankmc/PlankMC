use std::collections::BTreeSet;
use std::fs;

use super::*;

fn meta(sha256: &str) -> Meta {
    Meta {
        rustc: "rustc 1.0.0".to_owned(),
        target: "x86_64-unknown-linux-gnu".to_owned(),
        commit: Some("0123456789".to_owned()),
        functions: 2000,
        sha256: sha256.to_owned(),
    }
}

fn refusal(result: anyhow::Result<(Vec<u8>, Meta)>) -> String {
    format!("{:#}", result.expect_err("refused"))
}

#[test]
fn a_profile_is_read_only_with_its_description_and_the_same_compiler() {
    let folder = tempfile::tempdir().expect("folder");
    let profile = folder.path().join("plank.profdata");
    let (rustc, target) = ("rustc 1.0.0", "x86_64-unknown-linux-gnu");

    let message = refusal(load(&profile, rustc, target));
    assert!(message.contains("no profile at"), "{message}");

    fs::write(&profile, b"counts").expect("profile");
    let message = refusal(load(&profile, rustc, target));
    assert!(message.contains("no description"), "{message}");

    let described = meta(&sha256_hex(b"counts"));
    let text = serde_json::to_string(&described).expect("json");
    fs::write(meta_path(&profile), text).expect("description");
    let (data, read) = load(&profile, rustc, target).expect("usable");
    assert_eq!((data.as_slice(), read), (b"counts".as_slice(), described));

    let message = refusal(load(&profile, "rustc 1.0.1", target));
    assert!(message.contains("another compiler"), "{message}");
    let message = refusal(load(&profile, rustc, "x86_64-pc-windows-msvc"));
    assert!(message.contains("another system"), "{message}");

    fs::write(&profile, b"other counts").expect("changed");
    let message = refusal(load(&profile, rustc, target));
    assert!(message.contains("not the file"), "{message}");
}

#[test]
fn both_warnings_name_the_function() {
    assert_eq!(
        unmatched_function(
            "warning: a.0-cgu.0: no profile data available for function _Rone Hash = 1 up to 0"
        ),
        Some("_Rone")
    );
    assert_eq!(
        unmatched_function(
            "warning: a.0-cgu.0: function control flow change detected (hash mismatch) _Rtwo Hash = 2"
        ),
        Some("_Rtwo")
    );
    assert_eq!(unmatched_function("warning: unused variable"), None);
}

#[test]
fn a_profile_with_too_many_functions_without_a_record_is_refused() {
    let names = |count: usize| -> BTreeSet<String> { (0..count).map(|i| i.to_string()).collect() };
    check_unmatched(&names(20), 2000).expect("at the limit");
    let message = format!(
        "{:#}",
        check_unmatched(&names(21), 2000).expect_err("above")
    );
    assert!(message.contains("21 functions"), "{message}");
}
