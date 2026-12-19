
#!/usr/bin/env python3

import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(
        ["git", *args],
        text=True,
        stderr=subprocess.STDOUT,
    ).strip()


def abort(message):
    print(f"\nError: {message}")
    sys.exit(1)


def main():
    # Verify repository and branch
    try:
        branch = git("branch", "--show-current")
    except subprocess.CalledProcessError:
        abort("Not inside a Git repository.")

    if branch != "main":
        abort(f"You must be on main (currently on {branch}).")

    # Ensure working tree is clean
    if git("status", "--porcelain"):
        abort("Working tree is not clean. Commit or stash your changes first.")

    print("Fetching latest main and tags...")
    try:
        git("fetch", "origin", "main", "--tags")
    except subprocess.CalledProcessError as e:
        abort(e.output)

    # Ensure local main matches remote
    local = git("rev-parse", "HEAD")
    remote = git("rev-parse", "origin/main")

    if local != remote:
        abort("Local main does not match origin/main. Pull or push your changes first.")

    # Find latest semantic version
    tags = git("tag", "--list", "v*", "--sort=-version:refname").splitlines()

    versions = []
    for tag in tags:
        match = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", tag)
        if match:
            versions.append(tuple(map(int, match.groups())))

    current = max(versions, default=(0, 0, 0))
    major, minor, patch = current

    print(f"\nCurrent version: v{major}.{minor}.{patch}")
    print("\nSelect release type:")
    print("  1. Major  (breaking changes)")
    print("  2. Minor  (new features)")
    print("  3. Patch  (bug fixes)")

    choice = input("\nRelease type [1/2/3]: ").strip().lower()

    if choice in ("1", "major"):
        major += 1
        minor = 0
        patch = 0
    elif choice in ("2", "minor"):
        minor += 1
        patch = 0
    elif choice in ("3", "patch", "version"):
        patch += 1
    else:
        abort("Invalid release type.")

    new_tag = f"v{major}.{minor}.{patch}"

    default_message = f"Release {new_tag}"

    print(f"\nProposed release: {new_tag}")
    print(f"Commit: {git('rev-parse', '--short', 'HEAD')}")

    message = input(
        f"\nRelease message [{default_message}]: "
    ).strip() or default_message

    print(f"Message: {message}")

    confirm = input("\nCreate and push this tag? [y/N]: ").strip().lower()

    if confirm not in ("y", "yes"):
        print("Release cancelled.")
        return

    try:
        git("tag", "-a", new_tag, "-m", message)
        git("push", "origin", new_tag)
    except subprocess.CalledProcessError as e:
        abort(e.output)

    print(f"\nSuccessfully pushed {new_tag}!")
    print("GitHub Actions should now trigger your Docker release workflow.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nRelease cancelled by user.")
        sys.exit(1)
