"""Prepare the pinned Windows x64 extension embedded by memory/vector_search.rs."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import tarfile
import tempfile
import urllib.request

URL = ("https://github.com/asg017/sqlite-vec/releases/download/v0.1.9/"
       "sqlite-vec-0.1.9-loadable-windows-x86_64.tar.gz")
ARCHIVE_SHA256 = "51581189d52066b4dfc6631f6d7a3eab7dedc2260656ab09ca97ab3fb8165983"
DLL_SHA256 = "fcf98662a7ad9dce394b96a88f91032047823831b951c76636787c312a6476e6"
TARGET = Path(__file__).resolve().parents[1] / "src-tauri/vendor/sqlite-vec/vec0.dll"


def verify(data, expected, label):
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"SHA-256 mismatch for {label}. No files were replaced.")


def prepare(args):
    if TARGET.exists():
        verify(TARGET.read_bytes(), DLL_SHA256, TARGET)
        return
    if args.check:
        raise FileNotFoundError(f"Missing {TARGET}. Run npm run prepare:sqlite-vec.")
    if args.archive:
        data = args.archive.read_bytes()
    else:
        with urllib.request.urlopen(URL, timeout=45) as response:
            data = response.read(256 * 1024)
    verify(data, ARCHIVE_SHA256, "sqlite-vec v0.1.9 archive")
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        member = archive.getmember("vec0.dll")
        if not member.isfile():
            raise ValueError("Expected a regular file named vec0.dll")
        dll = archive.extractfile(member).read()
    verify(dll, DLL_SHA256, "vec0.dll")

    TARGET.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=TARGET.parent, delete=False) as staging:
        tmp = Path(staging.name)
        try:
            staging.write(dll)
            staging.flush()
            os.fsync(staging.fileno())
        except OSError:
            staging.close()
            tmp.unlink(missing_ok=True)
            raise
    try:
        # Publish only if still absent. Concurrent setup must never overwrite a file.
        try:
            os.link(tmp, TARGET)
        except FileExistsError:
            verify(TARGET.read_bytes(), DLL_SHA256, TARGET)
    finally:
        tmp.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--archive", type=Path, help="Use this local tar.gz instead of downloading")
    mode.add_argument("--check", action="store_true", help="Verify an existing installation offline")
    try:
        prepare(parser.parse_args())
    except (OSError, ValueError, tarfile.TarError, KeyError) as error:
        raise SystemExit(str(error)) from error
    print(f"Verified sqlite-vec v0.1.9 at {TARGET}")
