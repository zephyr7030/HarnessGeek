"""Sign the configured release frontend and assemble the deployable stable module."""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("apk", "module", "output", "build-tools", "java", "keys"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--certificate", required=True)
    args = parser.parse_args()
    password = args.keys / "keystore-password.txt"
    keystore = args.keys / "harnessgeek-release.p12"
    if not password.is_file() or not keystore.is_file():
        parser.error("release keystore or password file is missing")
    expected = args.certificate.lower()
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        parser.error("invalid release certificate SHA-256")
    signer = [str(args.java), "-jar", str(args.build_tools / "lib" / "apksigner.jar")]
    args.output.parent.mkdir(parents=True, exist_ok=True)

    try:
        with tempfile.TemporaryDirectory(prefix=".harnessgeek-release-", dir=args.output.parent) as temp:
            signed = Path(temp) / "frontend.apk"
            archive = Path(temp) / args.output.name
            subprocess.run(
                signer + ["sign", "--ks", str(keystore), "--ks-type", "PKCS12", "--ks-pass",
                          f"file:{password}", "--out", str(signed), str(args.apk)],
                check=True,
            )
            output = subprocess.check_output(signer + ["verify", "--print-certs", str(signed)], text=True)
            digests = re.findall(r"(?m)^Signer #\d+ certificate SHA-256 digest: ([0-9a-fA-F]{64})\s*$", output)
            if [digest.lower() for digest in digests] != [expected]:
                raise ValueError("signed APK does not match the configured release certificate")
            with ZipFile(args.module) as source, ZipFile(archive, "w") as result:
                if source.read("frontend.package").strip() != b"com.harnessgeek":
                    raise ValueError("the input module is not the stable HarnessGeek module")
                if "frontend.apk" in source.namelist():
                    raise ValueError("the input module already has a frontend APK")
                for entry in source.infolist():
                    with source.open(entry) as incoming, result.open(entry, "w") as outgoing:
                        shutil.copyfileobj(incoming, outgoing)
                apk_entry = ZipInfo("frontend.apk")
                apk_entry.external_attr = 0o100644 << 16
                apk_entry.compress_type = ZIP_DEFLATED
                with signed.open("rb") as incoming, result.open(apk_entry, "w") as outgoing:
                    shutil.copyfileobj(incoming, outgoing)
            with ZipFile(archive) as result:
                if result.testzip() is not None:
                    raise ValueError("the assembled module failed its integrity check")
            os.replace(archive, args.output)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print(args.output)


if __name__ == "__main__":
    main()
