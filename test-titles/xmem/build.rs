fn main() {
    for flag in [
        "/NODEFAULTLIB",
        "/ENTRY:start",
        "/SUBSYSTEM:WINDOWS",
        "/DYNAMICBASE",
    ] {
        println!("cargo:rustc-link-arg-bins={flag}");
    }
    // The three programs that export the hooks table under the name the loader reads. `xmem_plain` exports nothing.
    for program in ["xmem_hooks", "xmem_hooks_one", "xmem_hooks_outside"] {
        println!("cargo:rustc-link-arg-bin={program}=/EXPORT:__XMemAllocationHooks__,DATA");
    }
}
