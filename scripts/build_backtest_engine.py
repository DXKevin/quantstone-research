"""Build the in-process Rust account and matching kernel (Linux / Python 3.11+)."""
import os
from pathlib import Path
import shutil
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
target = root / "var/native-target"
subprocess.run(["cargo", "build", "--release", "--locked", "--features", "python", "--manifest-path",
                str(root / "native/backtest-engine/Cargo.toml"), "--target-dir", str(target)], check=True)
destination = Path(sys.prefix) / "lib/libquantstone_backtest_engine.so"
temporary = destination.with_suffix(".new")
shutil.copy2(target / "release/libquantstone_backtest_engine.so", temporary)
os.replace(temporary, destination)
print(f"Installed {destination}")
