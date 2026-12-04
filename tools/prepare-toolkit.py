"""Build the Android toolkit files supplied by the pinned Android SDK."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile


SDK_SHA256 = {
    "apksigner.jar": "3716d9311e55d2b0918a2fd9d54ba9e406c5f6abeea700b287f11259bc163dec",
    "d8.jar": "4097ff9c46c185c6e7214da7fe9b1befb5adeea5cc9ca349270e0249904f9240",
}


def sdk_jar(build_tools, name):
    path = build_tools / "lib" / name
    if hashlib.sha256(path.read_bytes()).hexdigest() != SDK_SHA256[name]:
        raise ValueError(f"{name} does not match the pinned SDK build")
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("build-tools", "java", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    args = parser.parse_args()

    try:
        signer = sdk_jar(args.build_tools, "apksigner.jar")
        dex_compiler = sdk_jar(args.build_tools, "d8.jar")
        with tempfile.TemporaryDirectory(prefix="harnessgeek-toolkit-") as temporary:
            workspace = Path(temporary)
            subprocess.run(
                [str(args.java), "-cp", str(dex_compiler), "com.android.tools.r8.D8",
                 "--release", "--min-api", "33", "--output", str(workspace), str(signer)],
                check=True,
            )
            dex = list(workspace.glob("classes*.dex"))
            if len(dex) != 1:
                raise ValueError("apksigner must fit in one dex file")
            output = args.output / "java"
            output.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(dex[0], output / "apksigner.dex")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\\n")


if __name__ == "__main__":
    main()
