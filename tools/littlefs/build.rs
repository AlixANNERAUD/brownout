//! Builds littlefs and the brownout C adapter from an already fetched source tree.

use std::path::Path;

fn main() {
    let source = Path::new("littlefs");
    let (lfs_c, lfs_util_c) = (source.join("lfs.c"), source.join("lfs_util.c"));
    if !lfs_c.is_file() || !lfs_util_c.is_file() {
        panic!(
            "littlefs source was not found in tools/littlefs/littlefs; fetch tag v2.11.3 first:\n\
             git -c advice.detachedHead=false clone --depth 1 --branch v2.11.3 \
             https://github.com/littlefs-project/littlefs.git tools/littlefs/littlefs"
        );
    }
    for path in [
        "c/adapter.c",
        "littlefs/lfs.c",
        "littlefs/lfs.h",
        "littlefs/lfs_util.c",
        "littlefs/lfs_util.h",
        "../../crates/brownout/include/brownout.h",
    ] {
        println!("cargo::rerun-if-changed={path}");
    }
    let build = |files: &[&Path], strict: bool| {
        let mut cc = cc::Build::new();
        cc.files(files)
            .include(source)
            .std("c99")
            .define("LFS_NO_MALLOC", None)
            .define("LFS_NO_DEBUG", None)
            .define("LFS_NO_WARN", None)
            .define("LFS_NO_ERROR", None);
        if strict {
            cc.include("../../crates/brownout/include")
                .warnings_into_errors(true);
        }
        cc
    };
    // Emit the adapter archive before littlefs so the static linker resolves `lfs_*`.
    build(&[Path::new("c/adapter.c")], true).compile("littlefs_adapter");
    build(&[&lfs_c, &lfs_util_c], false).compile("littlefs");
}
