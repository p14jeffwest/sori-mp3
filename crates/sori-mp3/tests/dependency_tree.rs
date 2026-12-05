//! D-18 (D-0454): the default build must not link the encoder (GPL-3.0-only); only the
//! `encoder` feature brings it in. Checked on the resolved dependency graph with
//! `cargo tree`, the way a license checker sees it.

use std::process::Command;

fn tree(extra: &[&str]) -> String {
    let out = Command::new(env!("CARGO"))
        .args(["tree", "-p", "sori-mp3", "-e", "normal", "--prefix", "none"])
        .args(extra)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo tree");
    assert!(
        out.status.success(),
        "cargo tree: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8")
}

fn crates(tree: &str) -> Vec<&str> {
    let mut names: Vec<&str> = tree
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[test]
fn the_default_build_is_the_decoder_only() {
    for features in [
        &[][..],
        &["--no-default-features"][..],
        &["--features", "std"][..],
    ] {
        let t = tree(features);
        assert_eq!(
            crates(&t),
            ["sori-mp3", "sori-mp3-core", "sori-mp3-dec"],
            "{features:?}:\n{t}"
        );
    }
}

#[test]
fn the_encoder_feature_adds_the_encoder_and_nothing_else() {
    for features in [&["--features", "encoder"][..], &["--all-features"][..]] {
        let t = tree(features);
        assert_eq!(
            crates(&t),
            ["sori-mp3", "sori-mp3-core", "sori-mp3-dec", "sori-mp3-enc"],
            "{features:?}:\n{t}"
        );
    }
}
