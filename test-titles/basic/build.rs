fn main() {
    for flag in [
        "/NODEFAULTLIB",
        "/ENTRY:start",
        "/SUBSYSTEM:WINDOWS",
        "/DYNAMICBASE",
    ] {
        println!("cargo:rustc-link-arg-bins={flag}");
    }
}
