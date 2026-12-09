#!/usr/bin/env python3
"""Build a .mrpack from a reviewed manifest and local copies of provider files."""

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
from urllib.parse import urlsplit
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


SIDES = {"required", "optional", "unsupported"}
LAYERS = {"overrides", "client-overrides", "server-overrides"}
PRIVATE_PARTS = {".cubecli", ".git", "crash-reports", "playerdata", "rcon.secret"}
PRIVATE_FILES = {"server.properties", "usercache.json", "ops.json", "whitelist.json", "level.dat"}
LOADERS = {"fabric-loader", "forge", "neoforge", "quilt-loader"}


def relative_path(value):
    if not isinstance(value, str) or re.search(r'[\\:*?"<>|\x00-\x1f]', value):
        raise ValueError(f"invalid relative path {value!r}")
    parts = value.split("/")
    if any(not part or part in {".", ".."} or part.endswith((" ", ".")) for part in parts):
        raise ValueError(f"invalid relative path {value!r}")
    return PurePosixPath(*parts)


def reviewed_path(value):
    path = relative_path(value)
    names = {part.lower() for part in path.parts}
    if names & PRIVATE_PARTS or path.name.lower() in PRIVATE_FILES:
        raise ValueError(f"private instance file {value!r}")
    return path


def local_file(root, source):
    path = root
    for part in reviewed_path(source).parts:
        path /= part
        if path.is_symlink():
            raise ValueError(f"symbolic link in source {source!r}")
    if not path.is_file():
        raise ValueError(f"missing regular file {source!r}")
    return path


def require_text(obj, key):
    value = obj.get(key)
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"expected a nonempty string for {key}")
    return value


def checked_downloads(item):
    urls = item.get("downloads")
    if not isinstance(urls, list) or not urls or any(not isinstance(url, str) for url in urls):
        raise ValueError("downloads must contain public HTTPS URLs")
    for url in urls:
        parsed = urlsplit(url)
        if (parsed.scheme != "https" or not parsed.hostname or parsed.username is not None
                or parsed.fragment or any(char.isspace() for char in url)):
            raise ValueError(f"invalid public HTTPS download for {item['path']}")
    return urls


def check_index_path(path):
    if path.parts[0] in LAYERS or path.name == "modrinth.index.json":
        raise ValueError(f"download destination conflicts with pack metadata: {path}")


def index_file(root, item):
    path = reviewed_path(item["path"])
    check_index_path(path)
    downloads = checked_downloads(item)
    sides = item.get("env")
    if not isinstance(sides, dict) or set(sides) != {"client", "server"}:
        raise ValueError(f"declare client and server for {path}")
    if any(not isinstance(side, str) or side not in SIDES for side in sides.values()):
        raise ValueError(f"unknown environment value for {path}")
    if all(side == "unsupported" for side in sides.values()):
        raise ValueError(f"{path} has no supported installation side")

    expected = item.get("upstream_hashes")
    supported = {"sha1": 40, "sha512": 128}
    if not isinstance(expected, dict) or not expected or any(key not in supported for key in expected):
        raise ValueError(f"provide the provider's SHA-1 or SHA-512 for {path}")
    for algorithm, value in expected.items():
        if not isinstance(value, str) or not re.fullmatch(rf"[0-9A-Fa-f]{{{supported[algorithm]}}}", value):
            raise ValueError(f"invalid provider {algorithm} for {path}")

    hashes = {algorithm: hashlib.new(algorithm) for algorithm in supported}
    size = 0
    with local_file(root, item["source"]).open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            size += len(chunk)
            for digest in hashes.values():
                digest.update(chunk)
    values = {algorithm: digest.hexdigest() for algorithm, digest in hashes.items()}
    for algorithm, upstream in expected.items():
        if values[algorithm] != upstream.lower():
            raise ValueError(f"provider hash mismatch for {path}")
    return {"path": path.as_posix(), "hashes": values, "env": sides, "downloads": downloads, "fileSize": size}


def unique_paths(paths):
    lower = [path.casefold() for path in paths]
    unique = set(lower)
    if len(unique) != len(lower):
        raise ValueError("duplicate destination paths")
    for path in unique:
        if any(str(parent) in unique for parent in PurePosixPath(path).parents):
            raise ValueError(f"file destination collides with a directory: {path}")


def prepare(root, manifest):
    if not isinstance(manifest, dict):
        raise ValueError("manifest must be a JSON object")
    dependencies = manifest.get("dependencies")
    if not isinstance(dependencies, dict) or "minecraft" not in dependencies:
        raise ValueError("declare a Minecraft version in dependencies")
    if any(not isinstance(version, str) or not version.strip() or version.lower() == "latest"
           for version in dependencies.values()) or len(dependencies.keys() & LOADERS) > 1:
        raise ValueError("pin Minecraft and at most one mod loader")

    entries = [index_file(root, item) for item in manifest.get("files", [])]
    unique_paths(entry["path"] for entry in entries)
    overrides = []
    for item in manifest.get("overrides", []):
        target = reviewed_path(item["path"])
        if len(target.parts) < 2 or target.parts[0] not in LAYERS:
            raise ValueError(f"expected an explicit override layer for {target}")
        overrides.append((target.as_posix(), local_file(root, item["source"])))
    unique_paths(path for path, _ in overrides)

    index = {
        "formatVersion": 1,
        "game": "minecraft",
        "name": require_text(manifest, "name"),
        "versionId": require_text(manifest, "versionId"),
        "dependencies": dependencies,
        "files": sorted(entries, key=lambda entry: entry["path"]),
    }
    if "summary" in manifest:
        index["summary"] = require_text(manifest, "summary")
    return index, sorted(overrides)


def archive_entry(path):
    info = ZipInfo(path)
    info.compress_type = ZIP_DEFLATED
    info.external_attr = (stat.S_IFREG | 0o644) << 16
    return info


def build(root, manifest, output):
    if output.suffix.lower() != ".mrpack":
        raise ValueError("output must end in .mrpack")
    index, overrides = prepare(root, manifest)
    stream = output.open("xb")
    try:
        with stream, ZipFile(stream, "w") as archive:
            document = json.dumps(index, ensure_ascii=False, indent=2) + "\n"
            archive.writestr(archive_entry("modrinth.index.json"), document.encode("utf-8"))
            for target, source in overrides:
                with archive.open(archive_entry(target), "w", force_zip64=True) as entry, source.open("rb") as file:
                    shutil.copyfileobj(file, entry)
        with ZipFile(output) as archive:
            if damaged := archive.testzip():
                raise ValueError(f"invalid ZIP entry {damaged}")
    except BaseException:
        output.unlink(missing_ok=True)
        raise
    print(f"{output}: {len(index['files'])} downloads, {len(overrides)} overrides")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True, help="directory with reviewed local files")
    parser.add_argument("--manifest", type=Path, required=True, help="reviewed JSON manifest")
    parser.add_argument("--output", type=Path, required=True, help="new .mrpack file")
    args = parser.parse_args()
    try:
        root = args.root.resolve(strict=True)
        if not root.is_dir():
            raise ValueError("root must be a directory")
        manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
        build(root, manifest, args.output)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        parser.exit(1, f"build_mrpack: {error}\n")


if __name__ == "__main__":
    main()
