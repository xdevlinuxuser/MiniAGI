---
name: git-release
description: Commit, tag, and publish a GitHub release with assets. Use when the user asks to ship, publish, release, or bump a version.
---

# Git release

## Steps

1. Inspect `git status`, `git log --oneline -5`, and the current version in `Cargo.toml` or the project's equivalent.
2. Run the build and test suite. Do not ship a failing tree.
3. Update the version and any changelog or README notes.
4. Commit with a short message and push the branch.
5. Create an annotated tag with `git tag -a vX.Y.Z -m "Project vX.Y.Z"` and push it.
6. Build the release assets, generate checksums with `sha256sum`, and create the release:
   `gh release create vX.Y.Z --title "Project vX.Y.Z" --notes-file notes.md <assets>`
7. Verify the uploaded assets and test the installer path if the project has one.

## Notes

- Prefer the repo's CI release workflow when one exists. Pushing the tag should build the assets.
- Never force-push a shared branch or move a published tag.
- Keep release notes short and factual.
