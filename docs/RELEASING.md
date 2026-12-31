# Releasing TraceView

Pushing a tag like `v0.9.0` runs [`release.yml`](../.github/workflows/release.yml):

1. **Build**, with no access to signing: test everything, then build `traceview.exe` and its launcher, `tracevieww.exe`, for x64 and ARM64 with [`scripts/build-release.ps1`](../scripts/build-release.ps1). The tag has to match the version in `Cargo.toml`, and `CHANGELOG.md` needs a section for that version.
2. **Release**, in the `release` environment, once you approve it:
   - sign both launchers with Azure Artifact Signing;
   - put each signed launcher inside its `traceview.exe`, with the same script and `-EmbedOnly -RequireSigned`, which stops if a launcher isn't signed and timestamped;
   - sign both `traceview.exe`s;
   - check each signature and its timestamp, and that the launcher inside each EXE is the signed one, byte for byte;
   - zip each EXE with `LICENSE` and `THIRD-PARTY-NOTICES.txt`, copy each EXE on its own as `TraceView-<version>-<arch>.exe`, which auto-updates download, and write `SHA256SUMS.txt` for all four;
   - publish the GitHub release with those files as the latest, with the `CHANGELOG.md` section as its notes.

The launcher is never a download of its own. It goes inside `traceview.exe` so that's still the one file to copy, and installing writes it out beside the installed copy. That's why there are two rounds of signing: the launcher has to be signed before it goes in, and putting it in changes `traceview.exe`, which would break a signature already on it. [ARCHITECTURE.md](ARCHITECTURE.md) says what the launcher is for.

Nothing is signed or published until you approve the run, and that approval is the last check: there's no draft to look over first, the owner's choice from 0.16.1 on. A release is never made unsigned, and is published only once all four signatures and their timestamps check out. If signing isn't set up, or a check fails, the run stops.

## Cutting a release

1. Set `version` in the root `Cargo.toml`, run `cargo build` so `Cargo.lock` follows, and add the release to `CHANGELOG.md` under a heading like `## 0.9.0`. Everything up to the next `## ` heading becomes the release's notes, so write it for the people downloading it. A date after the version is fine. Merge that to `main`.
2. Tag `main` and push the tag:

   ```bash
   git tag v0.9.0
   ```

   ```bash
   git push origin v0.9.0
   ```

3. When the build job finishes, the run waits for you: open it under Actions, choose **Review deployments**, tick `release` and approve. Within a day of the run finishing, every installed copy that checks for updates installs the release, so approve only a tag you mean to ship.
4. When the run finishes, the release is published. It's a full release, even before 1.0, so it becomes the latest one on the repository's front page, which leaves pre-releases out. The README and the notes say TraceView is a beta. 0.9.0, the first release, stays a pre-release. Download a zip, check that Explorer shows a valid signature under Properties > Digital Signatures, and try the EXE. A bad release is fixed by a newer one, as installed copies only ever move forward.

`pwsh -File scripts/build-release.ps1` makes the same zips locally, unsigned, launcher included, for trying a build. It warns that they're unsigned.

## One-time setup

The workflow signs in to Azure with OpenID Connect. GitHub proves to Azure that the request comes from this repository's `release` environment, so no Azure secret is stored anywhere.

### In Azure

These assume an Artifact Signing account and certificate profile already exist, with an app registration that signs with them.

1. **Trust this repository.** In Microsoft Entra ID > App registrations, open the app that signs releases. Here it's named `github-actions-codesign`. The signing account's Access control (IAM) > Role assignments shows which app holds the signer role, if in doubt. Then go to Manage > Certificates & secrets > Federated credentials > Add credential:
   - Scenario: GitHub Actions deploying Azure resources
   - Organization: `thefinder808`, with Organization ID `46229529`. For a personal account it's the account's ID, also in its noreply email address.
   - Repository: `TraceView-Windows`, with Repository ID `1440198878`
   - Entity type: Environment, named `release`
   - Name: `traceview-windows-release`

   The subject identifier should then read `repo:thefinder808@46229529/TraceView-Windows@1440198878:environment:release`. The IDs never change, so renaming the account or repository, or someone later taking an old name, can't reuse the trust. It matches only this repository's `release` environment. GitHub's tokens for this repository already use that form, which `gh api repos/thefinder808/TraceView-Windows/actions/oidc/customization/sub` shows as `use_immutable_subject: true`. Both IDs come from `gh api repos/thefinder808/TraceView-Windows`.
2. **Signing rights.** The app's service principal needs the Artifact Signing Certificate Profile Signer role on the signing account. An app that already signs with that account has it.

### In GitHub

1. **Create the `release` environment** (Settings > Environments > New environment) and, under Deployment branches and tags, allow only the tag pattern `v*`. That way only a release tag can reach the signing settings. Under Required reviewers, add yourself and leave Prevent self-review off, so each release waits for your own approval.
2. **Add these environment secrets** to `release`. None is a password, but keeping them as secrets keeps them out of logs.

   | Secret | What |
   |---|---|
   | `AZURE_CLIENT_ID` | The app registration's Application (client) ID |
   | `AZURE_TENANT_ID` | The Directory (tenant) ID |
   | `TRUSTED_SIGNING_ENDPOINT` | The signing account's endpoint, like `https://wus2.codesigning.azure.net` |
   | `TRUSTED_SIGNING_ACCOUNT` | The signing account's name |
   | `TRUSTED_SIGNING_PROFILE` | The certificate profile's name |

   For example, with `gh`, which asks for each value:

   ```bash
   gh secret set AZURE_CLIENT_ID --env release --repo thefinder808/TraceView-Windows
   ```

## Hardening

- **Signing is kept apart from the build.** The build job has no secrets and no Azure sign-in, so code that runs while building, such as a crate's build script, can't reach them. It uses no cache, so a release is built only from the tag and crates.io. The release job runs nothing the build made: between the two rounds of signing it only runs `scripts/build-release.ps1` from the tag, which copies the signed launcher into `traceview.exe` with Windows' own `UpdateResource`.
- **Actions are pinned to exact commits** in every workflow, so a moved tag can't change what runs.
- **A person approves each release.** The `release` environment needs your approval, so a leaked token that pushes a tag still can't get a build signed.
- **Only tag pushes trigger it.** Pull requests never get the environment's secrets, and nothing that reacts to pull requests should be added to it.
- **Least privilege.** The workflow's token can only write releases. The Azure app can only sign, with the one certificate profile.
