"""Build the Android toolkit: files from the pinned Android SDK plus pinned prebuilt binaries."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import time
import urllib.request
import zipfile


SDK_SHA256 = {
    "apksigner.jar": "3716d9311e55d2b0918a2fd9d54ba9e406c5f6abeea700b287f11259bc163dec",
    "d8.jar": "4097ff9c46c185c6e7214da7fe9b1befb5adeea5cc9ca349270e0249904f9240",
}


# Prebuilt static aarch64 binaries. Each download is pinned by SHA-256 (ripgrep and jq match the
# publisher's checksum file; the busybox archive publishes none, so its pin is the digest of the
# archive first fetched). `member` is the file inside the archive; None means the download itself.
# Versions and licenses are listed in tools/third-party-direct.tsv.
PREBUILT = [
    {
        "name": "rg",
        "url": "https://github.com/BurntSushi/ripgrep/releases/download/16.0.0/ripgrep-16.0.0-aarch64-unknown-linux-musl.tar.gz",
        "sha256": "374f1886be881e8e8683d7107278f7af1b6017fda75eb97de71f5783f42b0110",
        "member": "ripgrep-16.0.0-aarch64-unknown-linux-musl/rg",
    },
    {
        "name": "jq",
        "url": "https://github.com/jqlang/jq/releases/download/jq-1.8.2/jq-linux-arm64",
        "sha256": "8b85c817833814ddca00a144c33705546355afccf0cf39b188f3cdb48b852309",
        "member": None,
    },
    {
        # The statically linked build: the dynamic 7zz needs glibc, which Android does not have.
        "name": "7zz",
        "url": "https://github.com/ip7z/7zip/releases/download/26.06/7z2606-linux-arm64.tar.xz",
        "sha256": "edcc408aacce77da5223728f2eceb5e9f6dc713b8a9df934ad21e2a7f7560627",
        "member": "7zzs",
        "license": ("License.txt", "7zip-License.txt"),
    },
    {
        "name": "busybox",
        "url": "https://github.com/meefik/busybox/releases/download/1.34.1/busybox-v1_34_1.zip",
        "sha256": "5bef8fd3fa5cec7f244e78a6e245669777c47555c2d7406d8f6f275db826f151",
        "member": "arm64/bin/busybox",
    },
]


# Sources compiled here with the NDK, so they link the system C library. The sqlite.org page publishes
# the SHA3-256 of the amalgamation (92281c86e2957f9b9305890f9ac04204caa7b677cc868dc326d942689df28e30);
# the pin below is the SHA-256 of the same archive.
SQLITE = {
    "name": "sqlite3",
    "url": "https://www.sqlite.org/2026/sqlite-amalgamation-3540100.zip",
    "sha256": "0a9c8e34352dad46006aa82836d5383bff9dc6bc9ce5a60553c05aa30e6ad1f9",
    "directory": "sqlite-amalgamation-3540100",
}
SQLITE_DEFINES = ["-DSQLITE_THREADSAFE=1", "-DSQLITE_ENABLE_FTS5", "-DSQLITE_ENABLE_COLUMN_METADATA", "-DHAVE_USLEEP"]
ANDROID_API = "33"


def ndk_clang(ndk):
    for pattern in ("toolchains/llvm/prebuilt/*/bin/clang.exe", "toolchains/llvm/prebuilt/*/bin/clang"):
        found = sorted(ndk.glob(pattern))
        if found:
            return found[0]
    raise ValueError(f"no clang under the NDK {ndk}")


def compile_sqlite(output, cache, ndk):
    archive = download(SQLITE, cache)
    with tempfile.TemporaryDirectory(prefix="harnessgeek-sqlite-") as temporary:
        source = Path(temporary)
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(source)
        folder = source / SQLITE["directory"]
        bin_dir = output / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [str(ndk_clang(ndk)), f"--target=aarch64-linux-android{ANDROID_API}", "-O2", "-s",
             *SQLITE_DEFINES, str(folder / "shell.c"), str(folder / "sqlite3.c"),
             "-o", str(bin_dir / "sqlite3"), "-ldl", "-lm"],
            check=True,
        )


def download(entry, cache):
    """The pinned archive, from the cache when its digest matches, else fetched and verified."""
    target = cache / entry["sha256"]
    if target.is_file() and hashlib.sha256(target.read_bytes()).hexdigest() == entry["sha256"]:
        return target
    cache.mkdir(parents=True, exist_ok=True)
    last = None
    for attempt in range(4):
        try:
            with urllib.request.urlopen(entry["url"], timeout=120) as response:
                data = response.read()
            if hashlib.sha256(data).hexdigest() != entry["sha256"]:
                raise ValueError(f"{entry['url']} does not match its pinned SHA-256")
            partial = target.with_suffix(".part")
            partial.write_bytes(data)
            partial.replace(target)
            return target
        except ValueError:
            raise
        except OSError as error:
            last = error
            time.sleep(2 ** attempt)
    raise ValueError(f"cannot download {entry['url']}: {last}")


def member_bytes(archive, name, member):
    if member is None:
        return archive.read_bytes()
    if name == "busybox":
        with zipfile.ZipFile(archive) as bundle:
            return bundle.read(member)
    with tarfile.open(archive) as bundle:
        extracted = bundle.extractfile(member)
        if extracted is None:
            raise ValueError(f"{member} is not a file in {archive.name}")
        return extracted.read()


def install_prebuilt(output, cache):
    bin_dir = output / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for entry in PREBUILT:
        archive = download(entry, cache)
        data = member_bytes(archive, entry["name"], entry["member"])
        if data[:4] != b"\x7fELF":
            raise ValueError(f"{entry['name']} is not an ELF executable")
        (bin_dir / entry["name"]).write_bytes(data)
        if "license" in entry:
            source, destination = entry["license"]
            licenses = output / "licenses"
            licenses.mkdir(parents=True, exist_ok=True)
            (licenses / destination).write_bytes(member_bytes(archive, "7zz", source))


def sdk_jar(build_tools, name):
    path = build_tools / "lib" / name
    if hashlib.sha256(path.read_bytes()).hexdigest() != SDK_SHA256[name]:
        raise ValueError(f"{name} does not match the pinned SDK build")
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("build-tools", "java", "output", "cache", "ndk"):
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
        install_prebuilt(args.output, args.cache)
        compile_sqlite(args.output, args.cache, args.ndk)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\\n")


if __name__ == "__main__":
    main()
