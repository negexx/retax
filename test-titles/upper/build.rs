fn main() {
    for flag in [
        "/NODEFAULTLIB",
        "/ENTRY:dll_start",
        "/SUBSYSTEM:WINDOWS",
        "/DYNAMICBASE",
        // Ordinal 2 is exported with no name. This is the MSVC option for that: `@2` is the ordinal and `NONAME` drops the
        // name from the export table.
        "/EXPORT:upper_by_ordinal,@2,NONAME",
    ] {
        println!("cargo:rustc-link-arg-cdylib={flag}");
    }
}
