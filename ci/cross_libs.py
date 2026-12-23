"""Collect ffmpeg and its shared libraries for another architecture.

Dockerfile.v2's media stage runs this when the image's architecture isn't the
build host's. `ldd` can't be used there: it runs the binary. This reads the same
answer out of the ELF headers with readelf, which handles any architecture.

usage: cross_libs.py <debs root> <runtime root> <skeleton root> <triplet> <program>...

<debs root> holds the extracted .debs, <runtime root> the target architecture's
runtime image. Programs, and each library the runtime image lacks, are copied to
<skeleton root> at the path they have in Debian. A library that nothing provides
stops the build.
"""

import os
import shutil
import subprocess
import sys

# Libraries Debian installs in a subdirectory and links into the library
# directory from a postinst (update-alternatives). Extracting a .deb doesn't run
# that, so the link is resolved here: to the reference implementations, which is
# what `apt-get install ffmpeg` picks.
ALTERNATIVES = {"libblas.so.3": "blas", "liblapack.so.3": "lapack"}


def dynamic(path):
    """The (NEEDED names, RUNPATH/RPATH directories) of an ELF file."""
    out = subprocess.run(
        ["readelf", "--dynamic", "--wide", path],
        check=True, capture_output=True, text=True, env=os.environ | {"LC_ALL": "C"},
    ).stdout
    if "Dynamic section at offset" not in out:
        sys.exit(f"{path}: not a dynamic ELF file")
    needed, runpath = [], []
    for line in out.splitlines():
        if "[" not in line:
            continue
        value = line[line.index("[") + 1 : line.rindex("]")]
        if "(NEEDED)" in line:
            needed.append(value)
        elif "(RUNPATH)" in line or "(RPATH)" in line:
            runpath += [d for d in value.split(":") if d]
    return needed, runpath


class Packages:
    """The extracted .debs of one architecture."""

    def __init__(self, root, triplet):
        self.root = os.path.realpath(root)
        self.libdir = f"/usr/lib/{triplet}"

    def source(self, path):
        """The real file behind an image path, or None. Never leaves the root."""
        real = os.path.realpath(self.root + path)
        if not os.path.isfile(real):
            return None
        if not real.startswith(self.root + "/"):
            sys.exit(f"{path} links outside the extracted packages: {real}")
        return real

    def find(self, name, dirs):
        """Where the target's loader finds `name`, and the file to put there."""
        for d in (*dirs, self.libdir):
            path = os.path.normpath(f"{d}/{name}")
            if real := self.source(path):
                return path, real
        subdir = ALTERNATIVES.get(name)
        if subdir and (real := self.source(f"{self.libdir}/{subdir}/{name}")):
            return f"{self.libdir}/{name}", real
        return None

    def closure(self, programs):
        """{image path: real file} of the libraries the programs load."""
        queue, libs, missing = list(programs.items()), {}, set()
        seen = set()
        while queue:
            user, real = queue.pop()
            needed, runpath = dynamic(real)
            origin = os.path.dirname(user)
            dirs = [d.replace("${ORIGIN}", origin).replace("$ORIGIN", origin) for d in runpath]
            for name in needed:
                if name in seen:
                    continue
                if found := self.find(name, dirs):
                    seen.add(name)
                    libs[found[0]] = found[1]
                    queue.append(found)
                else:
                    missing.add(f"{name} (needed by {user})")
        if missing:
            sys.exit("not found: " + ", ".join(sorted(missing)))
        return libs


def main():
    """Copy the programs and the libraries the runtime image lacks."""
    debs, runtime, skel, triplet, *names = sys.argv[1:]
    packages = Packages(debs, triplet)
    programs = {}
    for path in names:
        programs[path] = packages.source(path) or sys.exit(f"{path} is not in the packages")
    libs = packages.closure(programs)
    lacking = {p: real for p, real in libs.items() if not os.path.lexists(runtime + p)}
    for path, real in (programs | lacking).items():
        os.makedirs(os.path.dirname(skel + path), exist_ok=True)
        shutil.copy(real, skel + path)
    print(f"{triplet}: {len(libs)} libraries, {len(lacking)} copied, "
          f"{len(libs) - len(lacking)} in the runtime image")


if __name__ == "__main__":
    main()
