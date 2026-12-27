//! Compile only the Clang boundary against the selected Windows SDK.

use std::env;
use std::path::PathBuf;

/// Link release CRT objects even in developer builds to match the LLVM distribution.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // TaskDialogIndirect requires version 6 of the Windows common controls.
    println!("cargo:rustc-link-arg-bin=ucg-desktop=/MANIFEST:EMBED");
    println!(concat!(
        "cargo:rustc-link-arg-bin=ucg-desktop=/MANIFESTDEPENDENCY:type='win32' ",
        "name='Microsoft.Windows.Common-Controls' version='6.0.0.0' ",
        "processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    ));
    let sdk_root = PathBuf::from(env::var("LLVM_ROOT")?);
    let library_directory = sdk_root.join("lib");
    println!("cargo:rerun-if-env-changed=LLVM_ROOT");
    for source in ["src/semantic.rs", "native/analyze.h", "native/analyze.cpp"] {
        println!("cargo:rerun-if-changed={source}");
    }
    cxx_build::bridge("src/semantic.rs")
        .file("native/analyze.cpp")
        .include("native")
        .flag(format!("/external:I{}", sdk_root.join("include").display()))
        .flag("/external:W0")
        .std("c++17")
        .flag("/bigobj")
        .flag("/EHsc")
        .define("_ITERATOR_DEBUG_LEVEL", "0")
        .define("NDEBUG", None)
        .compile("ucg_native");

    // MSVC extracts referenced objects from these archives. Exclude unrelated tool frontends.
    println!(
        "cargo:rustc-link-search=native={}",
        library_directory.display()
    );
    let mut archives = Vec::new();
    for entry in library_directory.read_dir()? {
        let path = entry?.path();
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if path.extension().is_some_and(|extension| extension == "lib")
            && (name.starts_with("clang") || name.starts_with("LLVM"))
            && !name.starts_with("clangTidy")
            && !name.starts_with("clangd")
        {
            archives.push(name.to_owned());
        }
    }
    archives.sort();
    for archive in archives {
        println!("cargo:rustc-link-lib=static:-bundle={archive}");
    }
    for library in [
        "version", "ole32", "shell32", "advapi32", "uuid", "psapi", "ws2_32", "ntdll",
    ] {
        println!("cargo:rustc-link-lib={library}");
    }
    Ok(())
}
