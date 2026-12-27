use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    // ui/style holds the look of the menus, which Slint asks its style for.
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let config = slint_build::CompilerConfiguration::new().with_edition((1, 19)).with_include_paths(vec![here.join("ui/style")]);
    slint_build::compile_with_config("ui/app.slint", config).expect("the Slint files should compile");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") { resources(&here.join("packaging")) }
}

/// Puts the icons, the version and the manifest into the program for Windows, with whichever tool there is.
fn resources(folder: &Path) {
    for file in ["zshell.rc", "zshell.manifest", "icons/zshell.ico", "icons/zftp.ico"] { println!("cargo::rerun-if-changed={}", folder.join(file).display()) }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("{},0", version.split(['-', '+']).next().unwrap().replace('.', ","));
    let arm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "aarch64");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let (object, resource) = (out.join("zshell-resources.o"), out.join("zshell-resources.res"));
    let defines = [format!("ZSHELL_VERSION={numbers}"), format!("ZSHELL_VERSION_TEXT=\"{version}\"")];
    let text = |p: &Path| p.to_string_lossy().into_owned();
    // The compiler of Zig, by itself or as a package of Python, then the one of MinGW, and the one of Microsoft.
    let zig: Vec<String> = ["rc", "/:output-format", "coff", "/:target", if arm { "arm64" } else { "x64" }, "/:auto-includes", "none", "/d", &defines[0], "/d", &defines[1], "/fo", &text(&object), "--", "zshell.rc"]
        .into_iter().map(String::from).collect();
    let tries: [(&str, Vec<String>, &Path); 4] = [
        ("zig", zig.clone(), &object),
        ("python3", ["-m", "ziglang"].into_iter().map(String::from).chain(zig).collect(), &object),
        (if arm { "aarch64-w64-mingw32-windres" } else { "x86_64-w64-mingw32-windres" }, vec!["-D".into(), defines[0].clone(), "-D".into(), defines[1].replace('"', "\\\""), "zshell.rc".into(), text(&object)], &object),
        ("rc", vec!["/nologo".into(), "/d".into(), defines[0].clone(), "/d".into(), defines[1].clone(), "/fo".into(), text(&resource), "zshell.rc".into()], &resource),
    ];
    let mut said = String::new();
    for (program, arguments, made) in tries {
        match Command::new(program).args(arguments).current_dir(folder).output() {
            Ok(o) if o.status.success() && made.is_file() => return println!("cargo::rustc-link-arg-bins={}", made.display()),
            Ok(o) => said += &format!(" {program}: {}", String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or_default()),
            Err(_) => {}
        }
    }
    println!("cargo::warning=The program gets no icon, because no compiler for resources works here.{said}");
}
