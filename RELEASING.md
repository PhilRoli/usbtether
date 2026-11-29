# Releasing

Push a `vX.Y.Z` tag on a commit that is already on `main` (the workflow refuses any other): the Release workflow tests, packages a universal build, publishes the GitHub release and updates the Homebrew cask in `PhilRoli/homebrew-tap`. Prerelease tags such as `v1.2.0-rc.1` publish a GitHub prerelease but skip the tap.

- The `HOMEBREW_TAP_TOKEN` secret is a fine-grained personal access token with Contents write access to the tap repository.
- Running the workflow by hand (`workflow_dispatch`) is a dry run only: it builds and packages, and never releases or touches the tap.
- The repository setting "Allow auto-merge" must be enabled for Dependabot's auto-merge, and branch protection on both `main` and `develop` must require the `ci` check (Dependabot targets `develop`; without it, its PRs merge before CI runs). Admins are not enforced, so direct pushes to `develop` still work.
- Dependency bumps auto-merged by Dependabot ship with the next manual tag. Review `git diff <last tag>..HEAD -- Cargo.lock` before tagging.
- A dispatch dry run queued behind a pending tag run can cancel it; if that happens, re-run the tag's workflow.

