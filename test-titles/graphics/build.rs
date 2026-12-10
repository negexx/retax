//! Sets the link flags of a program with no C runtime, and compiles the shaders in `shaders/triangle.hlsl` into
//! `vs.dxbc` and `ps.dxbc` in `OUT_DIR`, with `D3DCompile` from Windows' `d3dcompiler_47.dll`.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a build script reports a failure by panicking"
)]

use std::path::PathBuf;
use std::{env, fs, slice};

use windows::Win32::Graphics::Direct3D::Fxc::{
    D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_WARNINGS_ARE_ERRORS, D3DCompile,
};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::core::{PCSTR, s};

const SOURCE: &str = "shaders/triangle.hlsl";

fn main() {
    for flag in [
        "/NODEFAULTLIB",
        "/ENTRY:start",
        "/SUBSYSTEM:WINDOWS",
        "/DYNAMICBASE",
    ] {
        println!("cargo:rustc-link-arg-bins={flag}");
    }

    println!("cargo:rerun-if-changed={SOURCE}");
    let source = fs::read(SOURCE).expect("read the shader source");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    for (entry, target, file) in [
        (s!("vs"), s!("vs_5_0"), "vs.dxbc"),
        (s!("ps"), s!("ps_5_0"), "ps.dxbc"),
    ] {
        fs::write(out.join(file), compile(&source, entry, target)).expect("write a shader");
    }
}

/// The bytecode of the function `entry` of `source`, compiled for the profile `target`.
fn compile(source: &[u8], entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the pointer and length describe `source`, the names end with a zero byte, and the two blobs are locals.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("triangle.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_WARNINGS_ARE_ERRORS,
            0,
            &raw mut code,
            Some(&raw mut errors),
        )
    };
    if let Err(error) = result {
        let text = errors.map(|blob| String::from_utf8_lossy(&bytes(&blob)).into_owned());
        panic!(
            "{SOURCE} did not compile: {error}\n{}",
            text.unwrap_or_default()
        );
    }
    bytes(&code.expect("a compiled shader"))
}

/// A copy of the bytes a blob holds.
fn bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: `blob` is a live blob, and the pointer and length are those it gives for its own buffer.
    unsafe {
        slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec()
    }
}
