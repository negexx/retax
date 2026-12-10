fn main() {
    for flag in [
        "/NODEFAULTLIB",
        "/ENTRY:dll_start",
        "/SUBSYSTEM:WINDOWS",
        "/DYNAMICBASE",
    ] {
        println!("cargo:rustc-link-arg-cdylib={flag}");
    }
}
