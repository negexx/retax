//! End-to-end tests for graphics: `retax run` on the test program under `test-titles/graphics`, which the test builds.
//! Building it needs `d3dcompiler_47.dll`, and running it on the software device needs WARP; both ship with Windows.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "the helpers fail the test with a panic when a setup step fails"
)]

mod common;

use std::fs;
use std::process::{Command, Output};

use common::{file_bytes, fresh_dir, stderr, titles};
use retax_pe::ImportEntry;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_NOT_FOUND, IDXGIFactory4,
};

/// What `retax run` prints when the program returns its pass number, 0x3D12.
const PASSED: &str = "program returned 15634\n";

/// Runs `retax run` with `options` on a copy of the graphics program, in new folders named after `name`.
fn run_graphics(name: &str, options: &[&str]) -> Output {
    let root = fresh_dir("graphics", name);
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).expect("create the temp folder");
    let program = root.join("graphics.exe");
    fs::copy(titles::built_graphics().join("graphics.exe"), &program).expect("copy the program");
    Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run")
        .args(options)
        .arg(&program)
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .env_remove("RETAX_GRAPHICS_TEST_UNIMPLEMENTED")
        .output()
        .expect("run retax")
}

/// Whether there is a graphics card with vendor 0x1002 that is not a software device. The loop is the test's own, so
/// the code under test does not decide what is expected.
fn this_pc_has_an_amd_card() -> bool {
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
        .expect("the DXGI factory is made");
    for index in 0..u32::MAX {
        // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => panic!("listing the adapters failed: {error}"),
        };
        // SAFETY: `adapter` is a live adapter.
        let description = unsafe { adapter.GetDesc1() }.expect("the adapter's description is read");
        // The vendor ID is written here, not taken from the crate.
        if description.VendorId == 0x1002
            && (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned()) == 0
        {
            return true;
        }
    }
    false
}

#[test]
fn the_graphics_program_draws_its_triangle_on_the_software_device() {
    let output = run_graphics("software", &["--software-device"]);

    assert_eq!(stderr(&output), "");
    assert_eq!(String::from_utf8_lossy(&output.stdout), PASSED);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn without_the_option_the_graphics_program_runs_only_on_an_amd_card() {
    let amd = this_pc_has_an_amd_card();
    assert_eq!(retax_gpu::amd_adapter_present(), amd);

    let output = run_graphics("amd", &[]);

    // Without a card, the device step fails: the program returns 1, and retax says why.
    let (stdout, errors) = if amd {
        (PASSED, String::new())
    } else {
        (
            "program returned 1\n",
            format!("error: {}\n", retax_gpu::NO_AMD_CARD),
        )
    };
    assert_eq!(stderr(&output), errors);
    assert_eq!(String::from_utf8_lossy(&output.stdout), stdout);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn the_graphics_program_imports_the_two_console_graphics_functions() {
    let bytes = fs::read(titles::built_graphics().join("graphics.exe")).expect("read the program");
    let pe = retax_pe::parse(&bytes).expect("parse the program");

    let mut names: Vec<String> = pe
        .imports
        .iter()
        .filter(|library| library.name.eq_ignore_ascii_case("d3d12_xs.dll"))
        .flat_map(|library| &library.entries)
        .map(|entry| match entry {
            ImportEntry::Name { name, .. } => name.clone(),
            ImportEntry::Ordinal(ordinal) => format!("ordinal {ordinal}"),
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "D3D12SerializeVersionedRootSignature",
            "D3D12XboxCreateDevice"
        ]
    );
}

#[test]
fn an_unimplemented_method_stops_the_graphics_program() {
    let root = fresh_dir("graphics", "unimplemented");
    let tmp = root.join("tmp");
    let title = root.join("title");
    fs::create_dir_all(&tmp).expect("create the temp folder");
    fs::create_dir_all(&title).expect("create the title folder");
    let program = title.join("graphics.exe");
    fs::copy(titles::built_graphics().join("graphics.exe"), &program).expect("copy the program");
    let before = file_bytes(&title);

    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .args(["run", "--software-device"])
        .arg(&program)
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .env("RETAX_GRAPHICS_TEST_UNIMPLEMENTED", "1")
        .output()
        .expect("run retax");

    assert_eq!(
        stderr(&output),
        "error: device method 17 is not implemented\nerror: program was stopped\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        fs::read_dir(&tmp).expect("read the temp folder").count(),
        0,
        "a run folder was left behind"
    );
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}
