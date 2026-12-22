# Contributing to APICraft

Thanks for helping build APICraft!

- Read `AGENTS.md` first — every rule applies to both human contributors and AI coding agents.
- Keep PRs focused (one change per PR) and run `cargo run -p xtask -- ci` locally before submitting.
- All contributions are dual-licensed under **MIT OR Apache-2.0**.

## Releasing

1. Merge a `chore(release): vX.Y.Z` PR that sets the version in `Cargo.toml` and `Cargo.lock`.
2. Tag that commit on `main` as `vX.Y.Z` and push the tag. This starts the
   [Release workflow](.github/workflows/release.yml).
3. The workflow builds Linux, Windows and macOS. Only when all three succeed does it attach every
   file and `SHA256SUMS.txt` to a draft release, check the list of files, and make the release public.
4. Edit the generated notes on the release page if needed. To have your own notes from the start,
   create a draft release for the tag before the builds finish; the workflow fills and publishes it.

If a build or the publish job fails, nothing becomes public. Choose **Re-run failed jobs** on the same
workflow run: finished builds are kept, and the publish job then completes the release. Build files are
kept for as long as the repository's artifact retention allows; after that, re-run all jobs.

Running the workflow again for a release that is already public does not change its files. To rebuild
one on purpose, turn the release back into a draft first, then run the Release workflow by hand with
the tag. Publishing it again marks it as the latest release, so for an older version set **Latest**
back to the newest one afterwards.

When you add, rename or remove a release file, update the list in the workflow's publish job too.
