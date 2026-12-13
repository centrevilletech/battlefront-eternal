"""Bound the two reviewed wgpu native interfaces, including their FFI signatures."""
import budgets

# New files, tests and public entry points all have zero allowance. Keep the
# ordinary package ratchet too, so lowering a count permanently retires it.
FILES = {
    "bfe-metalfx": {"src/metal.rs": 4, "src/metal/scaler.rs": 7},
    "bfe-xess": {
        "src/native/device.rs": 22,
        "src/native/dispatch.rs": 3,
        "src/native/mod.rs": 7,
        "src/native/sdk.rs": 14,
    },
}


def check_files(package, counts):
    if package in FILES:
        for name, (unsafe, _) in counts.items():
            limit = FILES[package].get(name, 0)
            if unsafe > limit:
                raise ValueError(f"{package}/{name}: unsafe {unsafe} exceeds reviewed limit {limit}")


def initial(base):
    # Only the change introducing these bindings needs an initial allowance.
    # Once merged, even deleting and recreating a crate cannot restore it.
    if budgets.previous("build/ci/gpu_bindings.py", base) is not None:
        return {}
    return {crate: {"unsafe": sum(files.values())} for crate, files in FILES.items()}
