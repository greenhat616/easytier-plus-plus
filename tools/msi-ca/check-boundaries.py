"""Run from the independent workspace on Windows; inspect all cargo targets."""
import json
from pathlib import Path
import subprocess

root = Path.cwd().resolve()
graph = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--all-features", "--format-version", "1"],
    creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)))
for package in graph["packages"]:
    if package["name"].startswith(("etd-", "easytier")):
        raise SystemExit("product dependency: " + package["name"])
    if package["source"] is None and not Path(package["manifest_path"]).resolve().is_relative_to(root):
        raise SystemExit("external path dependency")
for path in root.joinpath("src").rglob("*.rs"):
    text = path.read_text(encoding="utf-8")
    if "win32" not in path.parts and ("unsafe " in text or "windows_sys" in text):
        raise SystemExit(f"native binding outside win32: {path}")
    for i, line in enumerate(text.splitlines()):
        if "Command::new(" in line or ("CreateProcessW(" in line and "CREATE_NO_WINDOW" not in "".join(text.splitlines()[i:i+12])):
            raise SystemExit(f"visible child: {path}:{i + 1}")
print("MSI action boundaries passed")
