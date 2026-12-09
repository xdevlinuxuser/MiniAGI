---
name: install-software
description: Install, upgrade, or remove software with the system package manager. Use when the user asks to install a package or CLI tool.
---

# Install software

## Steps

1. Detect the platform with `uname -s`, `cat /etc/os-release`, and `command -v` for the available package manager.
2. Prefer the native package manager:
   - aerynOS: `sudo moss pkg add <package> -y` (search first with `moss search <name>`)
   - Debian/Ubuntu: `sudo apt update && sudo apt install -y <package>`
   - Fedora: `sudo dnf install -y <package>`
   - Arch: `sudo pacman -S --needed <package>`
   - openSUSE: `sudo zypper install -y <package>`
   - macOS: `brew install <package>`
3. If the package is not in the repositories, look for an official release binary, Flatpak, or language package manager. Prefer the official source and verify checksums when available.
4. Verify the install with `<tool> --version` or a real smoke test.
5. Report the exact package, version, and how to uninstall it.

## Safety

- Ask before removing packages or changing repositories.
- Do not pipe a remote script into a shell unless the user explicitly approves.
- Never install from an untrusted mirror.
