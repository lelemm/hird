# Stable Windows installer name

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-08; supersedes the installer filename in P88).** Build and publish the Windows installer as `hird-setup.exe`. Keep the version in its metadata and the manifest; consumers continue resolving the installer through the manifest, including legacy filenames.

## Reasoning

Make the latest-release download link independent of the build number.

## Docs

[Installation](../install.md#releases)
